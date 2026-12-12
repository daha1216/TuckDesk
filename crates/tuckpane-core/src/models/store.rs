//! Atomic `state.json` persistence, Schema v1..v16 migration, normalization, and background writer.

use crate::engine::containment::{item_key as c_key, normalize_expansion_mode, try_parse_item_key};
use crate::fin_clamp;
use crate::layout::{DockLayoutMath, OrganizerContentScale};
use crate::models::extensions::ExtensionRecord;
use crate::models::paths::{AppPaths, is_fully_qualified_local, normalize_path};
use crate::models::{
    AppLanguage, AppStateV1, AppStateV2, GlobalSettings as GS, NewUserDefaults, NoteTheme,
    OrganizerDefinition as OrgDef, OrganizerExpandedContentMode, OrganizerLayout,
    OrganizerLayoutMode, OrganizerLimits as Lim, OrganizerPlacementMode as PM, OrganizerTextColor,
    ThemeTarget as TT,
};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{fmt, thread};
use uuid::Uuid;
thiserror_enum! {
    pub enum StateStoreError {
        "failed to serialize state JSON: {0}" => Serialize(#[from] serde_json::Error),
        "I/O error accessing state store: {0}" => Io(#[from] std::io::Error),
        "state store is write-protected to preserve unreadable state: {reason}" => WriteProtected { reason: String },
        "background state writer failed: {0}" => BackgroundWorker(String),
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateLoadStatus {
    Loaded,
    FreshInstall,
    RecoveredFromBackup { primary_error: String },
    FallbackWriteProtected { reason: String },
}
pub_structs! {
    #[derive(Debug, Clone)]
    pub struct StateLoadReport { pub state: AppStateV2, pub status: StateLoadStatus, pub write_protected: bool }
    #[derive(Debug, Default)]
    struct WriteProtectionState {
        protected: AtomicBool, reason: Mutex<Option<String>>,
        unfinished: Mutex<Option<UnfinishedWrite>>,
    }
    #[derive(Debug)]
    struct UnfinishedWrite { primary: Vec<u8>, extensions: Vec<u8> }
    #[derive(Debug, Clone)]
    pub struct StateStore {
        state_path: PathBuf, backup_path: PathBuf, extensions_path: PathBuf, paths: AppPaths,
        wp: Arc<WriteProtectionState>, io: Arc<Mutex<()>>,
    }
    struct PendingSave { state: AppStateV2, superseded_images: HashSet<Uuid>, retry: bool }
    #[derive(Default)]
    struct WriterState {
        completion: Option<Arc<dyn Fn() + Send + Sync>>,
        pending: Option<PendingSave>, enqueued: u64, completed: u64, deadline: Option<Instant>,
        flush_req: u64, shutdown: bool, exited: bool, last_err_msg: Option<String>, last_err: Option<StateStoreError>,
    }
    struct WriterShared { st: Mutex<WriterState>, wake_w: Condvar, wake_f: Condvar, writes: AtomicU64 }
    pub struct BackgroundStateWriter { store: StateStore, debounce: Duration, shared: Arc<WriterShared>, worker: Option<thread::JoinHandle<()>> }
}
impl StateLoadReport {
    pub fn write_protection_reason(&self) -> Option<&str> {
        match &self.status {
            StateLoadStatus::FallbackWriteProtected { reason } => Some(reason.as_str()),
            _ => None,
        }
    }
}
struct DiskState {
    state: AppStateV2,
    bytes: Vec<u8>,
    migrate: bool,
}
enum LoadFile {
    Missing,
    Valid(Box<DiskState>),
    Future(String, Option<Box<AppStateV2>>),
    Unavailable(String),
    Invalid(String),
}
struct Snapshot {
    report: StateLoadReport,
    /// Only rotate a structurally valid primary. Never overwrite a good backup
    /// with a corrupt primary, even when that primary is syntactically valid JSON.
    primary: Option<Vec<u8>>,
    backup_images: Vec<Uuid>,
    migrate: bool,
}
impl Snapshot {
    fn protected(state: AppStateV2, reason: String) -> Self {
        tracing::warn!("state store write-protected: {reason}");
        Self {
            report: StateLoadReport {
                state,
                status: StateLoadStatus::FallbackWriteProtected { reason },
                write_protected: true,
            },
            primary: None,
            backup_images: Vec::new(),
            migrate: false,
        }
    }
}
impl StateStore {
    pub const LOCK_RETRY_ATTEMPTS: usize = 5;
    pub const LOCK_RETRY_INITIAL_DELAY_MS: u64 = 20;
    pub fn new(paths: AppPaths) -> Self {
        let (state_path, backup_path) = (paths.state_path(), paths.backup_state_path());
        Self {
            state_path,
            backup_path,
            extensions_path: paths.local_root.join("tuckdesk.extensions.json"),
            paths,
            wp: Arc::default(),
            io: Arc::default(),
        }
    }
    getters! {
        pub fn state_path(&self) -> &Path = &self.state_path;
        pub fn backup_path(&self) -> &Path = &self.backup_path;
        pub fn extensions_path(&self) -> &Path = &self.extensions_path;
        pub fn is_write_protected(&self) -> bool = self.wp.protected.load(Ordering::Acquire);
        pub fn reload_and_unlock(&self) -> Result<StateLoadReport, StateStoreError> = self.load_with_report();
        pub fn load(&self) -> Result<AppStateV2, StateStoreError> = Ok(self.load_with_report()?.state);
        pub fn write_protection_reason(&self) -> Option<String> = self.is_write_protected().then(|| lock(&self.wp.reason).clone()).flatten();
    }
    pub fn clear_write_protection(&self) {
        self.set_wp(false, None);
    }
    pub fn load_with_report(&self) -> Result<StateLoadReport, StateStoreError> {
        let _guard = lock(&self.io);
        let snapshot = self.snapshot();
        self.set_wp(
            snapshot.report.write_protected,
            snapshot.report.write_protection_reason().map(str::to_owned),
        );
        if snapshot.migrate {
            self.commit(&snapshot.report.state, &snapshot)?;
        }
        Ok(snapshot.report)
    }

    pub fn save(&self, state: &AppStateV2) -> Result<(), StateStoreError> {
        self.save_with_superseded_images(state, HashSet::new())
    }

    fn save_with_superseded_images(
        &self,
        state: &AppStateV2,
        superseded: HashSet<Uuid>,
    ) -> Result<(), StateStoreError> {
        let _guard = lock(&self.io);
        self.ensure_writable()?;
        if state.schema_version > AppStateV2::CURRENT_SCHEMA_VERSION {
            return Err(StateStoreError::WriteProtected {
                reason: format!("unsupported state v{}", state.schema_version),
            });
        }
        // A caller may save without loading, or a later version may have written
        // to disk after we loaded. Check both generations before touching either.
        let mut previous = self.snapshot();
        if let Some(reason) = previous.report.write_protection_reason() {
            self.set_wp(true, Some(reason.to_owned()));
            return Err(StateStoreError::WriteProtected {
                reason: reason.to_owned(),
            });
        }
        previous.backup_images.extend(superseded);
        self.commit(state, &previous)
    }

    fn extensions_backup_path(&self) -> PathBuf {
        self.extensions_path.with_extension("json.bak")
    }

    fn snapshot(&self) -> Snapshot {
        use LoadFile::*;
        let primary = self.try_load_file(&self.state_path);
        if let Future(reason, preview) = primary {
            return Snapshot::protected(preview.map(|s| *s).unwrap_or_default(), reason);
        }
        let backup = self.try_load_file(&self.backup_path);
        if let Future(reason, preview) = backup {
            return Snapshot::protected(
                match primary {
                    Valid(st) => self.normalize(st.state),
                    _ => preview.map(|s| *s).unwrap_or_default(),
                },
                reason,
            );
        }
        if let Unavailable(reason) = &primary {
            let preview = if let Valid(st) = backup {
                self.normalize(st.state)
            } else {
                AppStateV2::default()
            };
            return Snapshot::protected(preview, reason.clone());
        }
        if let Unavailable(reason) = &backup {
            let preview = if let Valid(st) = primary {
                self.normalize(st.state)
            } else {
                AppStateV2::default()
            };
            return Snapshot::protected(preview, reason.clone());
        }
        let ext = ExtensionRecord::read(&self.extensions_path);
        let ext_backup = ExtensionRecord::read(&self.extensions_backup_path());
        let backup_images = match (&backup, &ext_backup) {
            (Valid(st), Ok(Some(record))) if record.matches(&st.bytes) => record.screenshot_ids(),
            _ => Vec::new(),
        };
        let pending = temp_path_for(&self.extensions_path)
            .try_exists()
            .unwrap_or(true);

        // An uncommitted sidecar distinguishes a crash between renames from an
        // old TuckPane build editing state.json after a completed transaction.
        if pending {
            let old = ext.as_ref().ok().and_then(Option::as_ref);
            let prior = ext_backup.as_ref().ok().and_then(Option::as_ref);
            let mut state = AppStateV2::default();
            for candidate in [&primary, &backup] {
                let Valid(st) = candidate else { continue };
                if let Some(record) = [old, prior]
                    .into_iter()
                    .flatten()
                    .find(|r| r.matches(&st.bytes))
                {
                    state = self.normalize(st.state.clone());
                    record.clone().apply(&mut state);
                    break;
                }
            }
            return Snapshot::protected(state, "interrupted TuckDesk configuration save".into());
        }

        let (disk, status) = match (primary, backup) {
            (Valid(st), _) => (st, StateLoadStatus::Loaded),
            (Invalid(primary_error), Valid(st)) => {
                (st, StateLoadStatus::RecoveredFromBackup { primary_error })
            }
            (Missing, Valid(st)) => (
                st,
                StateLoadStatus::RecoveredFromBackup {
                    primary_error: "missing state.json".into(),
                },
            ),
            (Missing, Missing)
                if matches!(ext, Ok(None))
                    && matches!(ext_backup, Ok(None))
                    && !temp_path_for(&self.state_path).try_exists().unwrap_or(true) =>
            {
                return Snapshot {
                    report: StateLoadReport {
                        state: self.normalize(NewUserDefaults::create_state()),
                        status: StateLoadStatus::FreshInstall,
                        write_protected: false,
                    },
                    primary: None,
                    backup_images: Vec::new(),
                    migrate: false,
                };
            }
            (Invalid(e), _) | (_, Invalid(e)) => {
                return Snapshot::protected(AppStateV2::default(), e);
            }
            _ => {
                return Snapshot::protected(
                    AppStateV2::default(),
                    "missing main configuration and backup".into(),
                );
            }
        };

        let mut state = self.normalize(disk.state);
        let recovered = matches!(status, StateLoadStatus::RecoveredFromBackup { .. });
        let reason = ext.as_ref().err().or(ext_backup.as_ref().err()).cloned();
        if recovered || reason.is_some() {
            // Never combine an arbitrary backup generation with today's settings.
            if let Ok(Some(record)) = ext_backup
                && record.matches(&disk.bytes)
            {
                record.apply(&mut state);
            }
        } else if let Ok(Some(record)) = ext {
            record.apply(&mut state);
        }
        if let Some(reason) = reason {
            return Snapshot::protected(state, reason);
        }
        Snapshot {
            report: StateLoadReport {
                state,
                status,
                write_protected: false,
            },
            primary: (!recovered).then_some(disk.bytes),
            backup_images,
            migrate: disk.migrate,
        }
    }

    fn commit(&self, state: &AppStateV2, previous: &Snapshot) -> Result<(), StateStoreError> {
        ensure_parent(&self.state_path)?;
        let mut compatible = state.clone();
        compatible.restore_v16_modes();
        let compatible = self.normalize(compatible);
        let mut old = previous.report.state.clone();
        old.restore_v16_modes();
        let mut bytes = serde_json::to_vec_pretty(&compatible)?;
        if let Some(original) = &previous.primary {
            if !previous.migrate {
                bytes = encode_legacy_update(original, &old, &compatible)?;
            }
            atomic_write(&self.backup_path, original)?;
            atomic_write(
                &self.extensions_backup_path(),
                &ExtensionRecord::encode(&old, original)?,
            )?;
        }
        let ext = ExtensionRecord::encode(&compatible, &bytes)?;
        let tmp = temp_path_for(&self.state_path);
        let pending = temp_path_for(&self.extensions_path);
        // Before replacing the primary, a failed write can abandon its own
        // staging files. Do not let them turn the next retry into a crash recovery.
        let existed = tmp.try_exists().unwrap_or(true);
        if let Err(e) = write_verified(&tmp, &bytes)
            .and_then(|()| write_verified(&pending, &ext))
            .and_then(|()| move_with_retry(&tmp, &self.state_path))
        {
            if !existed {
                let _ = fs::remove_file(&tmp);
            }
            let _ = fs::remove_file(&pending);
            return Err(e.into());
        }
        // Retain the verified pending file across a crash. Only this live
        // writer can prove that the failed second rename belongs to it.
        if let Err(e) = move_with_retry(&pending, &self.extensions_path) {
            *lock(&self.wp.unfinished) = Some(UnfinishedWrite {
                primary: bytes,
                extensions: ext,
            });
            return Err(e.into());
        }
        *lock(&self.wp.unfinished) = None;
        // Retire only our own screenshot files, and only after the last
        // configuration generation that refers to them has rotated out.
        if (previous.primary.is_some()
            || matches!(previous.report.status, StateLoadStatus::FreshInstall))
            && !previous.backup_images.is_empty()
        {
            let keep: HashSet<_> = compatible
                .extensions
                .screenshot_ids()
                .chain(old.extensions.screenshot_ids())
                .collect();
            for id in &previous.backup_images {
                if !keep.contains(id) {
                    let _ = fs::remove_file(self.paths.station_screenshot_path(*id));
                }
            }
        }
        Ok(())
    }
    fn recheck_failed_write(&self) -> Result<(), StateStoreError> {
        let _guard = lock(&self.io);
        let mut unfinished = lock(&self.wp.unfinished);
        let pending = temp_path_for(&self.extensions_path);
        if let Some(attempt) = unfinished.as_ref()
            && pending.try_exists()?
            && read_bytes_with_retry(&self.state_path)? == attempt.primary
            && read_bytes_with_retry(&pending)? == attempt.extensions
            && ExtensionRecord::read(&self.extensions_path).is_ok()
            && ExtensionRecord::read(&self.extensions_backup_path()).is_ok()
            && !matches!(
                self.try_load_file(&self.backup_path),
                LoadFile::Future(..) | LoadFile::Unavailable(_)
            )
        {
            move_with_retry(&pending, &self.extensions_path)?;
            *unfinished = None;
        }
        if self.is_write_protected() {
            if let Some(reason) = self.snapshot().report.write_protection_reason() {
                return Err(StateStoreError::WriteProtected {
                    reason: reason.to_owned(),
                });
            }
            self.set_wp(false, None);
        }
        Ok(())
    }

    fn ensure_writable(&self) -> Result<(), StateStoreError> {
        if !self.is_write_protected() {
            return Ok(());
        }
        let reason = self
            .write_protection_reason()
            .unwrap_or_else(|| "write-protected".into());
        Err(StateStoreError::WriteProtected { reason })
    }
    fn set_wp(&self, on: bool, reason: Option<String>) {
        if on {
            *lock(&self.wp.reason) = reason;
            self.wp.protected.store(true, Ordering::Release);
        } else {
            self.wp.protected.store(false, Ordering::Release);
            *lock(&self.wp.reason) = None;
        }
    }
    fn try_load_file(&self, path: &Path) -> LoadFile {
        let bytes = match read_bytes_with_retry(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LoadFile::Missing,
            Err(e) => return LoadFile::Unavailable(format!("cannot read configuration: {e}")),
        };
        let invalid = || LoadFile::Invalid("invalid configuration".into());
        let Ok(raw) = std::str::from_utf8(&bytes) else {
            return invalid();
        };
        let json = strip_bom(raw);
        let Ok(serde_json::Value::Object(root)) = serde_json::from_str(json) else {
            return invalid();
        };
        let ver = match root.get("SchemaVersion") {
            Some(value) => match value.as_u64() {
                Some(n) if n > AppStateV2::CURRENT_SCHEMA_VERSION as u64 => {
                    return LoadFile::Future(
                        format!("unsupported state v{n}"),
                        serde_json::from_str::<AppStateV2>(json).ok().map(Box::new),
                    );
                }
                Some(n) if n > 0 => n as i32,
                _ => return invalid(),
            },
            None if ["WidgetName", "StartWithWindows", "Position", "ItemOrder"]
                .iter()
                .any(|k| root.contains_key(*k)) =>
            {
                1
            }
            None => return invalid(),
        };
        let state = if ver >= 2 {
            let Ok(mut st) = serde_json::from_str::<AppStateV2>(json) else {
                return invalid();
            };
            if let Some(orgs) = root.get("Organizers").and_then(serde_json::Value::as_array) {
                for (raw, org) in orgs.iter().zip(&mut st.organizers) {
                    if raw.get("CreatedAtUtc").is_none() {
                        // The model default is Utc::now() for *new* organizers.
                        // Existing sparse v16 records must compare equal on re-read.
                        org.created_at_utc = DateTime::<Utc>::default();
                    }
                }
            }
            apply_schema_migrations(&mut st, ver);
            st
        } else {
            let Ok(legacy) = serde_json::from_str::<AppStateV1>(json) else {
                return invalid();
            };
            let created = fs::metadata(path)
                .ok()
                .and_then(|m| m.created().ok())
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(Utc::now);
            Self::migrate_v1(legacy, created)
        };
        LoadFile::Valid(Box::new(DiskState {
            state,
            bytes,
            migrate: ver < AppStateV2::CURRENT_SCHEMA_VERSION,
        }))
    }
    pub fn migrate_v1(legacy: AppStateV1, created_at_utc: DateTime<Utc>) -> AppStateV2 {
        let name = if legacy.widget_name.trim().is_empty() {
            "文件夹"
        } else {
            legacy.widget_name.trim()
        };
        let gs = GS {
            note_theme: NoteTheme::SunYellow,
            start_with_windows: legacy.start_with_windows,
            ..Default::default()
        };
        let layout = OrganizerLayout {
            mode: OrganizerLayoutMode::Grid,
            rows: 3,
            columns: 3,
        };
        let org = OrgDef {
            name: name.into(),
            created_at_utc,
            storage_relative_path: "Items".into(),
            storage_owned_by_app: true,
            position: legacy.position,
            item_order: legacy.item_order,
            layout,
            ..Default::default()
        };
        AppStateV2 {
            global_settings: gs,
            organizers: vec![org],
            ..Default::default()
        }
    }
    pub fn normalize(&self, mut state: AppStateV2) -> AppStateV2 {
        if state.schema_version > AppStateV2::CURRENT_SCHEMA_VERSION {
            return state;
        }
        state.schema_version = AppStateV2::CURRENT_SCHEMA_VERSION;
        normalize_global_settings(&mut state.global_settings);
        let (mut edges, mut ids, mut nids) = (HashSet::new(), HashSet::new(), HashSet::new());
        for o in &mut state.organizers {
            if o.placement_mode == PM::Station && !edges.insert(o.dock_edge) {
                o.placement_mode = PM::Floating;
            }
            self.normalize_organizer(o, &state.global_settings, &mut ids, &mut nids);
        }
        rebuild_containment(&mut state.organizers);
        if let Some(p) = &mut state.console_placement {
            (p.width_dip, p.height_dip) = (p.width_dip.max(860.0), p.height_dip.max(600.0));
        }
        state
    }
    fn normalize_organizer(
        &self,
        o: &mut OrgDef,
        gs: &GS,
        ids: &mut HashSet<Uuid>,
        nids: &mut HashSet<Uuid>,
    ) {
        if o.id.is_nil() || !ids.insert(o.id) {
            o.id = Uuid::new_v4();
            ids.insert(o.id);
        }
        o.name = if o.name.trim().is_empty() {
            "收纳窗".into()
        } else {
            o.name.trim().into()
        };
        let mut seen = HashSet::new();
        o.item_slots = o
            .item_slots
            .iter()
            .filter(|(k, v)| {
                !k.trim().is_empty() && **v >= 0 && seen.insert(k.to_ascii_lowercase())
            })
            .map(|(k, &v)| (k.clone(), v))
            .collect::<BTreeMap<_, _>>();
        for r in &mut o.auto_organize_rules {
            if r.id.is_nil() {
                r.id = Uuid::new_v4();
            }
            r.min_age_days = r.min_age_days.clamp(0, 3650);
        }
        o.dock_icon_size_dip = DockLayoutMath::normalize_icon_size(o.dock_icon_size_dip);
        o.dock_spacing_factor = DockLayoutMath::normalize_spacing(o.dock_spacing_factor);
        if o.dock_center
            .as_ref()
            .is_some_and(|c| !c.x_dip.is_finite() || !c.y_dip.is_finite())
        {
            o.dock_center = None;
        }
        let is_st = o.placement_mode == PM::Station;
        if is_st || o.placement_mode == PM::Dock {
            o.expanded_content_mode = OrganizerExpandedContentMode::Icon;
        }
        macro_rules! fc { ($($f:ident : $a:expr, $b:expr, $d:expr);* $(;)?) => { $(o.$f = fin_clamp(o.$f, $a, $b, $d);)* }; }
        fc! {
            compact_list_canvas_width_dip:
                Lim::MINIMUM_COMPACT_LIST_CANVAS_WIDTH_DIP,
                Lim::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP,
                Lim::DEFAULT_COMPACT_LIST_CANVAS_WIDTH_DIP;
            compact_list_canvas_height_dip:
                Lim::MINIMUM_COMPACT_LIST_CANVAS_HEIGHT_DIP,
                Lim::MAXIMUM_COMPACT_LIST_CANVAS_SIZE_DIP,
                Lim::DEFAULT_COMPACT_LIST_CANVAS_HEIGHT_DIP;
            canvas_scale: 0.1, 1.2, 1.0;
            item_scale: 0.5, 1.65, 1.0;
            compact_list_item_scale: 0.5, 1.65, 1.0;
        }
        if o.layout.mode != OrganizerLayoutMode::Grid {
            o.layout = OrganizerLayout::default();
        } else {
            let (r0, r1, c0, c1) = if is_st {
                (
                    Lim::MINIMUM_STATION_ROWS,
                    Lim::MAXIMUM_STATION_ROWS,
                    Lim::MINIMUM_STATION_COLUMNS,
                    Lim::MAXIMUM_STATION_COLUMNS,
                )
            } else {
                (
                    Lim::MINIMUM_GRID_ROWS,
                    Lim::MAXIMUM_LAYOUT_DIMENSION,
                    Lim::MINIMUM_GRID_COLUMNS,
                    Lim::MAXIMUM_LAYOUT_DIMENSION,
                )
            };
            o.layout.rows = o.layout.rows.clamp(r0, r1);
            o.layout.columns = o.layout.columns.clamp(c0, c1);
        }
        // Uniform sizing is a display override. Keep the drawer's own size for when it is unlocked.
        o.compact_scale = GS::normalize_compact_scale(o.placement_mode, o.compact_scale);
        o.icon_content_scale = OrganizerContentScale::normalize(o.icon_content_scale);
        o.compact_list_content_scale =
            OrganizerContentScale::normalize(o.compact_list_content_scale);
        o.name_scale = GS::normalize_compact_name_scale(o.name_scale);
        match (
            !is_st,
            o.manual_canvas_base_width_dip,
            o.manual_canvas_base_height_dip,
        ) {
            (true, Some(w), Some(h)) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => {
                o.manual_canvas_base_width_dip = Some(w.clamp(1.0, 10_000.0));
                o.manual_canvas_base_height_dip = Some(h.clamp(1.0, 10_000.0));
            }
            _ => {
                o.manual_canvas_base_width_dip = None;
                o.manual_canvas_base_height_dip = None;
            }
        }
        if let Some(abs) = o
            .storage_absolute_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        {
            let norm = if is_fully_qualified_local(&abs) {
                normalize_path(Path::new(&abs))
                    .to_string_lossy()
                    .into_owned()
            } else {
                abs
            };
            o.storage_absolute_path = Some(norm);
            o.storage_relative_path.clear();
        } else {
            o.storage_absolute_path = None;
            o.storage_owned_by_app = true;
            let bad = o.storage_relative_path.trim().is_empty()
                || self
                    .paths
                    .resolve_relative_storage_path(&o.storage_relative_path)
                    .is_err();
            if bad {
                o.storage_relative_path = AppPaths::create_storage_relative_path(&o.name, o.id);
            }
        }
        normalize_notes(o, gs.note_theme, nids);
        dedup_item_order(o);
    }
}
/// Retain untouched legacy fields, including unknown settings and original Dock
/// records. Reducing motion or recovering a Dock alone leaves v16 byte-identical.
fn encode_legacy_update(
    original: &[u8],
    old: &AppStateV2,
    next: &AppStateV2,
) -> Result<Vec<u8>, serde_json::Error> {
    use serde_json::Value;
    let before = serde_json::to_value(old)?;
    let after = serde_json::to_value(next)?;
    if before == after {
        return Ok(original.to_vec());
    }
    let mut root: Value =
        serde_json::from_slice(original.strip_prefix(b"\xef\xbb\xbf").unwrap_or(original))?;
    if before["ConsolePlacement"] != after["ConsolePlacement"] {
        root["ConsolePlacement"] = after["ConsolePlacement"].clone();
    }
    if let Some(settings) = after["GlobalSettings"].as_object() {
        for (key, value) in settings {
            if before["GlobalSettings"][key] != *value {
                root["GlobalSettings"][key] = value.clone();
            }
        }
    }
    if old.organizers != next.organizers {
        let index: HashMap<_, _> = old
            .organizers
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id, i))
            .collect();
        let mut orgs = Vec::with_capacity(next.organizers.len());
        for (i, org) in next.organizers.iter().enumerate() {
            let mut value = after["Organizers"][i].clone();
            if let Some(&prev) = index.get(&org.id) {
                let raw = &root["Organizers"][prev];
                if raw
                    .get("Id")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                    == Some(org.id)
                {
                    value = raw.clone();
                    if let Some(fields) = after["Organizers"][i].as_object() {
                        for (key, field) in fields {
                            if before["Organizers"][prev][key] != *field {
                                value[key] = field.clone();
                            }
                        }
                    }
                }
            }
            orgs.push(value);
        }
        root["Organizers"] = Value::Array(orgs);
    }
    serde_json::to_vec_pretty(&root)
}
fn ensure_parent(p: &Path) -> std::io::Result<()> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}
fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}
fn normalize_notes(o: &mut OrgDef, theme: NoteTheme, nids: &mut HashSet<Uuid>) {
    let mut names: Vec<String> = Vec::new();
    for note in &mut o.notes {
        if note.id.is_nil() || !nids.insert(note.id) {
            note.id = Uuid::new_v4();
            nids.insert(note.id);
        }
        let t = note.name.trim().to_string();
        note.name = if t.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&t)) {
            (1usize..)
                .map(|i| format!("便签 {i}"))
                .find(|c| !names.iter().any(|n| n.eq_ignore_ascii_case(c)))
                .unwrap_or_else(|| "便签 1".into())
        } else {
            t
        };
        names.push(note.name.clone());
        note.theme = theme;
        note.font_size = fin_clamp(note.font_size, 8.0, 48.0, 14.0);
        if let Some(p) = &mut note.placement {
            let fin = [p.x_dip, p.y_dip, p.width_dip, p.height_dip]
                .iter()
                .all(|v| v.is_finite());
            if fin {
                p.width_dip = p.width_dip.clamp(280.0, 1600.0);
                p.height_dip = p.height_dip.clamp(220.0, 1200.0);
            } else {
                note.placement = None;
            }
        }
    }
}
fn dedup_item_order(o: &mut OrgDef) {
    let (mut dedup, mut seen) = (Vec::new(), HashSet::new());
    for raw in o.item_order.iter().filter(|r| !r.trim().is_empty()) {
        let special = raw
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("note:"))
            || try_parse_item_key(raw).is_some();
        let entry = if special {
            raw.clone()
        } else {
            Path::new(raw)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| raw.clone())
        };
        if seen.insert(entry.to_ascii_lowercase()) {
            dedup.push(entry);
        }
    }
    o.item_order = dedup;
}
fn rebuild_containment(orgs: &mut [OrgDef]) {
    let all: HashSet<Uuid> = orgs.iter().map(|o| o.id).collect();
    let mut acc: HashMap<Uuid, Uuid> = HashMap::new();
    let mut kids: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for o in orgs.iter_mut() {
        let req = o.container_organizer_id.take();
        let Some(cid) = req else { continue };
        if matches!(o.placement_mode, PM::Station | PM::Dock) || !all.contains(&cid) || o.id == cid
        {
            continue;
        }
        let (mut vis, mut cur, mut cyc) = (HashSet::new(), cid, false);
        while vis.insert(cur) {
            if cur == o.id {
                cyc = true;
                break;
            }
            match acc.get(&cur).copied() {
                Some(p) => cur = p,
                None => break,
            }
        }
        if !cyc {
            acc.insert(o.id, cid);
            kids.entry(cid).or_default().push(o.id);
            o.container_organizer_id = Some(cid);
        }
    }
    for o in orgs.iter_mut() {
        let cids = kids.get(&o.id).cloned().unwrap_or_default();
        let keys: HashSet<String> = cids
            .iter()
            .map(|id| c_key(*id).to_ascii_lowercase())
            .collect();
        o.item_order
            .retain(|k| try_parse_item_key(k).is_none() || keys.contains(&k.to_ascii_lowercase()));
        for cid in cids {
            let key = c_key(cid);
            if !o.item_order.iter().any(|e| e.eq_ignore_ascii_case(&key)) {
                o.item_order.push(key);
            }
        }
        normalize_expansion_mode(o);
    }
}
fn apply_schema_migrations(state: &mut AppStateV2, v: i32) {
    let gs = &mut state.global_settings;
    macro_rules! m { ($( $n:literal => $body:expr );* $(;)?) => { $(if v < $n { $body; })* }; }
    m! {
        3 => gs.language = AppLanguage::ChineseSimplified;
        6 => gs.note_theme = NoteTheme::SunYellow;
        7 => (gs.theme_color_argb, gs.theme_transparency) = (GS::DEFAULT_THEME_COLOR_ARGB, GS::DEFAULT_THEME_TRANSPARENCY);
        8 => gs.set_theme(TT::Settings, gs.get_theme(TT::Organizer));
        9 => for o in &mut state.organizers { o.storage_owned_by_app = o.storage_absolute_path.as_deref().is_none_or(|p| p.trim().is_empty()); };
        10 => (gs.theme_blur_strength, gs.settings_theme_blur_strength) = (GS::DEFAULT_THEME_BLUR_STRENGTH, GS::DEFAULT_THEME_BLUR_STRENGTH);
        11 => gs.organizer_text_color = OrganizerTextColor::White;
        12 => (gs.theme_transparency, gs.settings_theme_transparency) = (GS::DEFAULT_THEME_TRANSPARENCY, GS::DEFAULT_THEME_TRANSPARENCY);
        15 => (gs.solid_theme_opacity, gs.settings_solid_theme_opacity) = (1.0, 1.0);
        16 => { let t = gs.get_theme(TT::Organizer); gs.set_theme(TT::Station, t); gs.set_theme(TT::Dock, t); };
    }
}
fn normalize_global_settings(gs: &mut GS) {
    macro_rules! norm { ($( $f:ident => $m:ident );* $(;)?) => { $( gs.$f = GS::$m(gs.$f); )* }; }
    gs.default_storage_directory = gs
        .default_storage_directory
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_fully_qualified_local(s))
        .map(|s| {
            normalize_path(Path::new(s))
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .into()
        });
    for t in [TT::Organizer, TT::Settings, TT::Station, TT::Dock] {
        gs.set_theme(t, gs.get_theme(t).normalize());
    }
    norm! {
        compact_hover_magnification_scale => normalize_hover_magnification_scale;
        dock_hover_magnification_scale => normalize_hover_magnification_scale;
        theme_transparency => normalize_theme_transparency;
        settings_theme_transparency => normalize_theme_transparency;
        solid_theme_opacity => normalize_solid_theme_opacity;
        settings_solid_theme_opacity => normalize_solid_theme_opacity;
        hover_expand_delay_ms => normalize_hover_delay_ms;
        pointer_leave_collapse_delay_ms => normalize_hover_delay_ms;
        station_pointer_leave_collapse_delay_ms => normalize_hover_delay_ms;
        station_activation_distance_dip => normalize_station_activation_distance_dip;
        station_hover_expand_delay_ms => normalize_station_hover_expand_delay_ms;
        uniform_floating_compact_name_scale => normalize_compact_name_scale;
        uniform_positioned_compact_name_scale => normalize_compact_name_scale;
        expanded_name_scale => normalize_compact_name_scale;
    }
    gs.uniform_floating_compact_scale =
        GS::normalize_compact_scale(PM::Floating, gs.uniform_floating_compact_scale);
    gs.uniform_positioned_compact_scale =
        GS::normalize_compact_scale(PM::Positioned, gs.uniform_positioned_compact_scale);
}
/// Atomically replace a small local record after verifying the staged bytes.
/// Callers must serialize writes to the same destination.
pub fn atomic_write(dst: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temp_path_for(dst);
    write_verified(&tmp, bytes)?;
    move_with_retry(&tmp, dst).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}
