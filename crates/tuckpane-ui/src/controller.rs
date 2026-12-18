//! Reactive application controller (`AppController`), GPUI `Global` handle (`TuckPaneAppState`),
//! incremental `(file_len, mtime_nanos)` metadata cache, content-hashed LRU icon cache, and
//! decoupled `WindowRouteRequest` router bridged to `tuckpane-app`.

pub mod appearance;
mod backup;
mod batch;
mod collection;
mod creation;
mod folders;
mod launch;
mod organize;
pub(crate) use organize::{OrganizeDraft, OrganizePreview};
mod persistence;
mod station;
mod tabs;

pub(crate) use batch::{DrawerEdit, apply_drawer_item_scale};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui_kit::{App, ClipboardItem, Context, Entity, EventEmitter, Global, RenderImage, Window};
use sha2::{Digest, Sha256};
use tuckpane_core::documents::{DocumentStore, PortableNoteDocument, PortableTodoDocument};
use tuckpane_core::engine::{
    AutoOrganizeCandidate, AutoOrganizePlannedMove, AutoOrganizeRules, AutoOrganizeTarget,
    AutoOrganizeUndoEntry, DesktopItemSnapshot, DesktopUpdateMatchRules, DropValidator,
    OrganizerContainment, OrganizerItemSnapshot, OrganizerKinds, OrganizerSortOrder,
    SortableItemMetadata, organizer_item_key,
};
use tuckpane_core::grid::FreeGridSlotMap;
use tuckpane_core::i18n::I18n;
use tuckpane_core::layout::{
    DesktopGridSnapMath, DesktopGridSnapTarget, DisplayInfo as CoreDisplayInfo, EdgeStackAlignMath,
    EdgeStackCandidate, LayoutSnapshotMath, PointPx, RectPx, TransitionCanvasPlan,
};
use tuckpane_core::models::{
    AppLanguage, AppPaths, AppStateV2, AutoOrganizeSource, BackgroundStateWriter,
    DesktopOriginLedger, GlobalSettings, LayoutSnapshot, LayoutSnapshotStore, NoteTheme,
    OrganizerDefinition as OrgDef, OrganizerDeleteDisposition as DelDisp,
    OrganizerDockEdge as Edge, OrganizerExpandedContentMode as Cm, OrganizerExpansionMode as Em,
    OrganizerLayout, OrganizerPlacementMode as Pm, OrganizerSortCriterion, PathError,
    StateLoadStatus, StateStore, ThemeTarget, WidgetItem, WidgetItemKind as Kind, WidgetPosition,
    is_ancestor_str, normalize_path, normalize_path_str, paths_overlap,
};
use tuckpane_win32::desktop_grid::{read_desktop_icon_layout, read_selected_desktop_paths};
use tuckpane_win32::display::{PhysicalRect, enumerate_displays};
use tuckpane_win32::registry::{
    ContextMenuScope, ContextMenuService, ContextMenuState, ContextMenuStatus,
    StartupRegistryService,
};
use tuckpane_win32::running_apps::close_processes_in_dir;
use tuckpane_win32::shell_icons::{
    DEFAULT_ICON_SIZE_PX, extract_shell_icon, is_raster_image_extension,
};
use tuckpane_win32::shell_launch::{
    RecycleOutcome, compare_logical, inspect_reparse_point, launch_with_shell, reveal_in_explorer,
    send_to_recycle_bin,
};
use tuckpane_win32::shell_ops::{
    ClipboardDropEffect, ShellFileOpOptions, get_clipboard_files, notify_shell_created,
    notify_shell_moved, set_clipboard_files, shell_copy_item, shell_move_item,
};
use tuckpane_win32::shortcut::{
    ShortcutInspection, create_shortcut, inspect_link, repair_moved_shortcut_if_needed,
};
use tuckpane_win32::updater::{
    DEFAULT_RELEASE_REPO, check_latest_github_release, download_and_verify_release,
    launch_downloaded_update,
};
use uuid::Uuid;

use crate::theme::{AppearancePreference, TuckPaneThemeTokens, sync_gpui_theme};

type Res<T> = Result<T, String>;
type FloatingRects = (CoreDisplayInfo, f64, Vec<(Uuid, RectPx)>);
type Req = WindowRouteRequest;
type Ev = AppEvent;
type MetaFp = (u64, i128, Kind);
type CachedMeta = (Option<MetaFp>, i32, FileQuickMeta, Option<DocPreviewMeta>);

macro_rules! helper_fns {
    ($($item:item)*) => { $($item)* };
}
helper_fns! {
    fn err_str<T, E: ToString>(r: Result<T, E>) -> Res<T> { r.map_err(|e| e.to_string()) }
    fn path_str(p: &Path) -> String { p.to_string_lossy().into_owned() }
    fn path_ext(p: &Path) -> &str { p.extension().and_then(|e| e.to_str()).unwrap_or_default() }
    fn dotted_ext(p: &Path) -> String { let e = path_ext(p); if e.is_empty() { String::new() } else { format!(".{e}") } }
    fn fname(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
    fn unsafe_reparse(p: &Path) -> bool { inspect_reparse_point(p).ok().is_some_and(|r| r.is_reparse_point && !r.is_safe()) }
    fn shell_opts(allow_elevation_ui: bool)
        -> ShellFileOpOptions { ShellFileOpOptions { allow_undo: true, allow_elevation_ui, no_confirmation: true } }
}

#[derive(Debug, Clone)]
pub enum WindowRouteRequest {
    OpenConsole,
    OpenDrawerAppearance(Uuid),
    CloseDrawerAppearance(u64),
    FocusConsole,

    OpenNote(PathBuf),
    OpenTodo(PathBuf),
    SyncOrganizerWindows,
    SwitchDrawerTab {
        from: Uuid,
        to: Uuid,
    },
    BeginFileDrag {
        id: Uuid,
        paths: Vec<PathBuf>,
    },
    FocusAndExpandOrganizer(Uuid),
    BeginRename(Uuid),
    RepositionOrganizer {
        id: Uuid,
        rect: PhysicalRect,
    },
    SetOrganizerExpanded {
        id: Uuid,
        expanded: bool,
        epoch: u64,
    },
    SetOrganizerTransitionBounds {
        id: Uuid,
        rect: PhysicalRect,
        transparent_morph: bool,
    },
    CommitOrganizerRestingBounds {
        id: Uuid,
        epoch: u64,
        expanded: bool,
    },

    ApplyQuickHide(bool),

    SyncWatchers,
    RefreshTray,
    QuitApp,
}

pub type WindowRouterCallback = Arc<dyn Fn(WindowRouteRequest) + Send + Sync>;

#[derive(Debug, Clone)]
pub enum AppEvent {
    RemindersChanged,
    LaunchStatusChanged(PathBuf),
    LaunchFailed(PathBuf, String),
    StateChanged,
    StationReferencesChanged,
    FileMoved(PathBuf, PathBuf),
    OrganizersCreated(Vec<Uuid>),
    WindowAvailabilityChanged,
    SaveStatusChanged,
    CreationFinished {
        request: Uuid,
        result: Res<Uuid>,
    },
    AppearanceChanged(AppearancePreference),
    DrawerAppearanceChanged(Uuid),
    OrganizerMessage(Uuid, String),
    LanguageChanged(AppLanguage),
    OrganizerItemsRefreshed(Uuid),
    IconLoaded(String),
    OrganizerExpansionChanged(Uuid, bool),
    OrganizerTransitionPrepared {
        id: Uuid,
        epoch: u64,
        target_expanded: bool,
    },
    OrganizerTransitionCommitted {
        id: Uuid,
        epoch: u64,
        expanded: bool,
    },
    MarqueeSelectionChanged,
    MonitorBackdropsUpdated,

    QuickHideChanged(bool),
    TransferChanged,
    StatusMessage(String),
    UpdateStateChanged,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionPlanState {
    pub epoch: u64,
    pub plan: TransitionCanvasPlan,
    pub target_expanded: bool,
    pub compact_tile_size_dip: f64,
    pub compact_corner_radius_dip: f32,
    pub prepared: bool,
}

#[derive(Clone)]
pub struct CachedMonitorBackdrop {
    pub blur_px: u8,
    pub monitor_rect_phys: PhysicalRect,
    pub image: Arc<RenderImage>,
}

pub fn pick_monitor_backdrop_for_rect(
    backdrops: &[CachedMonitorBackdrop],
    rect: PhysicalRect,
) -> Option<&CachedMonitorBackdrop> {
    let c = rect.center();
    backdrops
        .iter()
        .find(|b| b.monitor_rect_phys.contains_point(c))
        .or_else(|| {
            backdrops
                .iter()
                .filter_map(|b| {
                    Some((b, rect.intersect(b.monitor_rect_phys)?.area())).filter(|x| x.1 > 0)
                })
                .max_by_key(|x| x.1)
                .map(|x| x.0)
        })
        .or_else(|| {
            backdrops.iter().min_by_key(|b| {
                let m = b.monitor_rect_phys.center();
                let (dx, dy) = ((c.x - m.x) as i64, (c.y - m.y) as i64);
                dx * dx + dy * dy
            })
        })
}

#[derive(Debug, Clone)]
pub struct OrganizerFolderSnapshot {
    pub organizer_id: Uuid,
    pub directory: PathBuf,
    pub directory_exists: bool,
    pub items: Arc<[WidgetItem]>,
    pub last_refreshed_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocPreviewMeta {
    pub palette: NoteTheme,
    pub todo_done: usize,
    pub todo_total: usize,
    pub has_content: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileQuickMeta {
    pub ext_badge: String,
    pub size_label: String,
    pub modified_label: String,
    pub is_raster_image: bool,
    pub is_svg: bool,
}

#[derive(Debug, Clone)]
pub struct CreateOrganizerSpec {
    pub name: String,
    pub placement_mode: Pm,
    pub expansion_mode: Em,
    pub expanded_content_mode: Cm,
    pub dock_edge: Edge,
    pub rows: i32,
    pub columns: i32,
    pub compact_scale: f64,
    pub canvas_scale: f64,
    pub item_scale: f64,
    pub custom_directory: Option<PathBuf>,
}

impl Default for CreateOrganizerSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            placement_mode: Pm::Floating,
            expansion_mode: Em::Collapsible,
            expanded_content_mode: Cm::Icon,
            dock_edge: Edge::Right,
            rows: 3,
            columns: 3,
            compact_scale: 1.5,
            canvas_scale: 1.0,
            item_scale: 1.0,
            custom_directory: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoOrganizeRunReport {
    pub moved: usize,
    pub shortcuts: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoOrganizeUndoReport {
    pub restored: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopUpdateSyncReport {
    pub synced: usize,
    pub deduplicated: usize,
    pub locked: usize,
    pub mismatched: usize,
    pub locked_names: Vec<String>,
    pub mismatched_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppUpdatePathRepairReport {
    pub repaired: usize,
    pub unchanged: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DesktopUpdateScanState {
    pub status: String,
    pub matched_count: usize,
    pub locked_count: usize,
    pub cleanup_count: usize,
    pub mismatched_apps: usize,
    pub locked_paths: Vec<(PathBuf, PathBuf, Uuid)>,
}

#[derive(Debug, Clone)]
pub struct UpdateCheckState {
    pub current_version: String,
    pub available_version: Option<String>,
    pub status: String,
    pub last_checked: Option<String>,
    pub progress: Option<f32>,
    pub release_notes: String,
    pub backup_path: Option<PathBuf>,
    pub checking: bool,
    pub downloading: bool,
    pub prepared: Option<tuckpane_win32::updater::VerifiedPackage>,
    pub download_url: Option<String>,
    pub sha256_url: Option<String>,
    pub asset_name: Option<String>,
    pub html_url: Option<String>,
}

impl Default for UpdateCheckState {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").into(),
            available_version: None,
            status: String::new(),
            last_checked: None,
            progress: None,
            release_notes: String::new(),
            backup_path: None,
            checking: false,
            downloading: false,
            prepared: None,
            download_url: None,
            sha256_url: None,
            asset_name: None,
            html_url: None,
        }
    }
}

#[derive(Clone)]
pub struct TuckPaneAppState {
    pub controller: Entity<AppController>,
}
impl Global for TuckPaneAppState {}
impl TuckPaneAppState {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }
    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }
}

pub const DEFAULT_MAX_UNIQUE_ICONS: usize = 256;
pub const COLLAPSED_ICON_PREFETCH_LIMIT: usize = 4;

pub fn hash_icon_rgba(width: u32, height: u32, straight_rgba: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(width.to_le_bytes());
    h.update(height.to_le_bytes());
    h.update(straight_rgba);
    h.finalize().into()
}

mod icons;
mod reminders;
pub use icons::ContentHashedIconCache;
pub(crate) use icons::icon_pixels;

macro_rules! pub_read_fns {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty : |$s:ident| $body:expr;)*) => {
        $(pub fn $name(&self, $($arg: $ty),*) -> $ret { let $s = self; $body })*
    };
}
macro_rules! pub_mut_fns {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty : |$s:ident| $body:expr;)*) => {
        $(pub fn $name(&mut self, $($arg: $ty),*) -> $ret { let $s = self; $body })*
    };
}
macro_rules! pub_routes {
    ($($name:ident($($arg:ident : $ty:ty),*) => $req:expr;)*) => {
        $(pub fn $name(&self, $($arg: $ty),*) { self.route($req); })*
    };
}
macro_rules! pub_bool_modes {
    ($($set:ident, $tog:ident, $field:ident, $req:path, $ev:path;)*) => {
        $(
            pub fn $tog(&mut self, cx: &mut Context<Self>) { self.$set(!self.rt.$field, cx); }
            pub fn $set(&mut self, v: bool, cx: &mut Context<Self>) {
                if self.rt.$field != v {
                    self.rt.$field = v;
                    self.route($req(v));
                    cx.emit($ev(v));
                    cx.notify();
                }
            }
        )*
    };
}
macro_rules! pub_set_diff {
    ($($name:ident, $field:ident : $ty:ty, $ev:expr;)*) => {
        $(pub fn $name(&mut self, next: $ty, cx: &mut Context<Self>) {
            if self.rt.$field != next { self.rt.$field = next; cx.emit($ev); cx.notify(); }
        })*
    };
}