fn write_verified(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_bytes_synced(path, bytes)?;
    if read_bytes_with_retry(path)? != bytes {
        return Err(std::io::Error::other(
            "configuration staging verification failed",
        ));
    }
    Ok(())
}
pub(crate) fn temp_path_for(dst: &Path) -> PathBuf {
    let mut os = dst.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}
pub(crate) fn write_bytes_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.flush()?;
    f.sync_all()
}
pub(crate) fn move_with_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    for attempt in 0..10 {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 9 => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("rename retry exhausted"))
}
fn is_transient_lock_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Interrupted
    ) || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}
pub(super) fn read_bytes_with_retry(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut delay = StateStore::LOCK_RETRY_INITIAL_DELAY_MS;
    for attempt in 0..StateStore::LOCK_RETRY_ATTEMPTS {
        match fs::read(path) {
            Ok(b) => return Ok(b),
            Err(e)
                if is_transient_lock_error(&e) && attempt + 1 < StateStore::LOCK_RETRY_ATTEMPTS =>
            {
                thread::sleep(Duration::from_millis(delay));
                delay = delay.saturating_mul(2);
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("read retry exhausted"))
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
impl WriterShared {
    fn record(&self, seq: u64, res: Result<(), StateStoreError>) {
        let mut g = lock(&self.st);
        g.completed = g.completed.max(seq);
        match res {
            Ok(()) => {
                self.writes.fetch_add(1, Ordering::Relaxed);
                (g.last_err_msg, g.last_err) = (None, None);
            }
            Err(e) => (g.last_err_msg, g.last_err) = (Some(e.to_string()), Some(e)),
        }
        self.wake_f.notify_all();
        let notify = g.completion.clone();
        drop(g);
        if let Some(notify) = notify {
            notify();
        }
    }
}
struct ExitGuard(Arc<WriterShared>);
impl Drop for ExitGuard {
    fn drop(&mut self) {
        lock(&self.0.st).exited = true;
        self.0.wake_f.notify_all();
    }
}
impl fmt::Debug for BackgroundStateWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackgroundStateWriter")
            .field("writes", &self.write_count())
            .finish()
    }
}
impl BackgroundStateWriter {
    pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(120);
    getters! {
        pub fn new(store: StateStore) -> Self = Self::with_debounce(store, Self::DEFAULT_DEBOUNCE);
        pub fn store(&self) -> &StateStore = &self.store;
        pub fn is_write_protected(&self) -> bool = self.store.is_write_protected();
        pub fn last_error(&self) -> Option<String> = lock(&self.shared.st).last_err_msg.clone();
        pub fn write_count(&self) -> u64 = self.shared.writes.load(Ordering::Relaxed);
    }
    pub fn with_debounce(store: StateStore, debounce: Duration) -> Self {
        let shared = Arc::new(WriterShared {
            st: Mutex::default(),
            wake_w: Condvar::new(),
            wake_f: Condvar::new(),
            writes: AtomicU64::new(0),
        });
        let (ws, wsh) = (store.clone(), Arc::clone(&shared));
        let worker = thread::Builder::new()
            .name("tuckpane-state-writer".into())
            .spawn(move || writer_loop(ws, wsh))
            .map_err(|_| lock(&shared.st).exited = true)
            .ok();
        Self {
            store,
            debounce,
            shared,
            worker,
        }
    }
    /// Notifications may coalesce. Consumers read the latest completed generation
    /// after waking and must ignore earlier generations still in their event queue.
    pub fn on_completion(&self, notify: impl Fn() + Send + Sync + 'static) {
        lock(&self.shared.st).completion = Some(Arc::new(notify));
    }
    pub fn latest_completion(&self) -> Option<(u64, Option<String>)> {
        let g = lock(&self.shared.st);
        (g.completed > 0 && g.completed == g.enqueued)
            .then(|| (g.completed, g.last_err_msg.clone()))
    }

    pub fn enqueue(&self, state: AppStateV2) {
        self.enqueue_tracked(state, false);
    }

    pub fn enqueue_tracked(&self, state: AppStateV2, mut retry: bool) -> u64 {
        let mut g = lock(&self.shared.st);
        g.enqueued = g.enqueued.saturating_add(1);
        // A pasted screenshot is already on disk before the debounced state write.
        // Keep its ID even if the entry is cleared before the worker sees it.
        let mut superseded_images = HashSet::new();
        if let Some(pending) = g.pending.take() {
            retry |= pending.retry;
            superseded_images = pending.superseded_images;
            superseded_images.extend(pending.state.extensions.screenshot_ids());
        }
        g.pending = Some(PendingSave {
            state,
            superseded_images,
            retry,
        });
        if retry {
            g.flush_req = g.enqueued;
        }
        g.deadline = Some(Instant::now() + self.debounce);
        self.shared.wake_w.notify_one();
        g.enqueued
    }
    /// Retry on a subsequent exit request using the live model. A failed
    /// create/restore candidate may already have been rolled back by its caller.
    /// A read-only session with no queued edits can leave without any writes.
    pub fn flush_for_exit(&self, current: &AppStateV2) -> Result<(), StateStoreError> {
        let retry = {
            let g = lock(&self.shared.st);
            g.last_err_msg.is_some() && g.completed == g.enqueued
        };
        if retry {
            self.store.recheck_failed_write()?;
            self.enqueue(current.clone());
        }
        self.flush_blocking()
    }

    pub fn flush_blocking(&self) -> Result<(), StateStoreError> {
        let mut g = lock(&self.shared.st);
        let seq = g.enqueued;
        if !g.exited && seq > g.completed {
            g.flush_req = g.flush_req.max(seq);
            self.shared.wake_w.notify_one();
            while !g.exited && g.completed < seq {
                g = self
                    .shared
                    .wake_f
                    .wait(g)
                    .unwrap_or_else(|p| p.into_inner());
            }
        }
        if g.completed < seq {
            let Some(pending) = g.pending.take() else {
                return Err(StateStoreError::BackgroundWorker(
                    "worker exited before flush".into(),
                ));
            };
            g.deadline = None;
            drop(g);
            let res = pending.save(&self.store);
            let rec = res
                .as_ref()
                .map(|_| ())
                .map_err(|e| StateStoreError::BackgroundWorker(e.to_string()));
            self.shared.record(seq, rec);
            return res;
        }
        if let Some(err) = g.last_err.take() {
            return Err(err);
        }
        if let Some(msg) = g.last_err_msg.clone() {
            return Err(if self.store.is_write_protected() {
                let reason = self.store.write_protection_reason().unwrap_or(msg);
                StateStoreError::WriteProtected { reason }
            } else {
                StateStoreError::BackgroundWorker(msg)
            });
        }
        Ok(())
    }
}
impl Drop for BackgroundStateWriter {
    fn drop(&mut self) {
        lock(&self.shared.st).shutdown = true;
        self.shared.wake_w.notify_one();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
impl PendingSave {
    fn save(self, store: &StateStore) -> Result<(), StateStoreError> {
        if self.retry {
            store.recheck_failed_write()?;
        }
        store.save_with_superseded_images(&self.state, self.superseded_images)
    }
}
fn writer_loop(store: StateStore, shared: Arc<WriterShared>) {
    let _guard = ExitGuard(Arc::clone(&shared));
    loop {
        let work = {
            let mut g = lock(&shared.st);
            loop {
                if g.pending.is_some() {
                    if !g.shutdown
                        && g.flush_req <= g.completed
                        && let Some(dl) = g.deadline
                        && Instant::now() < dl
                    {
                        let wait = dl.saturating_duration_since(Instant::now());
                        g = shared
                            .wake_w
                            .wait_timeout(g, wait)
                            .unwrap_or_else(|p| p.into_inner())
                            .0;
                        continue;
                    }
                    let seq = g.enqueued;
                    g.deadline = None;
                    break g.pending.take().map(|s| (s, seq));
                }
                if g.shutdown {
                    return;
                }
                g = shared.wake_w.wait(g).unwrap_or_else(|p| p.into_inner());
            }
        };
        if let Some((pending, seq)) = work {
            shared.record(seq, pending.save(&store));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_never_acknowledges_a_newer_edit_and_retry_saves_the_live_model() {
        let root = std::env::temp_dir().join(format!("TuckDesk-ack-{}", Uuid::new_v4()));
        let paths = AppPaths::from_test_root(&root);
        let store = StateStore::new(paths);
        let mut live = AppStateV2::default();
        let writer = BackgroundStateWriter::with_debounce(store.clone(), Duration::from_secs(30));
        let (tx, rx) = std::sync::mpsc::channel();
        writer.on_completion(move || {
            let _ = tx.send(());
        });
        let one = writer.enqueue_tracked(live.clone(), false);
        writer.flush_blocking().unwrap();
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(writer.latest_completion(), Some((one, None)));
        let tmp = temp_path_for(store.state_path());
        fs::create_dir(&tmp).unwrap();
        live.global_settings.reduce_motion = true;
        let two = writer.enqueue_tracked(live.clone(), false);
        assert!(two > one);
        assert!(writer.latest_completion().is_none());
        assert!(writer.flush_blocking().is_err());
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(writer.latest_completion(),Some((id,Some(_))) if id==two));
        fs::remove_dir(tmp).unwrap();
        live.global_settings.exclusive_expansion = true;
        let three = writer.enqueue_tracked(live, true);
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(writer.latest_completion(), Some((three, None)));
        let saved = store.load().unwrap();
        assert!(saved.global_settings.exclusive_expansion && saved.global_settings.reduce_motion);
        drop(writer);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exit_flush_retries_current_state_without_overwriting_future_or_read_only_profiles() {
        let root = std::env::var_os("TUCKPANE_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(Uuid::new_v4().to_string());
        let paths = AppPaths::from_test_root(&root);
        let store = StateStore::new(paths.clone());
        let mut live = AppStateV2::default();
        store.save(&live).unwrap();
        let writer = BackgroundStateWriter::with_debounce(store.clone(), Duration::from_secs(20));
        let blocked = temp_path_for(store.state_path());
        fs::create_dir(&blocked).unwrap();
        live.global_settings.reduce_motion = true;
        writer.enqueue(live.clone());
        assert!(writer.flush_for_exit(&live).is_err());
        fs::remove_dir(&blocked).unwrap();
        live.global_settings.exclusive_expansion = true;
        writer.flush_for_exit(&live).unwrap();
        let saved = store.load().unwrap();
        assert!(saved.global_settings.reduce_motion && saved.global_settings.exclusive_expansion);

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Permit reads during preflight, but prevent the second rename.
            let locked = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(store.extensions_path())
                .unwrap();
            live.global_settings.reduce_motion = false;
            writer.enqueue(live.clone());
            assert!(writer.flush_for_exit(&live).is_err());
            let pending = temp_path_for(store.extensions_path());
            assert!(pending.is_file());
            assert!(
                StateStore::new(paths.clone())
                    .load_with_report()
                    .unwrap()
                    .write_protected
            );
            drop(locked);
            writer.flush_for_exit(&live).unwrap();
            assert!(!pending.exists());
            assert!(!store.load().unwrap().global_settings.reduce_motion);
        }

        let future = br#"{"SchemaVersion":999,"Organizers":[]}"#;
        fs::write(store.state_path(), future).unwrap();
        writer.enqueue(live.clone());
        assert!(writer.flush_for_exit(&live).is_err());
        assert!(writer.flush_for_exit(&live).is_err());
        assert_eq!(fs::read(store.state_path()).unwrap(), future);
        drop(writer);
        let protected = StateStore::new(paths);
        let report = protected.load_with_report().unwrap();
        assert!(report.write_protected);
        let read_only = BackgroundStateWriter::new(protected);
        read_only.flush_for_exit(&report.state).unwrap();
        assert_eq!(read_only.write_count(), 0);
        drop(read_only);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn background_writer_debounce_and_lock_retry() {
        let mk_err = |k| std::io::Error::new(k, "");
        assert!(is_transient_lock_error(&mk_err(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(!is_transient_lock_error(&mk_err(
            std::io::ErrorKind::NotFound
        )));
        let dir = std::env::temp_dir().join(format!("tp-s-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("mkdir");
        let st = StateStore::new(AppPaths::from_test_root(&dir));
        let named = |n: &str| AppStateV2 {
            organizers: vec![OrgDef {
                name: n.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let w = BackgroundStateWriter::with_debounce(st.clone(), Duration::from_millis(40));
        for i in 0..20 {
            w.enqueue(named(&format!("b-{i}")));
        }
        w.flush_blocking().expect("flush");
        assert!(w.write_count() <= 2 && st.load().expect("l").organizers[0].name == "b-19");
        drop(w);
        let slow = BackgroundStateWriter::with_debounce(st.clone(), Duration::from_secs(10));
        slow.enqueue(named("drop-ok"));
        drop(slow);
        assert_eq!(st.load().expect("l").organizers[0].name, "drop-ok");
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock_f = || {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(st.state_path())
                    .expect("lk")
            };
            let f = lock_f();
            let th = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                drop(f);
            });
            assert_eq!(
                st.load_with_report().expect("retry").status,
                StateLoadStatus::Loaded
            );
            th.join().expect("join");
            let _ = fs::remove_file(st.backup_path());
            let f2 = lock_f();
            assert!(st.load_with_report().expect("blocked").write_protected);
            drop(f2);
            assert!(!st.reload_and_unlock().expect("unlock").write_protected);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