#[derive(Default)]
struct ControllerRuntime {
    failed_windows: HashSet<Uuid>,
    backup_busy: bool,
    creation: Option<creation::InFlight>,
    saves: persistence::SaveStatus,
    pending_collection: Vec<PathBuf>,
    schedule: organize::Schedule,
    appearance_clipboard: Option<appearance::DrawerAppearance>,
    appearance_editor: Option<Uuid>,
    launches: launch::Launches,
    appearance: AppearancePreference,
    folder_cache: HashMap<Uuid, OrganizerFolderSnapshot>,
    entry_meta_cache: folders::FileMetadata,
    scans: folders::ScanQueue,
    #[cfg(test)]
    doc_parse_count: usize,
    icons: icons::IconWork,
    drop_hovered_organizers: HashSet<Uuid>,
    transition_epoch_seq: u64,
    active_transition_epochs: HashMap<Uuid, u64>,
    active_transition_plans: HashMap<Uuid, TransitionPlanState>,
    monitor_backdrops_by_target: HashMap<ThemeTarget, Vec<CachedMonitorBackdrop>>,
    organizer_window_rects: HashMap<Uuid, PhysicalRect>,
    pending_backdrop_drops: Vec<Arc<RenderImage>>,
    busy_organizers: HashSet<Uuid>,
    marquee_selected_organizers: HashSet<Uuid>,

    quick_hide_active: bool,
    last_auto_organize_undo: Vec<organize::RecordedChange>,
    desktop_update_state: DesktopUpdateScanState,
    update_state: UpdateCheckState,
    update_cancel_token: Option<Arc<AtomicBool>>,
    update_op_seq: u64,
}

pub struct AppController {
    reminders: Result<tuckpane_core::models::reminders::TodoReminders, String>,
    paths: AppPaths,
    state_store: StateStore,
    state_writer: Arc<BackgroundStateWriter>,
    state: AppStateV2,
    state_load_status: StateLoadStatus,
    state_write_protected: bool,
    state_write_protection_reason: Option<String>,
    i18n: I18n,
    snapshot_store: LayoutSnapshotStore,
    ledger: DesktopOriginLedger,
    icon_cache: ContentHashedIconCache,
    expanded_organizers: HashSet<Uuid>,
    last_error: Option<String>,
    router: Option<WindowRouterCallback>,
    rt: ControllerRuntime,
}

impl EventEmitter<AppEvent> for AppController {}

impl AppController {
    /// Synchronously hydrate a headless controller without a GPUI executor.
    pub fn new(paths: AppPaths, router: Option<WindowRouterCallback>) -> Self {
        let mut ctrl = Self::load_config(paths, router);
        let ids: Vec<_> = ctrl.active_organizers().map(|o| o.id).collect();
        for id in ids {
            ctrl.refresh_organizer_items_sync(id);
        }
        ctrl
    }

    /// Open the desktop first. Its caller schedules folder work after registration.
    pub fn load_config(paths: AppPaths, router: Option<WindowRouterCallback>) -> Self {
        let _ = paths.ensure_created();
        let state_store = StateStore::new(paths.clone());
        let (state, status, protected, reason, load_err) = match state_store.load_with_report() {
            Ok(r) => {
                let reason = r.write_protection_reason().map(str::to_string);
                tracing::info!(path = %state_store.state_path().display(), status = ?r.status, organizers = r.state.organizers.len(), "loaded AppStateV2");
                (r.state, r.status, r.write_protected, reason, None)
            }
            Err(err) => {
                let msg = err.to_string();
                tracing::error!(error = %msg, "failed to load AppStateV2; falling back to defaults");
                let reason = state_store.write_protection_reason();
                let st = StateLoadStatus::FallbackWriteProtected {
                    reason: reason.clone().unwrap_or_else(|| msg.clone()),
                };
                (AppStateV2::default(), st, true, reason, Some(msg))
            }
        };
        let i18n = I18n::new(state.global_settings.language);
        let expanded_organizers = always_expanded_ids(&state.organizers);
        Self {
            reminders: tuckpane_core::models::reminders::TodoReminders::open(&paths.local_root)
                .map_err(|e| {
                    tracing::warn!(error = %e, "failed to load task reminders");
                    e.to_string()
                }),
            state_writer: Arc::new(BackgroundStateWriter::new(state_store.clone())),
            snapshot_store: LayoutSnapshotStore::new(paths.layout_snapshots_path()),
            ledger: DesktopOriginLedger::new(paths.desktop_origins_path()),
            paths,
            state_store,
            state,
            state_load_status: status,
            state_write_protected: protected,
            state_write_protection_reason: reason,
            i18n,
            icon_cache: ContentHashedIconCache::with_default_capacity(),
            expanded_organizers,
            last_error: load_err,
            router,
            rt: ControllerRuntime::default(),
        }
    }

    helper_fns! {
        pub fn from_env(router: Option<WindowRouterCallback>) -> Self { Self::new(AppPaths::from_env(), router) }
        fn route(&self, req: Req) { if let Some(r) = &self.router { r(req); } }
        fn sync_windows_and_watchers(&self) { self.route(Req::SyncOrganizerWindows); self.route(Req::SyncWatchers); }
        fn record_err(&mut self, err: impl ToString, cx: &mut Context<Self>)
            -> String { let msg = err.to_string(); self.last_error = Some(msg.clone()); cx.notify(); msg }
        fn require_dir(&self, id: Uuid) -> Res<PathBuf> { self.organizer_storage_path(id).ok_or_else(|| "organizer directory unavailable".into()) }
        fn route_exp(&mut self, id: Uuid, expanded: bool, cx: &mut Context<Self>) {
            self.icon_expansion(id, expanded, cx);
            let epoch = self.next_transition_epoch();
            self.rt.active_transition_epochs.insert(id, epoch);
            self.route(Req::SetOrganizerExpanded { id, expanded, epoch });
            cx.emit(Ev::OrganizerExpansionChanged(id, expanded));
        }
    }

    pub_bool_modes! {

        set_quick_hide, toggle_quick_hide, quick_hide_active, Req::ApplyQuickHide, Ev::QuickHideChanged;
    }
    pub_set_diff! {
        set_marquee_selected_organizers, marquee_selected_organizers: HashSet<Uuid>, Ev::MarqueeSelectionChanged;
    }

    pub_read_fns! {
        paths() -> &AppPaths : |s| &s.paths;
        state() -> &AppStateV2 : |s| &s.state;
        settings() -> &GlobalSettings : |s| &s.state.global_settings;
        i18n() -> I18n : |s| s.i18n;
        language() -> AppLanguage : |s| s.i18n.language();
        appearance() -> AppearancePreference : |s| s.rt.appearance;
        tokens(w: &Window) -> TuckPaneThemeTokens : |s| TuckPaneThemeTokens::resolve(s.rt.appearance, w.appearance());
        organizers() -> &[OrgDef] : |s| &s.state.organizers;
        root_organizers() -> Vec<&OrgDef> : |s| s.visible_roots();
        organizer(id: Uuid) -> Option<&OrgDef> : |s| s.state.organizers.iter().find(|o| o.id == id && s.state.is_active_organizer(id));
        organizer_storage_path(id: Uuid) -> Option<PathBuf> : |s| s.paths.resolve_organizer_storage_path(s.organizer(id)?).ok();
        folder_snapshot(id: Uuid) -> Option<&OrganizerFolderSnapshot> : |s| s.rt.folder_cache.get(&id);
        doc_preview_meta(p: &str) -> Option<&DocPreviewMeta> : |s| s.rt.entry_meta_cache.get(&p.to_ascii_lowercase()).and_then(|e| e.3.as_ref());
        file_quick_meta(p: &str) -> Option<&FileQuickMeta> : |s| s.rt.entry_meta_cache.get(&p.to_ascii_lowercase()).map(|e| &e.2);
        is_organizer_drop_hovered(id: Uuid) -> bool : |s| s.rt.drop_hovered_organizers.contains(&id);
        cached_icon(p: &str) -> Option<Arc<RenderImage>> : |s| s.icon_cache.get(&p.to_ascii_lowercase());
        is_organizer_marquee_selected(id: Uuid) -> bool : |s| s.rt.marquee_selected_organizers.contains(&id);

        is_quick_hide_active() -> bool : |s| s.rt.quick_hide_active;
        layout_snapshots() -> Vec<LayoutSnapshot> : |s| s.snapshot_store.load().snapshots;
        last_error() -> Option<&str> : |s| s.last_error.as_deref();
        desktop_update_state() -> &DesktopUpdateScanState : |s| &s.rt.desktop_update_state;
        update_state() -> &UpdateCheckState : |s| &s.rt.update_state;
        has_auto_organize_undo() -> bool : |s| !s.transfer_active() && !s.rt.last_auto_organize_undo.is_empty();
        is_state_write_protected() -> bool : |s| s.state_write_protected || s.state_store.is_write_protected();
        state_write_protection_reason()
            -> Option<&str> : |s| s.is_state_write_protected().then_some(s.state_write_protection_reason.as_deref()).flatten();
        active_transition_epoch(id: Uuid) -> Option<u64> : |s| s.rt.active_transition_epochs.get(&id).copied();
        is_stale_transition_epoch(id: Uuid, ep: u64) -> bool : |s| s.rt.active_transition_epochs.get(&id).is_some_and(|&a| a != ep);
        monitor_backdrops(t: ThemeTarget) -> &[CachedMonitorBackdrop] : |s| s.rt.monitor_backdrops_by_target.get(&t).map_or(&[], Vec::as_slice);
        monitor_backdrop_for_rect(t: ThemeTarget, r: PhysicalRect)
            -> Option<CachedMonitorBackdrop> : |s| pick_monitor_backdrop_for_rect(s.monitor_backdrops(t), r).cloned();
        organizer_window_rect(id: Uuid) -> Option<PhysicalRect> : |s| s.rt.organizer_window_rects.get(&id).copied();
        is_interaction_busy() -> bool : |s| s.transfer_active() || s.rt.appearance_editor.is_some() || !s.rt.busy_organizers.is_empty();
        appearance_editor() -> Option<Uuid> : |s| s.rt.appearance_editor;
        transition_plan_state(id: Uuid) -> Option<TransitionPlanState> : |s| s.rt.active_transition_plans.get(&id).copied();
        is_organizer_expanded(id: Uuid) -> bool : |s| s.organizer(id).map_or_else(
            || s.expanded_organizers.contains(&id),
            |o| o.placement_mode != Pm::Dock && (o.expansion_mode == Em::AlwaysExpanded || s.expanded_organizers.contains(&id)),
        );
        is_startup_enabled() -> bool : |s| {
            let fb = s.state.global_settings.start_with_windows;
            if s.paths.is_test_mode { fb } else { StartupRegistryService::live().is_enabled().unwrap_or(fb) }
        };
        context_menu_state(scope: ContextMenuScope) -> ContextMenuState : |s| {
            let state = |status| ContextMenuState { status, executable: None };
            if s.paths.is_test_mode { return state(ContextMenuStatus::Disabled); }
            let Ok(exe) = std::env::current_exe() else { return state(ContextMenuStatus::Unverified); };
            ContextMenuService::live(exe, scope).read_state()
                .unwrap_or_else(|_| state(ContextMenuStatus::Unverified))
        };
        icon_prefetch_paths(id: Uuid, expanding: bool) -> Vec<String> : |s| {
            let Some(sn) = s.folder_snapshot(id) else { return Vec::new(); };
            let limit = match s.organizer(id) {
                Some(o) if expanding || s.is_organizer_expanded(id) => {
                    let rows = o.layout.rows.max(1) as usize;
                    let cols = o.layout.columns.max(1) as usize;
                    rows.saturating_mul(cols).min(DEFAULT_MAX_UNIQUE_ICONS)
                }
                _ => COLLAPSED_ICON_PREFETCH_LIMIT,
            };
            let mut out = Vec::new();
            let mut push = |p: &str| if !p.is_empty() && s.cached_icon(p).is_none() { out.push(p.to_string()); };
            for it in sn.items.iter().take(limit) {
                if it.kind == Kind::Organizer {
                    if let Some(cs) = it.organizer_id.and_then(|cid| s.folder_snapshot(cid)) {
                        cs.items.iter().take(COLLAPSED_ICON_PREFETCH_LIMIT).for_each(|x| push(&x.full_path));
                    }
                } else { push(&it.full_path); }
            }
            out
        };
    }

    pub_mut_fns! {
        prefetch_organizer_icons(id: Uuid, expanding: bool, cx: &mut Context<Self>) -> () : |s| {
            s.warm_icons(id, expanding, cx);
        };
        set_organizer_drop_hovered(id: Uuid, h: bool, cx: &mut Context<Self>) -> () : |s|
            if if h { s.rt.drop_hovered_organizers.insert(id) } else { s.rt.drop_hovered_organizers.remove(&id) } { cx.notify(); };
        flush_evicted_icons(win: Option<&mut Window>, cx: &mut App) -> () : |s| {
            let mut w = win;
            for img in s.icon_cache.drain_pending_drops() { cx.drop_image(img, w.as_deref_mut()); }
            s.flush_evicted_backdrops(w, cx);
        };
        flush_evicted_backdrops(win: Option<&mut Window>, cx: &mut App) -> () : |s| {
            let mut w = win;
            for img in std::mem::take(&mut s.rt.pending_backdrop_drops) { cx.drop_image(img, w.as_deref_mut()); }
        };
        clear_icon_cache(cx: &mut App) -> () : |s| {
            s.rt.icons.clear();
            s.icon_cache.clear();
            s.update_backdrops(HashMap::clear);
            s.flush_evicted_icons(None, cx);
        };
        clear_error(cx: &mut Context<Self>) -> () : |s| { s.last_error = None; cx.notify(); };
        reveal_in_explorer(path: &Path, cx: &mut Context<Self>) -> Res<()> : |s| reveal_in_explorer(path).map_err(|e| s.record_err(e, cx));
        copy_path(path: &Path, cx: &mut Context<Self>) -> () : |s| {
            cx.write_to_clipboard(ClipboardItem::new_string(path_str(path)));
            s.set_toast(s.i18n.get("Copied").to_string(), cx);
        };
        create_note_in(id: Uuid, name: &str, cx: &mut Context<Self>) -> Res<PathBuf> : |s| s.create_doc_in_organizer(id, name, false, cx);
        create_note_in_dir(dir: &Path, name: &str, _cx: &mut Context<Self>) -> Res<PathBuf> : |s| s.create_doc_in_dir_inner(dir, name, false);
        create_todo_in_dir(dir: &Path, name: &str, _cx: &mut Context<Self>) -> Res<PathBuf> : |s| s.create_doc_in_dir_inner(dir, name, true);
        create_todo_in(id: Uuid, name: &str, cx: &mut Context<Self>) -> Res<PathBuf> : |s| s.create_doc_in_organizer(id, name, true, cx);
        copy_or_cut_items(paths: &[PathBuf], cut: bool, cx: &mut Context<Self>) -> Res<()> : |s| {
            err_str(set_clipboard_files(paths, if cut { ClipboardDropEffect::Move } else { ClipboardDropEffect::Copy }))?;
            s.set_toast(s.i18n.get("Copied").to_string(), cx);
            Ok(())
        };
        paste_clipboard_into(id: Uuid, cx: &mut Context<Self>) -> Res<()> : |s| {
            if s.is_station(id) {
                let count=s.paste_into_station(id, cx)?;
                s.report_staged(id,count,cx);
                return Ok(());
            }
            let Some(c) = err_str(get_clipboard_files())? else { return Ok(()); };
            s.import_paths_into_organizer(id, c.paths, c.effect == ClipboardDropEffect::Copy, cx)
        };
        apply_free_grid_slots(id: Uuid, slots: BTreeMap<String, i32>, order: Vec<String>, cx: &mut Context<Self>) -> bool : |s| {
            if let Err(err) = s.ensure_writable() {s.set_toast(err,cx);return false;}
            let Some(org) = s.state.organizers.iter_mut().find(|o| o.id==id) else {return false};
            if org.item_slots==slots && org.item_order==order {return true;}
            org.item_slots = slots;
            org.item_order = order;
            s.rt.scans.order_changed(id);
            if let Some(folder) = s.rt.folder_cache.get_mut(&id) {
                Self::apply_item_order(Arc::make_mut(&mut folder.items),&org.item_order);
                folder.last_refreshed_utc = Utc::now();
            }
            s.enqueue_state();
            cx.emit(Ev::OrganizerItemsRefreshed(id));
            cx.notify();
            true
        };
        import_desktop_selection(id: Uuid, cx: &mut Context<Self>) -> Res<()> : |s| {
            let sel = if s.paths.is_test_mode {Vec::new()} else {read_selected_desktop_paths()};
            if sel.is_empty() {return Err(s.i18n.get("ImportDesktopSelectionEmpty").to_string());}
            s.import_paths_into_organizer(id, sel, false, cx)
        };
        request_set_organizer_expanded(id: Uuid, expanded: bool) -> u64 : |s| {
            let epoch = s.next_transition_epoch();
            s.rt.active_transition_epochs.insert(id, epoch);
            s.route(Req::SetOrganizerExpanded { id, expanded, epoch });
            epoch
        };
        next_transition_epoch() -> u64 : |s| {
            s.rt.transition_epoch_seq = s.rt.transition_epoch_seq.wrapping_add(1).max(1);
            s.rt.transition_epoch_seq
        };
        set_all_monitor_backdrops(next: HashMap<ThemeTarget, Vec<CachedMonitorBackdrop>>) -> () : |s| s.update_backdrops(|m| *m = next);
        notify_monitor_backdrops_updated(cx: &mut Context<Self>) -> () : |s| {
            s.flush_evicted_backdrops(None, cx);
            cx.emit(Ev::MonitorBackdropsUpdated);
            cx.notify();
        };
        set_organizer_window_rect(id: Uuid, rect: PhysicalRect) -> () : |s| if !rect.is_empty() { s.rt.organizer_window_rects.insert(id, rect); };
        remove_organizer_window_rect(id: Uuid) -> () : |s| {
            s.rt.organizer_window_rects.remove(&id);
            s.rt.busy_organizers.remove(&id);
        };
        set_appearance_editor(id: Option<Uuid>) -> () : |s| s.rt.appearance_editor=id;
        set_interaction_busy(id: Uuid, busy: bool) -> () : |s| {
            if busy { s.rt.busy_organizers.insert(id); } else { s.rt.busy_organizers.remove(&id); }
        };
        set_transition_plan_state(id: Uuid, state: Option<TransitionPlanState>) -> () : |s| if let Some(st) = state {
            s.rt.active_transition_epochs.insert(id, st.epoch);
            s.rt.active_transition_plans.insert(id, st);
        } else { s.rt.active_transition_plans.remove(&id); };
        delete_layout_snapshot(id: Uuid, cx: &mut Context<Self>) -> Res<bool> : |s| {
            let r = err_str(s.snapshot_store.delete_snapshot(id))?;
            cx.emit(Ev::StateChanged); cx.notify(); Ok(r)
        };
        export_layout_snapshots(dest: &Path, cx: &mut Context<Self>)
            -> Res<()> : |s| { err_str(s.snapshot_store.export_to_file(dest))?; cx.notify(); Ok(()) };
        import_layout_snapshots(src: &Path, cx: &mut Context<Self>) -> Res<usize> : |s| {
            let n = err_str(s.snapshot_store.import_from_file(src))?;
            cx.emit(Ev::StateChanged); cx.notify(); Ok(n)
        };
        cancel_update(cx: &mut Context<Self>) -> () : |s| {
            s.rt.update_state.prepared=None;
            if let Some(tok) = s.rt.update_cancel_token.take() {
                tok.store(true, Ordering::Relaxed);
            }
            s.rt.update_op_seq = s.rt.update_op_seq.wrapping_add(1).max(1);
            let msg = s.i18n.get("UpdateCancelled").to_string();
            let u = &mut s.rt.update_state;
            (u.checking, u.downloading, u.progress) = (false, false, None);
            u.status = msg.clone();
            s.set_toast(msg, cx);
            cx.emit(Ev::UpdateStateChanged); cx.notify();
        };
        flush_state_blocking() -> Res<()> : |s| err_str(s.state_writer.flush_blocking());
        flush_state_for_exit() -> Res<()> : |s| err_str(s.state_writer.flush_for_exit(&s.state));
        set_language(language: AppLanguage, cx: &mut Context<Self>) -> () : |s| {
            s.mutate_state(cx, |st| st.global_settings.language = language);
            let _ = sync_gpui_theme(s.rt.appearance, language, None, cx);
            cx.emit(Ev::LanguageChanged(language));
        };
        set_appearance(pref: AppearancePreference, w: Option<&Window>, cx: &mut Context<Self>) -> () : |s| {
            s.rt.appearance = pref;
            let _ = sync_gpui_theme(pref, s.language(), w, cx);
            cx.emit(Ev::AppearanceChanged(pref)); cx.notify();
        };
        rebuild_organizer_dir(id: Uuid, cx: &mut Context<Self>) -> Res<PathBuf> : |s| {
            let dir = s.require_dir(id)?;
            err_str(fs::create_dir_all(&dir))?;
            s.refresh_organizer_items(id, cx); s.route(Req::SyncWatchers); Ok(dir)
        };
        sync_startup_registry(enabled: bool, cx: &mut Context<Self>) -> Res<()> : |s| {
            s.mutate_state(cx, |st| st.global_settings.start_with_windows = enabled);
            if s.paths.is_test_mode { return Ok(()); }
            let exe = err_str(std::env::current_exe())?;
            err_str(StartupRegistryService::live().apply(enabled, &exe, false)).map(|_| ())
        };
        open_storage_folder(id: Uuid, cx: &mut Context<Self>) -> Res<()> : |s| {
            let dir = s.require_dir(id)?;
            if !dir.exists() { return Err(s.i18n.get("MissingStorageMessage").to_string()); }
            launch_with_shell(&dir, None).map(|_| ()).map_err(|e| s.record_err(e, cx))
        };
        create_folder_in(id: Uuid, name: &str, cx: &mut Context<Self>) -> Res<PathBuf> : |s| {
            let dir = s.require_dir(id)?;
            err_str(fs::create_dir_all(&dir))?;
            let target = allocate_unique_path(&dir, &sanitize_simple_name(name, "New Folder"));
            err_str(fs::create_dir_all(&target))?;
            notify_shell_created(&target); s.refresh_organizer_items(id, cx); Ok(target)
        };

        delete_items_to_recycle_bin(paths: &[PathBuf], org_id: Option<Uuid>, cx: &mut Context<Self>) -> Res<usize> : |s| {
            let mut n = 0usize;
            let mut grouped = Vec::new();
            let mut failure = None;
            for p in paths.iter().filter(|p| p.exists()) {
                if let Err(e) = err_str(send_to_recycle_bin(p)) {
                    failure = Some(e);
                    break;
                }
                if let Some(oid) = org_id && let Some(rel) = p.file_name().and_then(|x| x.to_str()) {
                    s.ledger.record_removed_from_organizer(oid, rel);
                    if s.state.extensions.item_groups.get(&oid).is_some_and(|m|m.contains_key(rel)) {
                        grouped.push(rel);
                    }
                }
                n += 1;
            }
            if let Some(oid) = org_id {
                if !grouped.is_empty() {
                    s.mutate_state(cx,|state| {
                        if let Some(map)=state.extensions.item_groups.get_mut(&oid) {
                            for key in grouped { map.remove(key); }
                            if map.is_empty() { state.extensions.item_groups.remove(&oid); }
                        }
                    });
                }
                s.refresh_organizer_items(oid, cx);
            }
            failure.map_or(Ok(n), Err)
        };
        collapse_all_collapsible_organizers(cx: &mut Context<Self>) -> () : |s| {
            let ids: Vec<Uuid> = s.state.organizers.iter()
                .filter(|o| {
                    o.expansion_mode == Em::Collapsible
                        && o.placement_mode != Pm::Station
                        && o.placement_mode != Pm::Dock
                        && s.expanded_organizers.contains(&o.id)
                })
                .map(|o| o.id).collect();
            if !ids.is_empty() {
                for id in ids { s.expanded_organizers.remove(&id); s.route_exp(id, false, cx); }
                cx.notify();
            }
        };
        commit_organizer_transition_settled(id: Uuid, epoch: u64) -> () : |s| {
            if epoch != 0 && s.is_stale_transition_epoch(id, epoch) { return; }
            let expanded = s.rt.active_transition_plans.get(&id).filter(|ps| epoch == 0 || ps.epoch == epoch)
                .map_or_else(|| s.is_organizer_expanded(id), |ps| ps.target_expanded);
            s.route(Req::CommitOrganizerRestingBounds { id, epoch, expanded });
        };
        emit_organizer_transition_committed(id: Uuid, epoch: u64, expanded: bool, cx: &mut Context<Self>) -> () : |s| {
            if epoch != 0 && s.is_stale_transition_epoch(id, epoch) { return; }
            s.rt.active_transition_plans.remove(&id); s.rt.active_transition_epochs.remove(&id);
            cx.emit(Ev::OrganizerTransitionCommitted { id, epoch, expanded }); cx.notify();
        };
        emit_organizer_transition_prepared(id: Uuid, epoch: u64, target_expanded: bool, cx: &mut Context<Self>) -> () : |s| {
            if s.is_stale_transition_epoch(id, epoch) { return; }
            s.rt.active_transition_epochs.insert(id, epoch);
            if let Some(ps) = s.rt.active_transition_plans.get_mut(&id) && ps.epoch == epoch {
                (ps.prepared, ps.target_expanded) = (true, target_expanded);
            }
            cx.emit(Ev::OrganizerTransitionPrepared { id, epoch, target_expanded }); cx.notify();
        };
        restore_layout_snapshot(id: Uuid, cx: &mut Context<Self>) -> Res<usize> : |s| {
            let snap = s.snapshot_store.load().snapshots.into_iter().find(|x| x.id == id).ok_or_else(|| "snapshot not found".to_string())?;
            let applied = s.apply_snapshot_inner(&snap, cx);
            s.route(Req::SyncOrganizerWindows); Ok(applied)
        };
        auto_restore_layout_snapshot_for_displays(displays: &[CoreDisplayInfo], cx: &mut Context<Self>) -> Option<usize> : |s| {
            if !s.state.global_settings.auto_apply_topology_snapshots { return None; }
            let snap = s.snapshot_store.find_auto_snapshot(displays)?;
            let applied = s.apply_snapshot_inner(&snap, cx);
            tracing::info!(snapshot = %snap.name, topology = %snap.topology_summary, applied, "auto-restored snapshot");
            Some(applied)
        };
        auto_save_topology_snapshot(displays: &[CoreDisplayInfo], cx: &mut Context<Self>) -> () : |s| {
            if !s.state.global_settings.auto_apply_topology_snapshots
                || displays.is_empty()
                || s.state.organizers.is_empty()
                || s.is_state_write_protected()
            {
                return;
            }
            let (_, summary) = LayoutSnapshotMath::build_topology_fingerprint(displays);
            if let Err(err) = s.snapshot_store.save_snapshot(&summary, true, displays, &s.state.organizers) {
                tracing::warn!(error = %err, "auto-save topology snapshot failed");
            } else {
                cx.notify();
            }
        };
        sync_desktop_updates_if_enabled(cx: &mut Context<Self>) -> () : |s| {
            if !s.state.global_settings.auto_sync_desktop_updates_enabled {
                return;
            }
            let rep = s.sync_desktop_updates(cx);
            if rep.synced > 0 {
                let msg = s.i18n.format(
                    "DesktopUpdateSyncResultFormat",
                    &[
                        &rep.synced.to_string(),
                        &rep.deduplicated.to_string(),
                        &rep.mismatched.to_string(),
                    ],
                );
                s.set_toast(msg, cx);
            }
        };
        save_layout_snapshot(name: &str, is_auto: bool, cx: &mut Context<Self>) -> Res<LayoutSnapshot> : |s| {
            let snap = err_str(s.snapshot_store.save_snapshot(name, is_auto, &collect_core_displays(), &s.state.organizers))?;
            cx.emit(Ev::StateChanged); cx.notify(); Ok(snap)
        };
        compact_grid_gaps(id: Uuid, cx: &mut Context<Self>) -> () : |s| {
            let ordered = s.rt.folder_cache.get(&id).map(|snap| {
                let names: Vec<String> = snap.items.iter().map(|i| i.relative_name.clone()).collect();
                let slots = FreeGridSlotMap::resolve_slots(&names, s.organizer(id).map(|o| &o.item_slots));
                FreeGridSlotMap::build_reading_order(&names, &slots)
            });
            if let Some(ordered)=ordered {
                s.apply_free_grid_slots(id, FreeGridSlotMap::compact_to_dense(&ordered), ordered, cx);
            }
        };
        set_container_organizer(child_id: Uuid, parent_id: Option<Uuid>, cx: &mut Context<Self>) -> Res<()> : |s| {
            let mut cloned = s.state.organizers.clone();
            if let Some(pid) = parent_id {
                let res = OrganizerContainment::try_move(&mut cloned, child_id, pid, usize::MAX);
                if !res.succeeded { return Err(format!("{:?}", res.failure)); }
            } else { OrganizerContainment::detach(&mut cloned, child_id); }
            s.mutate_state(cx, |st| st.organizers = cloned);
            s.refresh_all_organizers(cx); s.route(Req::SyncOrganizerWindows); Ok(())
        };
        undo_auto_organize(cx: &mut Context<Self>) -> Res<usize> : |s| {
            s.undo_auto_organize_detailed(cx).map(|r| r.restored)
        };
        undo_auto_organize_detailed(cx: &mut Context<Self>) -> Res<AutoOrganizeUndoReport> : |s| {
            s.ensure_writable()?;
            let batch = std::mem::take(&mut s.rt.last_auto_organize_undo);
            let mut rep = AutoOrganizeUndoReport::default();
            for change in batch {
                match change.undo() {
                    Ok(true) => {
                        if let Some((dst, orig)) = change.moved_pair() {
                            notify_shell_moved(dst, orig);
                            let _ = repair_moved_shortcut_if_needed(Some(dst), orig);
                            s.file_moved(dst, orig, cx);
                        }
                        s.rt.schedule.ignore(change.original_path());
                        rep.restored += 1;
                    }
                    Ok(false) => rep.skipped += 1,
                    Err(_) => { rep.failed += 1; s.rt.last_auto_organize_undo.push(change); }
                }
            }
            s.refresh_all_organizers(cx); s.route(Req::RefreshTray); cx.notify(); Ok(rep)
        };
        sync_context_menu(scope: ContextMenuScope, enable: bool, repair_only: bool, cx: &mut Context<Self>) -> Res<ContextMenuState> : |s| {
            if s.paths.is_test_mode { return Ok(s.context_menu_state(scope)); }
            let exe = err_str(std::env::current_exe())?;
            let mut svc = ContextMenuService::live(exe, scope);
            let result = if !(repair_only || enable) {
                svc.disable()
            } else if scope == ContextMenuScope::DesktopBackground {
                let organize = crate::console::tr(s.language(), "整理桌面", "Organize desktop", "デスクトップを整理");
                let labels = [s.i18n.get("DesktopMenuCommand"), s.i18n.get("ContextNewNote"),
                              s.i18n.get("ContextNewTodo"), organize];
                if repair_only { svc.repair_desktop(labels) } else { svc.enable_desktop(labels) }
            } else {
                let label = if scope == ContextMenuScope::File { "FileMenuCommand" } else { "FolderMenuCommand" };
                svc.enable(s.i18n.get(label))
            };
            result.map_err(|e| match e {
                tuckpane_win32::Win32Error::ContextMenuOwnership => s.i18n.get("ContextMenuUnverified").to_string(),
                _ => e.to_string(),
            })?;
            let next = err_str(svc.read_state())?; cx.notify(); Ok(next)
        };
        tidy_edge_stack(edge: Option<Edge>, cx: &mut Context<Self>) -> usize : |s| {
            let Some((p, sc, rects)) = s.primary_floating_rects() else { return 0; };
            let cands: Vec<_> = rects.into_iter().map(|(organizer_id, window_bounds)| EdgeStackCandidate {
                organizer_id, window_bounds, insets: Default::default() }).collect();
            let moves: Vec<_> = EdgeStackAlignMath::compute_tidy_stack(&cands, edge.unwrap_or(Edge::Right),
                p.work, sc, None).into_iter().map(|x| (x.organizer_id, x.new_window_bounds)).collect();
            s.apply_repositioned(&p, sc, &moves, cx); moves.len()
        };
        align_to_desktop_grid(cx: &mut Context<Self>) -> usize : |s| {
            let Some((p, sc, rects)) = s.primary_floating_rects() else { return 0; };
            if rects.is_empty() { return 0; }
            let targets: Vec<_> = rects.into_iter().map(|(organizer_id, current_bounds)| DesktopGridSnapTarget {
                organizer_id, current_bounds, insets: Default::default() }).collect();
            let (cw, ch) = (((76.0 * sc).round() as i32).max(48), ((96.0 * sc).round() as i32).max(48));
            let icons: Vec<PointPx> = if s.paths.is_test_mode {
                Vec::new()
            } else {
                read_desktop_icon_layout()
                    .into_iter()
                    .map(|(x, y)| PointPx::new(x, y))
                    .collect()
            };
            let icons_opt = (!icons.is_empty()).then_some(icons.as_slice());
            let moves: Vec<_> = DesktopGridSnapMath::snap_group_to_grid(&targets, p.work,
                cw, ch, icons_opt, None).into_iter().map(|n| (n.organizer_id, n.snapped_bounds)).collect();
            s.apply_repositioned(&p, sc, &moves, cx);
            s.set_toast(s.i18n.format("DesktopGridAlignDoneFormat", &[&moves.len().to_string()]), cx);
            moves.len()
        };
        sort_organizer(id: Uuid, criterion: OrganizerSortCriterion, cx: &mut Context<Self>) -> () : |s| {
            let Some(snap) = s.rt.folder_cache.get(&id).cloned() else { return; };
            let meta: Vec<_> = snap.items.iter().map(|item| {
                let path = Path::new(&item.full_path);
                let meta=s.rt.entry_meta_cache.get(&item.full_path.to_ascii_lowercase()).and_then(|m|m.0);
                let (size,modified,_)=meta.unwrap_or((0,0,item.kind));
                let size=size.min(i64::MAX as u64) as i64;
                let modified=utc_from_nanos(modified).unwrap_or_else(Utc::now);
                SortableItemMetadata::new(item.relative_name.clone(), item.name.clone(), item.kind, path_ext(path), modified, size)
            }).collect();
            let sorted = OrganizerSortOrder::sort_with_comparator(&meta, criterion, compare_logical);
            s.apply_free_grid_slots(id, FreeGridSlotMap::compact_to_dense(&sorted), sorted, cx);
        };
        reload_state_and_unlock(cx: &mut Context<Self>) -> Res<()> : |s| {
            s.ensure_creation_idle()?;
            let r = err_str(s.state_store.reload_and_unlock())?;
            s.state_write_protected = r.write_protected;
            s.state_write_protection_reason = r.write_protection_reason().map(str::to_string);
            s.state_load_status = r.status;
            if r.write_protected {
                cx.notify();
                return Err(s.state_write_protection_reason.clone().unwrap_or_else(|| "state.json unreadable".into()));
            }
            s.state = r.state; s.i18n.set_language(s.state.global_settings.language);
            let _ = sync_gpui_theme(s.rt.appearance, s.language(), None, cx);
            s.expanded_organizers = always_expanded_ids(&s.state.organizers);
            s.rt.folder_cache.clear(); s.rt.entry_meta_cache.clear(); s.refresh_all_organizers(cx); s.last_error = None; s.sync_windows_and_watchers();
            cx.emit(Ev::LanguageChanged(s.language())); cx.emit(Ev::StateChanged); cx.notify(); Ok(())
        };
        set_toast(msg: impl Into<String>, cx: &mut Context<Self>) -> () : |_s| { cx.emit(Ev::StatusMessage(msg.into())); cx.notify(); };
        mutate_state(cx: &mut Context<Self>, f: impl FnOnce(&mut AppStateV2)) -> () : |s| {
            if s.is_state_write_protected() { s.set_toast(s.state_write_protection_reason().unwrap_or("Read only").to_string(),cx); return; }
            f(&mut s.state);
            s.i18n.set_language(s.state.global_settings.language);
            s.enqueue_state();
            cx.emit(Ev::StateChanged); cx.notify();
        };
        update_organizer(id: Uuid, f: impl FnOnce(&mut OrgDef), cx: &mut Context<Self>) -> Res<()> : |s| {
            s.ensure_writable()?;
            if s.organizer(id).is_none() { return Err("organizer not found".into()); }
            s.mutate_state(cx, |st| tabs::edit_member(st, id, |org| {
                f(org); tuckpane_core::engine::normalize_expansion_mode(org);
            }));
            if s.organizer(id).is_some_and(|o| o.expansion_mode == Em::AlwaysExpanded) {
                s.prefetch_organizer_icons(id, false, cx);
            }
            s.route(Req::SyncOrganizerWindows); Ok(())
        };
        duplicate_organizer(id: Uuid, cx: &mut Context<Self>) -> Res<Uuid> : |s| {
            let o = s.organizer(id).cloned().ok_or_else(|| "organizer not found".to_string())?;
            s.create_organizer(CreateOrganizerSpec {
                name: format!("{} (2)", o.name), placement_mode: o.placement_mode, expansion_mode: o.expansion_mode,
                expanded_content_mode: o.expanded_content_mode, dock_edge: o.dock_edge,
                rows: o.layout.rows, columns: o.layout.columns, compact_scale: o.compact_scale,
                canvas_scale: o.canvas_scale, item_scale: o.item_scale, custom_directory: None,
            }, cx)
        };
    }

    pub_routes! {
        open_console() => Req::OpenConsole;
        begin_file_drag(id: Uuid, paths: Vec<PathBuf>) => Req::BeginFileDrag{id,paths};
        open_drawer_appearance(id: Uuid) => Req::OpenDrawerAppearance(id);
        close_drawer_appearance(generation: u64) => Req::CloseDrawerAppearance(generation);


        open_note(path: PathBuf) => Req::OpenNote(path);
        open_todo(path: PathBuf) => Req::OpenTodo(path);
        focus_and_expand_organizer(id: Uuid) => Req::FocusAndExpandOrganizer(id);

    }

    pub fn set_organizer_expanded(&mut self, id: Uuid, expanded: bool, cx: &mut Context<Self>) {
        let Some(org) = self.organizer(id).cloned() else {
            return;
        };
        if org.placement_mode == Pm::Dock || (org.expansion_mode == Em::AlwaysExpanded && !expanded)
        {
            return;
        }
        if expanded {
            self.prefetch_organizer_icons(id, true, cx);
        }
        let mut collapsed = Vec::new();
        if expanded && self.state.global_settings.exclusive_expansion {
            for o in &self.state.organizers {
                let elig = o.id != id
                    && o.container_organizer_id.is_none()
                    && o.placement_mode != Pm::Dock
                    && o.expansion_mode == Em::Collapsible;
                if elig && self.expanded_organizers.remove(&o.id) {
                    collapsed.push(o.id);
                }
            }
        }
        let ch = if expanded {
            self.expanded_organizers.insert(id)
        } else {
            self.expanded_organizers.remove(&id)
        };
        for sid in collapsed {
            self.route_exp(sid, false, cx);
        }
        if ch {
            self.route_exp(id, expanded, cx);
            cx.notify();
        }
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.rt.update_state.checking
            || self.rt.update_state.downloading
            || self.rt.update_state.prepared.is_some()
        {
            return;
        }
        self.rt.update_op_seq = self.rt.update_op_seq.wrapping_add(1).max(1);
        let seq = self.rt.update_op_seq;
        let current_version = self.rt.update_state.current_version.clone();
        self.rt.update_state.checking = true;
        self.rt.update_state.status = self.i18n.get("UpdateChecking").to_string();
        cx.emit(Ev::UpdateStateChanged);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    check_latest_github_release(&current_version, DEFAULT_RELEASE_REPO)
                })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.rt.update_op_seq != seq {
                    return;
                }
                let checked_at = Local::now().format("%Y-%m-%d %H:%M").to_string();
                let u = &mut ctrl.rt.update_state;
                u.checking = false;
                u.last_checked = Some(checked_at);
                match res {
                    Ok(info) => {
                        u.release_notes = info.release_notes;
                        u.html_url = Some(info.html_url);
                        if info.has_update {
                            u.available_version = Some(info.latest_version);
                            u.asset_name = info.asset_name;
                            u.download_url = info.download_url;
                            u.sha256_url = info.sha256_url;
                            u.status = ctrl.i18n.get("UpdateAvailable").to_string();
                        } else {
                            u.available_version = None;
                            u.asset_name = None;
                            u.download_url = None;
                            u.sha256_url = None;
                            u.status = ctrl.i18n.get("UpdateLatest").to_string();
                        }
                    }
                    Err(err) => {
                        let lower = err.to_ascii_lowercase();
                        u.status = if lower.contains("timeout")
                            || lower.contains("12002")
                            || lower.contains("cancelled")
                        {
                            ctrl.i18n.get("UpdateTimeout").to_string()
                        } else {
                            format!(
                                "{} ({})",
                                ctrl.i18n.get("UpdateCheckFailed"),
                                summarize_update_err(&err)
                            )
                        };
                    }
                }
                cx.emit(Ev::UpdateStateChanged);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn finish_pending_update(&mut self, cx: &mut Context<Self>) -> Res<()> {
        let Some(package) = self.rt.update_state.prepared.take() else {
            return Ok(());
        };
        if self.rt.backup_busy || self.is_interaction_busy() {
            self.rt.update_state.prepared = Some(package);
            return Err(self.i18n.get("UpdateFailed").to_string());
        }
        self.rt.update_state.progress = None;
        self.rt.update_state.status = self.i18n.get("UpdateFailed").to_string();
        cx.emit(Ev::UpdateStateChanged);
        package.recheck()?;
        let point = self.recovery_point(tuckpane_core::models::backup::Kind::BeforeUpdate)?;
        self.rt.update_state.backup_path = Some(point);
        launch_downloaded_update(package.path())
    }

    pub fn start_download_and_install_update(&mut self, on_exit: bool, cx: &mut Context<Self>) {
        if self.rt.update_state.checking
            || self.rt.update_state.downloading
            || self.rt.update_state.prepared.is_some()
        {
            return;
        }
        let u = &self.rt.update_state;
        let (Some(download_url), Some(sha256_url), Some(asset_name)) = (
            u.download_url.clone(),
            u.sha256_url.clone(),
            u.asset_name.clone(),
        ) else {
            self.set_toast(self.i18n.get("UpdateFailed").to_string(), cx);
            return;
        };
        if self.paths.is_test_mode || self.is_interaction_busy() || self.rt.backup_busy {
            self.set_toast(self.i18n.get("UpdateFailed").to_string(), cx);
            return;
        }
        let point = self.recovery_point(tuckpane_core::models::backup::Kind::BeforeUpdate);
        let bp = match point {
            Ok(bp) => bp,
            Err(e) => {
                self.record_err(&e, cx);
                self.set_toast(e, cx);
                return;
            }
        };
        self.rt.update_state.backup_path = Some(bp);
        let dest_path = self
            .paths
            .local_root
            .join("updates")
            .join("downloads")
            .join(&asset_name);
        let cancel = Arc::new(AtomicBool::new(false));
        let progress_milli = Arc::new(AtomicU32::new(0));
        let done_flag = Arc::new(AtomicBool::new(false));
        self.rt.update_cancel_token = Some(Arc::clone(&cancel));
        self.rt.update_op_seq = self.rt.update_op_seq.wrapping_add(1).max(1);
        let seq = self.rt.update_op_seq;
        {
            let u = &mut self.rt.update_state;
            u.downloading = true;
            u.progress = Some(0.0);
            u.status = self.i18n.get("UpdateDownloading").to_string();
        }
        cx.emit(Ev::UpdateStateChanged);
        cx.notify();

        let (c_bg, p_bg, d_bg) = (
            Arc::clone(&cancel),
            Arc::clone(&progress_milli),
            Arc::clone(&done_flag),
        );
        cx.spawn(async move |this, cx| {
            let dl_task = cx.background_executor().spawn(async move {
                let res = download_and_verify_release(
                    &download_url,
                    Some(&sha256_url),
                    &dest_path,
                    &c_bg,
                    |ratio| {
                        let v = (ratio.clamp(0.0, 1.0) * 1000.0).round() as u32;
                        p_bg.store(v, Ordering::Relaxed);
                    },
                );
                d_bg.store(true, Ordering::Release);
                res
            });
            let mut last_pct = 0u32;
            while !done_flag.load(Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let cur = progress_milli.load(Ordering::Relaxed);
                if cur != last_pct {
                    last_pct = cur;
                    let pct = (cur as f32 / 10.0).clamp(0.0, 100.0);
                    let ok = this
                        .update(cx, |ctrl, cx| {
                            if ctrl.rt.update_op_seq == seq && ctrl.rt.update_state.downloading {
                                ctrl.rt.update_state.progress = Some(pct);
                                cx.emit(Ev::UpdateStateChanged);
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !ok {
                        cancel.store(true, Ordering::Relaxed);
                        return;
                    }
                }
            }
            let res = dl_task.await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.rt.update_op_seq != seq {
                    return;
                }
                ctrl.rt.update_state.downloading = false;
                ctrl.rt.update_cancel_token = None;
                match res {
                    Ok(package) => {
                        ctrl.rt.update_state.progress = Some(100.0);
                        if package
                            .path()
                            .extension()
                            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
                        {
                            match launch_downloaded_update(package.path()) {
                                Ok(()) => {
                                    ctrl.rt.update_state.status =
                                        ctrl.i18n.get("UpdatePortableEdition").to_string()
                                }
                                Err(e) => ctrl.rt.update_state.status = ctrl.record_err(e, cx),
                            }
                        } else {
                            ctrl.rt.update_state.prepared = Some(package);
                            let message = match ctrl.language() {
                                AppLanguage::ChineseSimplified => "安装包已校验，退出时安装",
                                AppLanguage::English => "Verified. Install on exit",
                                AppLanguage::Japanese => "検証済み。終了時にインストールします",
                            };
                            ctrl.rt.update_state.status = message.into();
                            if !on_exit {
                                ctrl.route(Req::QuitApp);
                            }
                        }
                    }
                    Err(err) if err == "cancelled" => {
                        ctrl.rt.update_state.progress = None;
                        let msg = ctrl.i18n.get("UpdateCancelled").to_string();
                        ctrl.rt.update_state.status = msg.clone();
                        ctrl.set_toast(msg, cx);
                    }
                    Err(err) => {
                        ctrl.rt.update_state.progress = None;
                        let msg = format!(
                            "{} ({})",
                            ctrl.i18n.get("UpdateFailed"),
                            summarize_update_err(&err)
                        );
                        ctrl.rt.update_state.status = msg.clone();
                        ctrl.set_toast(msg, cx);
                    }
                }
                cx.emit(Ev::UpdateStateChanged);
                cx.notify();
            });
        })
        .detach();
    }

    /// Legacy external locations may predate the ownership flag. Only move
    /// dedicated storage below the app's own Windows or Items directory.
    pub(crate) fn owns_removable_folder(def: &OrgDef) -> bool {
        if !def.storage_owned_by_app
            || def
                .storage_absolute_path
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
        {
            return false;
        }
        let mut parts = Path::new(def.storage_relative_path.trim()).components();
        matches!(
            (parts.next(), parts.next(), parts.next()),
            (Some(std::path::Component::Normal(root)), Some(std::path::Component::Normal(_)), None)
                if root.eq_ignore_ascii_case("Windows") || root.eq_ignore_ascii_case("Items")
        )
    }

    fn removal_folder(&self, id: Uuid, move_folder: bool) -> Res<Option<PathBuf>> {
        self.ensure_writable()?;
        let def = self
            .organizer(id)
            .ok_or_else(|| "organizer not found".to_string())?;
        if !move_folder {
            return Ok(None);
        }
        let protected = || {
            crate::console::tr(
                self.language(),
                "请仅解除关联，原文件夹和文件将保留在原处。",
                "Unlink this folder to keep it and its files in place.",
                "関連付けだけを解除してください。フォルダーとファイルは元の場所に残ります。",
            )
            .to_string()
        };
        if !Self::owns_removable_folder(def) {
            return Err(protected());
        }
        let path = err_str(self.paths.resolve_organizer_storage_path(def))?;
        if !err_str(path.try_exists())? {
            return Ok(None);
        }
        if !path.is_dir()
            || path
                .ancestors()
                .take(2)
                .any(|p| !inspect_reparse_point(p).is_ok_and(|info| !info.is_reparse_point))
        {
            return Err(protected());
        }
        Ok(Some(path))
    }

    pub fn delete_organizer(
        &mut self,
        id: Uuid,
        disposition: DelDisp,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        if let Some(dir) = self.removal_folder(id, disposition == DelDisp::MoveFolderToDesktop)? {
            let def = self
                .organizer(id)
                .ok_or_else(|| "organizer not found".to_string())?;
            let desktop = &self.paths.desktop_root;
            err_str(fs::create_dir_all(desktop))?;
            let exp = unique_export_folder_name(desktop, &def.name);
            move_or_shell(
                &dir,
                desktop,
                &desktop.join(&exp),
                Some(&exp),
                shell_opts(false),
            )?;
        }
        self.remove_organizer_record(id, cx);
        Ok(())
    }

    pub fn delete_organizer_to_recycle_bin(&mut self, id: Uuid, cx: &mut Context<Self>) -> Res<()> {
        if let Some(dir) = self.removal_folder(id, true)?
            && err_str(send_to_recycle_bin(&dir))? == RecycleOutcome::CancelledByUser
        {
            return Err(self.i18n.get("Cancel").to_string());
        }
        self.remove_organizer_record(id, cx);
        Ok(())
    }

    fn remove_organizer_record(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.mutate_state(cx, |s| {
            s.remove_staged(id, None);
            OrganizerContainment::release_direct_children(&mut s.organizers, id);
            OrganizerContainment::detach(&mut s.organizers, id);
            s.organizers.retain(|o| o.id != id);
            tabs::detach(s, id);
            s.extensions.item_groups.remove(&id);
            s.extensions.appearance_overrides.remove(&id);
            s.extensions.restored_dock_ids.remove(&id);
        });
        self.forget_directory(id);
        self.rt.drop_hovered_organizers.remove(&id);
        self.rt.active_transition_plans.remove(&id);
        self.rt.active_transition_epochs.remove(&id);
        self.remove_organizer_window_rect(id);
        self.sync_windows_and_watchers();
    }

    /// Use the same order for a live drag commit and a fresh directory scan.
    fn apply_item_order(items: &mut [WidgetItem], order: &[String]) {
        let rank: HashMap<String, usize> = order
            .iter()
            .enumerate()
            .map(|(i, k)| (k.to_ascii_lowercase(), i))
            .collect();
        let rk = |k: &str| {
            rank.get(&k.to_ascii_lowercase())
                .copied()
                .unwrap_or(usize::MAX)
        };
        items.sort_by(|a, b| {
            rk(&a.relative_name)
                .cmp(&rk(&b.relative_name))
                .then_with(|| compare_logical(&a.name, &b.name))
        });
    }

    fn parse_doc_preview(&mut self, path: &Path, kind: Kind) -> Option<DocPreviewMeta> {
        if !matches!(kind, Kind::PortableNote | Kind::Note | Kind::PortableTodo) {
            return None;
        }
        #[cfg(test)]
        {
            self.rt.doc_parse_count += 1;
        }
        load_doc_preview_meta(path, kind)
    }

    pub fn rename_item(
        &mut self,
        path: &Path,
        new_name: &str,
        org_id: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> Res<PathBuf> {
        let valid =
            validate_single_segment_filename(new_name).map_err(|k| self.i18n.get(k).to_string())?;
        let target = path
            .parent()
            .ok_or_else(|| "cannot resolve parent directory".to_string())?
            .join(valid);
        if target == path {
            return Ok(target);
        }
        let same_ci = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|o| o.eq_ignore_ascii_case(valid));
        if !same_ci && target.exists() {
            return Err(self.i18n.get("ItemNameDuplicate").to_string());
        }
        err_str(fs::rename(path, &target))?;
        notify_shell_moved(path, &target);
        self.file_moved(path, &target, cx);
        if let Some(oid) = org_id {
            let (old_rel, new_rel) = (fname(path), valid.to_string());
            self.mutate_state(cx, |s| {
                if let Some(groups) = s.extensions.item_groups.get_mut(&oid)
                    && let Some(group) = groups.remove(&old_rel)
                {
                    groups.insert(new_rel.clone(), group);
                }
                if let Some(org) = s.organizers.iter_mut().find(|o| o.id == oid) {
                    for e in &mut org.item_order {
                        if e.eq_ignore_ascii_case(&old_rel) {
                            *e = new_rel.clone();
                        }
                    }
                    if let Some(slot) = org.item_slots.remove(&old_rel) {
                        org.item_slots.insert(new_rel.clone(), slot);
                    }
                }
            });
            self.refresh_organizer_items(oid, cx);
        }
        Ok(target)
    }

    fn create_doc_in_organizer(
        &mut self,
        id: Uuid,
        name: &str,
        is_todo: bool,
        cx: &mut Context<Self>,
    ) -> Res<PathBuf> {
        let dir = self.require_dir(id)?;
        let path = self.create_doc_in_dir_inner(&dir, name, is_todo)?;
        self.refresh_organizer_items(id, cx);
        Ok(path)
    }

    fn create_doc_in_dir_inner(&mut self, dir: &Path, name: &str, is_todo: bool) -> Res<PathBuf> {
        err_str(fs::create_dir_all(dir))?;
        let theme = self.state.global_settings.note_theme;
        let path = err_str(if is_todo {
            DocumentStore::create_todo(
                dir,
                name,
                &PortableTodoDocument {
                    theme,
                    ..Default::default()
                },
            )
        } else {
            DocumentStore::create_note(
                dir,
                name,
                &PortableNoteDocument {
                    theme,
                    ..Default::default()
                },
            )
        })?;
        let (fm, rel) = (fs::metadata(&path).ok(), fname(&path));
        if let Some(kind) =
            classify_entry_kind(&rel, fm.as_ref()).or_else(|| DropValidator::try_get_kind(&path))
        {
            let (key, now_local) = (path_str(&path).to_ascii_lowercase(), Local::now());
            let (fp, quick) = (
                meta_fingerprint(fm.as_ref(), kind),
                build_file_quick_meta(&path, kind, fm.as_ref(), now_local),
            );
            let doc = self.parse_doc_preview(&path, kind);
            self.rt
                .entry_meta_cache
                .insert(key, (fp, now_local.year(), quick, doc));
        }
        notify_shell_created(&path);
        if is_todo {
            self.open_todo(path.clone())
        } else {
            self.open_note(path.clone())
        }
        Ok(path)
    }

    fn primary_floating_rects(&self) -> Option<FloatingRects> {
        let displays = collect_core_displays();
        let p = displays
            .iter()
            .find(|d| d.is_primary)
            .or(displays.first())?
            .clone();
        let s = p.scale.max(1.0);
        let gs = &self.state.global_settings;
        let rects = self
            .visible_roots()
            .into_iter()
            .filter(|o| o.placement_mode == Pm::Floating)
            .filter_map(|o| self.organizer_for_window(o.id))
            .map(|o| {
                let expanded = self.is_organizer_expanded(o.id);
                let live = self.organizer_window_rect(o.id).filter(|r| !r.is_empty());
                let (w, h) = if expanded {
                    if let Some(r) = live {
                        (r.width().max(48), r.height().max(48))
                    } else {
                        let (wd, hd) = crate::organizer::expanded_window_size_dip(&o);
                        (
                            ((wd * s).round() as i32).max(48),
                            ((hd * s).round() as i32).max(48),
                        )
                    }
                } else {
                    let side = (68.0 * gs.resolve_compact_scale(o.placement_mode, o.compact_scale))
                        .clamp(64.0, 210.0);
                    (
                        (((side + 16.0) * s).ceil() as i32).max(48),
                        (((side + 26.0) * s).ceil() as i32).max(48),
                    )
                };
                let (x, y) = if let Some(r) = live {
                    (r.left, r.top)
                } else {
                    let pos = if expanded && gs.remember_expanded_organizer_position {
                        o.expanded_position.as_ref().or(o.position.as_ref())
                    } else {
                        o.position.as_ref()
                    }
                    .cloned()
                    .unwrap_or_default();
                    (
                        p.work.left + (pos.x_dip * s).round() as i32,
                        p.work.top + (pos.y_dip * s).round() as i32,
                    )
                };
                (o.id, RectPx::from_xywh(x, y, w, h))
            })
            .collect();
        Some((p, s, rects))
    }

    fn apply_repositioned(
        &mut self,
        p: &CoreDisplayInfo,
        s: f64,
        moves: &[(Uuid, RectPx)],
        cx: &mut Context<Self>,
    ) {
        if moves.is_empty() {
            return;
        }
        let expanded_ids: HashSet<Uuid> = moves
            .iter()
            .filter_map(|&(id, _)| self.is_organizer_expanded(id).then_some(id))
            .collect();
        let (ww, wh, dev) = (
            p.work.width() as f64 / s,
            p.work.height() as f64 / s,
            p.device.clone(),
        );
        self.mutate_state(cx, |st| {
            let remember_exp = st.global_settings.remember_expanded_organizer_position;
            for &(id, b) in moves {
                tabs::edit_member(st, id, |org| {
                    let wp = WidgetPosition {
                        monitor_device: dev.clone(),
                        x_dip: (b.left - p.work.left) as f64 / s,
                        y_dip: (b.top - p.work.top) as f64 / s,
                        saved_work_area_width_dip: ww,
                        saved_work_area_height_dip: wh,
                    };
                    if remember_exp && expanded_ids.contains(&id) {
                        org.expanded_position = Some(wp.clone());
                    }
                    org.position = Some(wp);
                });
            }
        });
        for &(id, b) in moves {
            let rect = PhysicalRect::from_ltrb(b.left, b.top, b.right, b.bottom);
            self.set_organizer_window_rect(id, rect);
            self.route(Req::RepositionOrganizer { id, rect });
        }
    }

    fn apply_snapshot_inner(&mut self, snap: &LayoutSnapshot, cx: &mut Context<Self>) -> usize {
        let mut applied = 0usize;
        self.mutate_state(cx, |s| {
            applied = LayoutSnapshotMath::apply_snapshot(snap, &mut s.organizers)
        });
        applied
    }

    pub fn scan_desktop_updates(&mut self, cx: &mut Context<Self>) -> usize {
        self.sync_desktop_updates(cx).synced
    }

    pub fn sync_desktop_updates(&mut self, cx: &mut Context<Self>) -> DesktopUpdateSyncReport {
        let desk = self.collect_desktop_update_snapshots();
        let orgs = self.collect_organizer_update_snapshots();
        let origins = self.ledger.snapshot();

        let mut rep = DesktopUpdateSyncReport::default();
        let mut locked_paths = Vec::new();
        let mut cleanup_count = 0usize;
        let mut touched = HashSet::new();

        for d in &desk {
            let Some(m) = DesktopUpdateMatchRules::find_best_match(d, &orgs, &origins) else {
                continue;
            };
            let src = PathBuf::from(&m.desktop_item.full_path);
            let dst = PathBuf::from(&m.target_full_path);
            if !src.exists() {
                continue;
            }
            if m.desktop_item.is_directory {
                match merge_dir_overwrite(&src, &dst) {
                    Ok(()) => {
                        if fs::remove_dir_all(&src).is_ok() {
                            rep.deduplicated += 1;
                        } else if m.desktop_item.is_public_desktop {
                            cleanup_count += 1;
                        }
                        rep.synced += 1;
                        touched.insert(m.target_organizer_id);
                    }
                    Err(e) if is_lock_io_error(&e) => {
                        rep.locked += 1;
                        rep.locked_names.push(m.desktop_item.name.clone());
                        locked_paths.push((src, dst, m.target_organizer_id));
                    }
                    Err(e) => {
                        tracing::warn!(src = %src.display(), dst = %dst.display(), error = %e, "directory update merge failed");
                    }
                }
            } else {
                match overwrite_file_safely(&src, &dst) {
                    Ok(()) => {
                        let _ = repair_moved_shortcut_if_needed(Some(&src), &dst);
                        if fs::remove_file(&src).is_ok() {
                            rep.deduplicated += 1;
                        } else if m.desktop_item.is_public_desktop {
                            cleanup_count += 1;
                        }
                        rep.synced += 1;
                        touched.insert(m.target_organizer_id);
                    }
                    Err(e) if is_lock_io_error(&e) => {
                        rep.locked += 1;
                        rep.locked_names.push(m.desktop_item.name.clone());
                        locked_paths.push((src, dst, m.target_organizer_id));
                    }
                    Err(e) => {
                        tracing::warn!(src = %src.display(), dst = %dst.display(), error = %e, "file update overwrite failed");
                    }
                }
            }
        }

        for id in touched {
            self.refresh_organizer_items(id, cx);
        }

        let mismatched = self.scan_mismatched_app_shortcuts();
        rep.mismatched = mismatched.len();
        rep.mismatched_names = mismatched
            .iter()
            .map(|(_, name, _)| name.clone())
            .take(5)
            .collect();

        let status = if rep.locked > 0 {
            self.i18n.format(
                "DesktopUpdateSyncLockedFormat",
                &[&rep.locked.to_string(), &rep.locked_names.join(", ")],
            )
        } else if rep.mismatched > 0 && rep.synced == 0 {
            self.i18n.format(
                "DesktopUpdateSyncRegistryMismatchFormat",
                &[
                    &rep.mismatched.to_string(),
                    &rep.mismatched_names.join(", "),
                ],
            )
        } else if rep.synced == 0 && rep.deduplicated == 0 {
            self.i18n.get("DesktopUpdateSyncCleanStatus").to_string()
        } else {
            self.i18n.format(
                "DesktopUpdateSyncResultFormat",
                &[
                    &rep.synced.to_string(),
                    &rep.deduplicated.to_string(),
                    &rep.mismatched.to_string(),
                ],
            )
        };

        self.rt.desktop_update_state = DesktopUpdateScanState {
            status,
            matched_count: rep.synced,
            locked_count: rep.locked,
            cleanup_count,
            mismatched_apps: rep.mismatched,
            locked_paths,
        };
        cx.notify();
        rep
    }

    pub fn resolve_locked_desktop_updates(
        &mut self,
        cx: &mut Context<Self>,
    ) -> DesktopUpdateSyncReport {
        let pending = self.rt.desktop_update_state.locked_paths.clone();
        let mut dirs_closed = HashSet::new();
        for (_, dst, _) in &pending {
            let target_dir = if dst.is_dir() {
                dst.clone()
            } else {
                dst.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            if !target_dir.as_os_str().is_empty()
                && dirs_closed.insert(normalize_lookup_key(&target_dir))
            {
                let _ = close_processes_in_dir(&target_dir);
            }
        }
        self.sync_desktop_updates(cx)
    }

    pub fn repair_app_update_paths(&mut self, cx: &mut Context<Self>) -> AppUpdatePathRepairReport {
        let mut rep = AppUpdatePathRepairReport::default();
        let mut touched = HashSet::new();
        let all_lnks: Vec<(Uuid, PathBuf)> = self
            .state
            .organizers
            .iter()
            .filter_map(|o| self.rt.folder_cache.get(&o.id).map(|s| (o.id, s)))
            .flat_map(|(oid, snap)| {
                snap.items
                    .iter()
                    .filter(|i| i.kind == Kind::Shortcut)
                    .map(move |i| (oid, PathBuf::from(&i.full_path)))
            })
            .collect();

        for (oid, lnk_path) in all_lnks {
            let Some((new_exe, ins)) = find_versioned_shortcut_upgrade(&lnk_path) else {
                rep.unchanged += 1;
                continue;
            };
            let wd = if !ins.raw_working_directory.is_empty()
                && Path::new(&ins.raw_working_directory).is_dir()
            {
                Some(PathBuf::from(&ins.raw_working_directory))
            } else {
                new_exe.parent().map(Path::to_path_buf)
            };
            let icon = if ins.icon_path.is_empty()
                || ins
                    .icon_path
                    .eq_ignore_ascii_case(&ins.expanded_target_path)
            {
                Some(new_exe.clone())
            } else {
                Some(PathBuf::from(&ins.icon_path))
            };
            let args = (!ins.arguments.is_empty()).then_some(ins.arguments.as_str());
            if create_shortcut(
                &lnk_path,
                &new_exe,
                args,
                wd.as_deref(),
                icon.as_deref(),
                ins.icon_index,
            )
            .is_ok()
            {
                rep.repaired += 1;
                touched.insert(oid);
            } else {
                rep.failed += 1;
            }
        }

        for id in touched {
            self.refresh_organizer_items(id, cx);
        }
        let remaining = self.scan_mismatched_app_shortcuts();
        self.rt.desktop_update_state.mismatched_apps = remaining.len();
        cx.notify();
        rep
    }

    fn collect_desktop_update_snapshots(&self) -> Vec<DesktopItemSnapshot> {
        let mut roots = vec![(self.paths.desktop_root.clone(), false)];
        if !self.paths.is_test_mode
            && let Some(pub_root) = std::env::var_os("PUBLIC")
        {
            let pub_desk = PathBuf::from(pub_root).join("Desktop");
            if pub_desk.is_dir()
                && normalize_lookup_key(&pub_desk) != normalize_lookup_key(&self.paths.desktop_root)
            {
                roots.push((pub_desk, true));
            }
        }
        let mut out = Vec::new();
        for (root, is_public) in roots {
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                // An entry folder is never a software-update payload, even
                // when an old drawer contains a directory with matching links.
                if (!is_public
                    && name.eq_ignore_ascii_case(AppPaths::DRAWER_FOLDER)
                    && (self.state.extensions.desktop_drawer_folder
                        || self.paths.local_root.join("drawer-picker.json").is_file()))
                    || DesktopUpdateMatchRules::is_ignored_desktop_name(Some(&name))
                {
                    continue;
                }
                let p = e.path();
                let (ext, is_dir, target, args, url_target, children) = inspect_update_meta(&p);
                let contains_app_artifacts = is_dir && dir_has_app_artifacts(&children);
                out.push(DesktopItemSnapshot {
                    full_path: path_str(&p),
                    name,
                    extension: ext,
                    is_directory: is_dir,
                    is_public_desktop: is_public,
                    is_hidden_or_system: false,
                    is_reparse_point: unsafe_reparse(&p),
                    normalized_target_path: target,
                    normalized_arguments: args,
                    url_target,
                    child_entry_names: children,
                    contains_app_artifacts,
                });
            }
        }
        out
    }

    fn collect_organizer_update_snapshots(&self) -> Vec<OrganizerItemSnapshot> {
        self.state
            .organizers
            .iter()
            .filter_map(|o| self.rt.folder_cache.get(&o.id).map(|s| (o, s)))
            .flat_map(|(o, s)| {
                s.items
                    .iter()
                    .filter(|i| i.kind != Kind::Organizer)
                    .map(move |i| {
                        let (ext, is_dir, target, args, url_target, children) =
                            inspect_update_meta(Path::new(&i.full_path));
                        OrganizerItemSnapshot {
                            organizer_id: o.id,
                            organizer_name: o.name.clone(),
                            storage_directory: path_str(&s.directory),
                            relative_name: i.relative_name.clone(),
                            full_path: i.full_path.clone(),
                            extension: ext,
                            is_directory: is_dir,
                            normalized_target_path: target,
                            normalized_arguments: args,
                            url_target,
                            child_entry_names: children,
                        }
                    })
            })
            .collect()
    }

    fn scan_mismatched_app_shortcuts(&self) -> Vec<(Uuid, String, PathBuf)> {
        let mut out = Vec::new();
        for o in &self.state.organizers {
            let Some(snap) = self.rt.folder_cache.get(&o.id) else {
                continue;
            };
            for item in snap.items.iter().filter(|i| i.kind == Kind::Shortcut) {
                let p = PathBuf::from(&item.full_path);
                if find_versioned_shortcut_upgrade(&p).is_some() {
                    out.push((o.id, item.name.clone(), p));
                }
            }
        }
        out
    }

    pub fn export_diagnostics_zip(
        &mut self,
        dest_dir: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Res<PathBuf> {
        let base = dest_dir.map_or_else(|| self.paths.local_root.clone(), Path::to_path_buf);
        err_str(fs::create_dir_all(&base))?;
        let out = base.join(format!(
            "tuckpane-diagnostics-{}.json",
            Utc::now().format("%Y%m%d-%H%M%S")
        ));
        let log = self.paths.log_path();
        let tail = fs::read(&log)
            .ok()
            .map(|b| String::from_utf8_lossy(&b[b.len().saturating_sub(64 * 1024)..]).into_owned());
        let report = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"), "timestampUtc": Utc::now().to_rfc3339(),
            "isTestMode": self.paths.is_test_mode, "organizerCount": self.state.organizers.len(),
            "language": self.language().bcp47_tag(), "displays": collect_core_displays().len(),
            "writeProtected": self.is_state_write_protected(), "writeProtectionReason": self.state_write_protection_reason(),
            "stateLoadStatus": format!("{:?}", self.state_load_status), "lastError": self.last_error,
            "logFile": log.file_name().map(|n| n.to_string_lossy().into_owned()), "logTail": tail,
        });
        err_str(fs::write(
            &out,
            err_str(serde_json::to_vec_pretty(&report))?,
        ))?;
        self.set_toast(path_str(&out), cx);
        Ok(out)
    }

    fn update_backdrops(
        &mut self,
        f: impl FnOnce(&mut HashMap<ThemeTarget, Vec<CachedMonitorBackdrop>>),
    ) {
        let mut prev: Vec<Arc<RenderImage>> = Vec::new();
        for item in self.rt.monitor_backdrops_by_target.values().flatten() {
            if !prev.iter().any(|u| Arc::ptr_eq(u, &item.image)) {
                prev.push(Arc::clone(&item.image));
            }
        }
        f(&mut self.rt.monitor_backdrops_by_target);
        for old in prev {
            let used = self
                .rt
                .monitor_backdrops_by_target
                .values()
                .flatten()
                .any(|i| Arc::ptr_eq(&i.image, &old));
            if !used
                && !self
                    .rt
                    .pending_backdrop_drops
                    .iter()
                    .any(|q| Arc::ptr_eq(q, &old))
            {
                self.rt.pending_backdrop_drops.push(old);
            }
        }
    }
}

helper_fns! {
    fn move_or_shell(src: &Path, dst_dir: &Path, dst: &Path, name: Option<&str>, opts: ShellFileOpOptions) -> Res<()> {
        if fs::rename(src, dst).is_err() { err_str(shell_move_item(src, dst_dir, name, opts))?; }
        notify_shell_moved(src, dst); Ok(())
    }
    pub(crate) fn move_path_cross_volume(src: &Path, dst: &Path) -> Res<()> {
        err_str(tuckpane_win32::organized_file::move_without_replace(src, dst))
    }
    fn is_lock_io_error(err: &std::io::Error) -> bool {
        err.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(err.raw_os_error(), Some(5 | 32 | 33))
    }
    fn overwrite_file_safely(src: &Path, dst: &Path) -> std::io::Result<()> {
        if let Some(par) = dst.parent() {
            fs::create_dir_all(par)?;
        }
        fs::copy(src, dst)?;
        Ok(())
    }
    fn merge_dir_overwrite(src: &Path, dst: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let sp = entry.path();
            if unsafe_reparse(&sp) {
                continue;
            }
            let dp = dst.join(entry.file_name());
            if sp.is_dir() {
                merge_dir_overwrite(&sp, &dp)?;
            } else {
                fs::copy(&sp, &dp)?;
            }
        }
        Ok(())
    }
    fn parse_url_shortcut_target(path: &Path) -> Option<String> {
        if !path_ext(path).eq_ignore_ascii_case("url") {
            return None;
        }
        let text = fs::read_to_string(path).ok()?;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some((key, value)) = trimmed.split_once('=') && key.trim().eq_ignore_ascii_case("url") {
                let val = value.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
        None
    }
    fn dir_has_app_artifacts(children: &[String]) -> bool {
        children.iter().any(|name| {
            let ext = path_ext(Path::new(name));
            ext.eq_ignore_ascii_case("exe")
                || ext.eq_ignore_ascii_case("dll")
                || ext.eq_ignore_ascii_case("msi")
        })
    }
    pub(crate) fn find_newer_versioned_executable(broken_target: &Path) -> Option<PathBuf> {
        if broken_target.exists() {
            return None;
        }
        let target_str = path_str(broken_target);
        let key = DesktopUpdateMatchRules::build_versioned_executable_key(Some(&target_str))?;
        let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
        tail_parts.push(broken_target.file_name()?.to_os_string());
        let mut cur = broken_target.parent()?;
        while let Some(parent) = cur.parent() {
            if parent.is_dir()
                && let Ok(entries) = fs::read_dir(parent)
            {
                let mut candidates: Vec<(String, PathBuf)> = Vec::new();
                for entry in entries.flatten() {
                    let sib = entry.path();
                    if !sib.is_dir() || sib == cur {
                        continue;
                    }
                    let mut cand = sib.clone();
                    for part in tail_parts.iter().rev() {
                        cand.push(part);
                    }
                    if cand.is_file()
                        && DesktopUpdateMatchRules::build_versioned_executable_key(Some(&path_str(
                            &cand,
                        )))
                        .is_some_and(|k| k.eq_ignore_ascii_case(&key))
                    {
                        let seg_name = entry.file_name().to_string_lossy().into_owned();
                        candidates.push((seg_name, cand));
                    }
                }
                if !candidates.is_empty() {
                    candidates.sort_by(|a, b| compare_logical(&a.0, &b.0));
                    return candidates.pop().map(|(_, p)| p);
                }
            }
            tail_parts.push(cur.file_name()?.to_os_string());
            cur = parent;
        }
        None
    }
    fn find_versioned_shortcut_upgrade(lnk_path: &Path) -> Option<(PathBuf, ShortcutInspection)> {
        let ins = inspect_link(lnk_path).ok()?;
        if ins.is_msi_advertised || ins.is_virtual_shell_target || ins.expanded_target_path.is_empty() {
            return None;
        }
        let newer = find_newer_versioned_executable(Path::new(&ins.expanded_target_path))?;
        Some((newer, ins))
    }
    fn summarize_update_err(raw: &str) -> String {
        let trimmed = raw.trim();
        let short: String = trimmed.chars().take(72).collect();
        if trimmed.chars().count() > 72 {
            format!("{short}…")
        } else {
            short
        }
    }
    fn always_expanded_ids(orgs: &[OrgDef]) -> HashSet<Uuid> {
        orgs.iter().filter(|o| o.expansion_mode == Em::AlwaysExpanded).map(|o| o.id).collect()
    }
    fn is_ignored_organizer_entry(rel: &str) -> bool {
        rel.eq_ignore_ascii_case("desktop.ini") || rel.eq_ignore_ascii_case("thumbs.db") || rel.starts_with(".tuckpane-doc-")
    }
    fn inspect_update_meta(path: &Path) -> (String, bool, Option<String>, Option<String>, Option<String>, Vec<String>) {
        let (is_dir, lnk) = (path.is_dir(), inspect_link(path).ok());
        let kids = if is_dir {
            fs::read_dir(path).ok().into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).take(64).collect()
        } else { Vec::new() };
        let ne = |s: &str| (!s.is_empty()).then(|| s.to_string());
        (
            dotted_ext(path),
            is_dir,
            lnk.as_ref().and_then(|i| ne(&i.expanded_target_path)),
            lnk.as_ref().and_then(|i| ne(&i.arguments)),
            parse_url_shortcut_target(path),
            kids,
        )
    }
    pub fn render_image_from_straight_bgra(w: u32, h: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
        let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        (w > 0 && h > 0 && bgra.len() == expected).then(|| image::RgbaImage::from_raw(w,
            h, bgra)).flatten().map(|img| Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
    }
    pub fn render_image_from_straight_rgba(w: u32, h: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
        let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        if w == 0 || h == 0 || rgba.len() != expected { return None; }
        let mut bgra = rgba.to_vec();
        for px in bgra.as_chunks_mut::<4>().0 { px.swap(0, 2); }
        render_image_from_straight_bgra(w, h, bgra)
    }
    pub fn collect_core_displays() -> Vec<CoreDisplayInfo> {
        enumerate_displays().unwrap_or_default().into_iter().map(|d| {
            let (s, mr, wa) = (d.scale_factor(), d.monitor_rect, d.work_area);
            CoreDisplayInfo::new(d.device_name, RectPx::new(mr.left, mr.top, mr.right,
                mr.bottom), RectPx::new(wa.left, wa.top, wa.right, wa.bottom), s, d.is_primary)
        }).collect()
    }

    fn classify_entry_kind(rel: &str, fs_meta: Option<&fs::Metadata>) -> Option<Kind> {
        let meta = fs_meta?;
        if meta.is_dir() { return Some(Kind::Folder); }
        let ext = path_ext(Path::new(rel));
        match () {
            _ if ext.eq_ignore_ascii_case("lnk") => Some(Kind::Shortcut),
            _ if ext.eq_ignore_ascii_case("url") => Some(Kind::InternetShortcut),
            _ if !meta.is_file() => None,
            _ if ext.eq_ignore_ascii_case("tucknote") => Some(Kind::PortableNote),
            _ if ext.eq_ignore_ascii_case("tucktodo") => Some(Kind::PortableTodo),
            _ => Some(Kind::File),
        }
    }
    fn system_time_to_nanos(t: SystemTime) -> i128 {
        match t.duration_since(SystemTime::UNIX_EPOCH) { Ok(d) => d.as_nanos() as i128, Err(e) => -(e.duration().as_nanos() as i128) }
    }
    fn system_time_to_utc(t: SystemTime) -> Option<DateTime<Utc>> {
        utc_from_nanos(system_time_to_nanos(t))
    }
    fn utc_from_nanos(n: i128) -> Option<DateTime<Utc>> {
        DateTime::<Utc>::from_timestamp(i64::try_from(n.div_euclid(1_000_000_000)).ok()?, n.rem_euclid(1_000_000_000) as u32)
    }
    fn meta_fingerprint(fs_meta: Option<&fs::Metadata>, kind: Kind) -> Option<MetaFp> {
        let m = fs_meta?;
        Some((m.len(), system_time_to_nanos(m.modified().ok()?), kind))
    }
    fn display_name_for_item(rel: &str, kind: Kind) -> String {
        if !matches!(kind, Kind::Shortcut | Kind::InternetShortcut | Kind::PortableNote | Kind::PortableTodo) { return rel.to_string(); }
        Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| rel.to_string())
    }
    fn normalize_lookup_key(path: &Path) -> String {
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        path_str(&abs).replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
    }
    fn sanitize_simple_name(raw: &str, fallback: &str) -> String {
        let c: String = raw.trim().chars().map(|ch| if (ch as u32) < 0x20 || "<>:\"/\\|?*".contains(ch) { '_' } else { ch }).collect();
        let t = c.trim_end_matches([' ', '.']);
        if t.is_empty() { fallback.to_string() } else { t.to_string() }
    }
    fn allocate_unique_path(dir: &Path, filename: &str) -> PathBuf {
        let base = dir.join(filename);
        if !base.exists() { return base; }
        let stem = base.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| filename.into());
        let ext = dotted_ext(&base);
        (2..=999).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists())
            .unwrap_or_else(|| dir.join(format!("{stem}-{}{ext}", &Uuid::new_v4().simple().to_string()[..6])))
    }
    fn unique_export_folder_name(desktop: &Path, organizer_name: &str) -> String {
        let base = sanitize_simple_name(organizer_name, "Organizer");
        let first = format!("{base} (exported)");
        if !desktop.join(&first).exists() { return first; }
        (2..=99).map(|n| format!("{base} (exported {n})")).find(|c| !desktop.join(c).exists())
            .unwrap_or_else(|| format!("{base}-{}", &Uuid::new_v4().simple().to_string()[..6]))
    }
    fn load_doc_preview_meta(path: &Path, kind: Kind) -> Option<DocPreviewMeta> {
        match kind {
            Kind::PortableNote | Kind::Note => {
                let d = DocumentStore::load_note(path).ok()?;
                Some(DocPreviewMeta { palette: d.theme, todo_done: 0, todo_total: 0, has_content: !d.html.trim().is_empty() })
            }
            Kind::PortableTodo => {
                let d = DocumentStore::load_todo(path).ok()?;
                let total = d.tasks.len();
                Some(DocPreviewMeta {
                    palette: d.theme, todo_done: d.tasks.iter().filter(|t| t.done).count(), todo_total: total, has_content: total > 0 })
            }
            _ => None,
        }
    }
    fn build_file_quick_meta(path: &Path, kind: Kind, fm: Option<&fs::Metadata>, now: DateTime<Local>) -> FileQuickMeta {
        let (folder, ext) = (matches!(kind, Kind::Folder | Kind::Organizer), path_ext(path));
        FileQuickMeta {
            ext_badge: if kind == Kind::File && !ext.is_empty() && ext.len() <= 6 && ext.is_ascii() {
                ext.to_ascii_uppercase() } else { String::new() },
            size_label: if folder { String::new() } else { fm.map(|m| format_compact_file_size(m.len())).unwrap_or_default() },
            modified_label: fm.and_then(|m| m.modified().ok()).map(|m| format_compact_modified_time(m, now)).unwrap_or_default(),
            is_raster_image: !folder && is_raster_image_extension(path),
            is_svg: !folder && ext.eq_ignore_ascii_case("svg"),
        }
    }
    fn format_compact_modified_time(modified: SystemTime, now_local: DateTime<Local>) -> String {
        let Some(utc) = system_time_to_utc(modified) else { return String::new(); };
        let dt: DateTime<Local> = utc.with_timezone(&Local);
        dt.format(if dt.year() == now_local.year() { "%m-%d %H:%M" } else { "%Y-%m-%d" }).to_string()
    }
}

pub fn validate_single_segment_filename(raw: &str) -> Result<&str, &'static str> {
    if raw.trim().is_empty() {
        return Err("ItemNameRequired");
    }
    let t = raw.trim_start();
    let bad = t.ends_with([' ', '.'])
        || matches!(t, "." | "..")
        || t.encode_utf16().count() > 255
        || t.chars()
            .any(|c| (c as u32) < 0x20 || "<>:\"/\\|?*".contains(c));
    if bad {
        return Err("FolderNameInvalidError");
    }
    let stem = t.split('.').next().unwrap_or(t).trim_end();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM1", "COM2", "COM3", "COM4",
        "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
        "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r)) {
        Err("FolderNameReservedError")
    } else {
        Ok(t)
    }
}

pub fn format_compact_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64 / 1024.0;
    let units = [
        ("KB", 10.0),
        ("MB", 100.0),
        ("GB", f64::INFINITY),
        ("TB", f64::INFINITY),
    ];
    for (idx, &(unit, whole_at)) in units.iter().enumerate() {
        let up = if val >= whole_at {
            val >= 1023.5
        } else {
            val >= 1023.95
        };
        if idx + 1 < units.len() && up {
            val /= 1024.0;
            continue;
        }
        return if val >= whole_at {
            format!("{val:.0} {unit}")
        } else {
            format!("{val:.1} {unit}")
        };
    }
    format!("{val:.1} TB")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::time::{Duration, Instant};
    use tuckpane_core::documents::PortableTodoTask;

    fn rgba_2x2(r: u8, g: u8, b: u8) -> Vec<u8> {
        [r, g, b, 255].repeat(4)
    }

    proptest! {
        #[test]
        fn prop_compact_file_size_never_emits_1024_overflow(
            bytes in prop_oneof![
                any::<u64>(),
                prop::sample::select(vec![
                    0, 1, 1023, 1024, 10_239, 10_240, 1_048_575, 1_048_576,
                    1_073_741_823, 1_073_741_824, 1_099_511_627_775, 1_099_511_627_776, u64::MAX,
                ]),
            ]
        ) {
            let s = format_compact_file_size(bytes);
            prop_assert!(!matches!(s.as_str(), "1024 KB" | "1024 MB" | "1024.0 GB" | "1024 GB"), "bad size {s}");
            let mut parts = s.split(' ');
            let num: f64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(f64::NAN);
            let unit = parts.next().unwrap_or("");
            prop_assert!(num.is_finite() && num >= 0.0 && matches!(unit, "B" | "KB" | "MB" | "GB" | "TB"));
            if unit != "TB" { prop_assert!(num < 1024.0, "overflow {s}"); }
        }

        #[test]
        fn prop_compact_modified_time_never_panics_on_extreme_timestamps(
            sign in any::<bool>(),
            secs in prop_oneof![0u64..10_000_000_000u64, any::<u64>()],
            nanos in 0u32..1_000_000_000u32,
        ) {
            let dur = Duration::new(secs, nanos);
            let t = if sign { SystemTime::UNIX_EPOCH.checked_add(dur) } else { SystemTime::UNIX_EPOCH.checked_sub(dur) };
            if let Some(st) = t {
                let out = format_compact_modified_time(st, Local::now());
                prop_assert!(out.is_empty() || out.contains('-'));
            }
        }

        #[test]
        fn prop_reserved_and_malicious_filenames_rejected(
            dev in prop::sample::select(vec!["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM1", "COM9", "LPT1", "LPT9"]),
            lower in any::<bool>(),
            sp in " {0,3}",
            ext in prop::sample::select(vec!["", ".txt", ".tucknote", ".a.b"]),
        ) {
            let base = if lower { dev.to_ascii_lowercase() } else { dev.to_string() };
            let name = format!("{base}{sp}{ext}");
            prop_assert!(validate_single_segment_filename(&name).is_err());
        }

        #[test]
        fn prop_icon_cache_lru_capacity_dedup_and_no_dangling_keys(
            cap in 1usize..=6,
            ops in prop::collection::vec((0u8..8, 0u8..5, 0u8..4), 1..40),
        ) {
            let mut cache = ContentHashedIconCache::new(cap);
            for (k_id, color, op) in ops {
                let key = format!("k{k_id}");
                match op {
                    0 | 1 => {
                        let px = rgba_2x2(color.wrapping_mul(50), color.wrapping_mul(30), 255);
                        let img = cache.insert_rgba(key.clone(), 2, 2, &px).expect("valid");
                        prop_assert!(cache.get(&key).is_some_and(|g| Arc::ptr_eq(&g, &img)));
                    }
                    2 => { let _ = cache.get(&key); }
                    _ => cache.clear(),
                }
                prop_assert!(cache.unique_image_count() <= cap);
            }
        }
    }

    #[test]
    fn old_dock_is_recoverable_but_not_active_or_indexed() {
        let tmp = std::env::temp_dir().join(format!("tuckdesk-dock-{}", Uuid::new_v4()));
        let paths = AppPaths::from_test_root(&tmp);
        let mut state = AppStateV2::default();
        let dock = OrgDef {
            placement_mode: Pm::Dock,
            ..Default::default()
        };
        let id = dock.id;
        state.organizers.push(dock);
        StateStore::new(paths.clone()).save(&state).unwrap();
        let ctrl = AppController::new(paths, None);
        assert!(ctrl.state().organizers.iter().any(|o| o.id == id));
        let visible = ctrl.root_organizers().iter().any(|o| o.id == id);
        let scanned = ctrl.folder_snapshot(id).is_some();
        drop(ctrl);
        let _ = fs::remove_dir_all(tmp);
        assert!(!visible && !scanned);
    }

    #[test]
    fn removing_a_mapping_or_read_only_drawer_never_returns_a_move_target() {
        let root = std::env::temp_dir().join(format!("tuckdesk-unlink-{}", Uuid::new_v4()));
        let mut ctrl = AppController::new(AppPaths::from_test_root(&root), None);
        let external = root.join("external");
        fs::create_dir(&external).unwrap();
        let file = external.join("keep.txt");
        fs::write(&file, "original").unwrap();
        let id = Uuid::new_v4();
        ctrl.state.organizers.push(OrgDef {
            id,
            storage_absolute_path: Some(path_str(&external)),
            storage_owned_by_app: false,
            ..Default::default()
        });
        assert!(ctrl.removal_folder(id, true).is_err());
        assert_eq!(ctrl.removal_folder(id, false).unwrap(), None);
        ctrl.state
            .organizers
            .last_mut()
            .unwrap()
            .storage_owned_by_app = true;
        assert!(ctrl.removal_folder(id, true).is_err());
        let managed = ctrl.paths.windows_root().join("managed");
        fs::create_dir_all(&managed).unwrap();
        let org = ctrl.state.organizers.last_mut().unwrap();
        org.storage_absolute_path = None;
        org.storage_relative_path = "Windows\\managed".into();
        org.storage_owned_by_app = false;
        assert!(ctrl.removal_folder(id, true).is_err());
        ctrl.state
            .organizers
            .last_mut()
            .unwrap()
            .storage_owned_by_app = true;
        assert_eq!(ctrl.removal_folder(id, true).unwrap(), Some(managed));
        ctrl.state_write_protected = true;
        assert!(ctrl.removal_folder(id, true).is_err());
        assert!(ctrl.removal_folder(id, false).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "original");
        drop(ctrl);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mapping_a_missing_directory_does_not_create_it() {
        let dir = std::env::temp_dir().join(format!("tuckdesk-map-{}", Uuid::new_v4()));
        let ctrl = AppController::new(AppPaths::from_test_root(&dir), None);
        let missing = dir.join("offline-mapping");
        let result = ctrl.validate_custom_storage_directory(&missing);
        let created = missing.exists();
        drop(ctrl);
        let _ = fs::remove_dir_all(dir);
        assert!(result.is_err() && !created);
    }

    #[test]
    fn icon_cache_validation_size_and_transitions() {
        let mut cache = ContentHashedIconCache::new(2);
        let a = cache
            .insert_rgba("a".into(), 2, 2, &rgba_2x2(255, 0, 0))
            .unwrap();
        let b = cache
            .insert_rgba("b".into(), 2, 2, &rgba_2x2(255, 0, 0))
            .unwrap();
        let c = cache
            .insert_rgba("c".into(), 2, 2, &rgba_2x2(0, 255, 0))
            .unwrap();
        assert!(Arc::ptr_eq(&a, &b) && !Arc::ptr_eq(&a, &c) && cache.get("a").is_some());
        let _d = cache
            .insert_rgba("d".into(), 2, 2, &rgba_2x2(0, 0, 255))
            .unwrap();
        assert!(cache.get("a").is_some() && cache.get("c").is_none());
        assert_eq!(cache.drain_pending_drops().len(), 1);
        assert!(cache.insert_rgba("bad".into(), 0, 2, &[]).is_none());
        assert_eq!(
            validate_single_segment_filename("New Folder"),
            Ok("New Folder")
        );
        for bad in ["   ", ".", "..", "a/b", "a\\b", "foo.", "foo "] {
            assert!(validate_single_segment_filename(bad).is_err(), "{bad}");
        }
        assert_eq!(format_compact_file_size(0), "0 B");
        assert_eq!(format_compact_file_size(1_048_575), "1.0 MB");
        assert_eq!(format_compact_file_size(1_073_741_823), "1.0 GB");
        let tmp = std::env::temp_dir().join(format!("tuckpane-ctrl-{}", Uuid::new_v4().simple()));
        let mut ctrl = AppController::new(AppPaths::from_test_root(&tmp), None);
        let id = Uuid::new_v4();
        let e1 = ctrl.request_set_organizer_expanded(id, true);
        let e2 = ctrl.request_set_organizer_expanded(id, false);
        assert!(
            e2 > e1
                && ctrl.is_stale_transition_epoch(id, e1)
                && !ctrl.is_stale_transition_epoch(id, e2)
        );
        let dir = ctrl
            .paths()
            .resolve_relative_storage_path("lazy-icons")
            .unwrap();
        fs::create_dir_all(&dir).unwrap();
        for i in 0..80 {
            fs::write(dir.join(format!("f{i:02}.txt")), "x").unwrap();
        }
        ctrl.state.organizers.push(OrgDef {
            id,
            name: "Lazy".into(),
            storage_relative_path: "lazy-icons".into(),
            ..Default::default()
        });
        ctrl.refresh_organizer_items_sync(id);
        assert_eq!(
            ctrl.icon_prefetch_paths(id, false).len(),
            COLLAPSED_ICON_PREFETCH_LIMIT
        );
        // Only warm the first screen before the actual viewport is available.
        assert_eq!(ctrl.icon_prefetch_paths(id, true).len(), 9);
        ctrl.expanded_organizers.insert(id);
        assert_eq!(ctrl.icon_prefetch_paths(id, false).len(), 9);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn incremental_metadata_fingerprint_cache_skips_unchanged_and_accelerates() {
        let tmp = std::env::temp_dir().join(format!("tuckpane-meta-{}", Uuid::new_v4().simple()));
        let paths = AppPaths::from_test_root(&tmp);
        let id = Uuid::new_v4();
        let dir = paths.resolve_relative_storage_path("bench-org").unwrap();
        fs::create_dir_all(&dir).unwrap();
        let mk_task = |text, done| PortableTodoTask {
            id: Uuid::new_v4(),
            text,
            done,
            completed_at_utc: done.then(Utc::now),
        };
        for i in 0..60 {
            let note = PortableNoteDocument {
                theme: NoteTheme::RainBlue,
                html: format!("<p>note {i}</p>"),
                ..Default::default()
            };
            DocumentStore::create_note(&dir, &format!("n{i:03}"), &note).unwrap();
            let todo = PortableTodoDocument {
                theme: NoteTheme::Graphite,
                tasks: vec![
                    mk_task(format!("a {i}"), true),
                    mk_task(format!("b {i}"), false),
                ],
                ..Default::default()
            };
            DocumentStore::create_todo(&dir, &format!("t{i:03}"), &todo).unwrap();
        }
        fs::write(dir.join("vector.svg"), "<svg/>").unwrap();
        fs::write(dir.join("photo.png"), b"\x89PNG").unwrap();
        let mut state = AppStateV2::default();
        state.organizers.push(OrgDef {
            id,
            name: "Bench".into(),
            storage_relative_path: "bench-org".into(),
            ..Default::default()
        });
        StateStore::new(paths.clone()).save(&state).unwrap();
        let mut ctrl = AppController::new(paths, None);
        assert_eq!(ctrl.rt.doc_parse_count, 120);
        assert!(
            ctrl.file_quick_meta(&path_str(&dir.join("vector.svg")))
                .is_some_and(|m| m.is_svg)
        );
        assert!(
            ctrl.file_quick_meta(&path_str(&dir.join("photo.png")))
                .is_some_and(|m| m.is_raster_image)
        );

        ctrl.rt.entry_meta_cache.clear();
        ctrl.rt.doc_parse_count = 0;
        let original = ctrl.folder_snapshot(id).unwrap().items.clone();
        let t_cold = Instant::now();
        ctrl.refresh_organizer_items_sync(id);
        assert!(
            Arc::ptr_eq(&original, &ctrl.folder_snapshot(id).unwrap().items),
            "unchanged rows must not invalidate an open search or an active drag"
        );
        let cold_us = t_cold.elapsed().as_micros().max(1);
        assert_eq!(ctrl.rt.doc_parse_count, 120);

        ctrl.rt.doc_parse_count = 0;
        let t_hot = Instant::now();
        for _ in 0..5 {
            ctrl.refresh_organizer_items_sync(id);
        }
        let hot_us = (t_hot.elapsed().as_micros() / 5).max(1);
        assert_eq!(
            ctrl.rt.doc_parse_count, 0,
            "hot refresh must not re-parse unchanged JSON"
        );

        let edited = dir.join("n000.tucknote");
        let ed = PortableNoteDocument {
            theme: NoteTheme::SunYellow,
            html: "<p>edited body content!</p>".into(),
            ..Default::default()
        };
        DocumentStore::save_note(&edited, &ed).unwrap();
        ctrl.refresh_organizer_items_sync(id);
        assert_eq!(ctrl.rt.doc_parse_count, 1);
        assert_eq!(
            ctrl.doc_preview_meta(&path_str(&edited)).map(|m| m.palette),
            Some(NoteTheme::SunYellow)
        );

        let removed = dir.join("t000.tucktodo");
        fs::remove_file(&removed).unwrap();
        ctrl.refresh_organizer_items_sync(id);
        assert!(
            ctrl.doc_preview_meta(&path_str(&removed)).is_none()
                && ctrl.file_quick_meta(&path_str(&removed)).is_none()
        );
        eprintln!(
            "[bench] refresh_organizer_items_sync (122 items): cold={cold_us}us, hot={hot_us}us, speedup={:.1}x",
            cold_us as f64 / hot_us as f64
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn floating_rects_preserve_expanded_size_and_uniform_compact_scale() {
        let tmp = std::env::temp_dir().join(format!("tuckpane-rects-{}", Uuid::new_v4().simple()));
        let mut ctrl = AppController::new(AppPaths::from_test_root(&tmp), None);
        let exp_id = Uuid::new_v4();
        let col_id = Uuid::new_v4();
        let exp_org = OrgDef {
            id: exp_id,
            name: "Exp".into(),
            placement_mode: Pm::Floating,
            expansion_mode: Em::AlwaysExpanded,
            storage_relative_path: "Windows\\Exp".into(),
            ..Default::default()
        };
        let col_org = OrgDef {
            id: col_id,
            name: "Col".into(),
            placement_mode: Pm::Floating,
            expansion_mode: Em::Collapsible,
            compact_scale: 1.3,
            storage_relative_path: "Windows\\Col".into(),
            ..Default::default()
        };
        ctrl.state
            .global_settings
            .use_uniform_floating_compact_scale = true;
        ctrl.state.global_settings.uniform_floating_compact_scale = 2.4;
        ctrl.state.organizers.push(exp_org.clone());
        ctrl.state.organizers.push(col_org);
        ctrl.expanded_organizers.insert(exp_id);

        if let Some((_, sc, rects)) = ctrl.primary_floating_rects() {
            let exp_rect = rects.iter().find(|(id, _)| *id == exp_id).map(|(_, r)| *r);
            let col_rect = rects.iter().find(|(id, _)| *id == col_id).map(|(_, r)| *r);
            let (ew, eh) = crate::organizer::expanded_window_size_dip(&exp_org);
            let exp_rect = exp_rect.unwrap();
            assert!((exp_rect.width() - (ew * sc).round() as i32).abs() <= 2);
            assert!((exp_rect.height() - (eh * sc).round() as i32).abs() <= 2);
            let col_rect = col_rect.unwrap();
            let side = (68.0 * 2.4_f64).clamp(64.0, 210.0);
            assert_eq!(col_rect.width(), ((side + 16.0) * sc).ceil() as i32);
            assert_eq!(col_rect.height(), ((side + 26.0) * sc).ceil() as i32);
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn custom_storage_validation_cross_volume_move_and_versioned_exe_upgrade() {
        let tmp = std::env::temp_dir().join(format!("tuckpane-ops-{}", Uuid::new_v4().simple()));
        let paths = AppPaths::from_test_root(&tmp);
        let mut ctrl = AppController::new(paths.clone(), None);
        let org_dir = paths
            .resolve_relative_storage_path("Windows\\Existing")
            .unwrap();
        fs::create_dir_all(&org_dir).unwrap();
        let nested = org_dir.join("Sub");
        fs::create_dir_all(&nested).unwrap();
        ctrl.state.organizers.push(OrgDef {
            id: Uuid::new_v4(),
            name: "Existing".into(),
            storage_relative_path: "Windows\\Existing".into(),
            ..Default::default()
        });
        assert!(ctrl.validate_custom_storage_directory(&org_dir).is_err());
        assert!(ctrl.validate_custom_storage_directory(&nested).is_err());
        assert!(
            ctrl.validate_custom_storage_directory(&paths.desktop_root)
                .is_err()
        );
        if let Some(sys_root) = std::env::var_os("SystemRoot") {
            assert!(
                ctrl.validate_custom_storage_directory(&PathBuf::from(sys_root))
                    .is_err()
            );
        }
        let clean = tmp.join("DedicatedStorage");
        fs::create_dir_all(&clean).unwrap();
        assert!(ctrl.validate_custom_storage_directory(&clean).is_ok());

        let src_dir = tmp.join("mv_src");
        fs::create_dir_all(src_dir.join("inner")).unwrap();
        fs::write(src_dir.join("inner\\a.txt"), b"hello").unwrap();
        let dst_dir = tmp.join("mv_dst");
        move_path_cross_volume(&src_dir, &dst_dir).unwrap();
        assert!(!src_dir.exists() && fs::read(dst_dir.join("inner\\a.txt")).unwrap() == b"hello");

        let app_root = tmp.join("VendorApp");
        let old_exe = app_root.join("app-1.0.0\\demo.exe");
        let new_exe = app_root.join("app-2.1.0\\demo.exe");
        let mid_exe = app_root.join("app-1.5.0\\demo.exe");
        fs::create_dir_all(new_exe.parent().unwrap()).unwrap();
        fs::create_dir_all(mid_exe.parent().unwrap()).unwrap();
        fs::write(&new_exe, b"exe2").unwrap();
        fs::write(&mid_exe, b"exe15").unwrap();
        let found = find_newer_versioned_executable(&old_exe).unwrap();
        assert_eq!(
            found.to_string_lossy().to_ascii_lowercase(),
            new_exe.to_string_lossy().to_ascii_lowercase()
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
