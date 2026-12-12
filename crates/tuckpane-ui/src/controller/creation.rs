//! Create and publish a drawer only after its storage and state are durable.
//! All callers (including the first-run batch) use this same commit boundary.
use super::*;

fn create_owned_directory(path: &Path) -> Res<()> {
    if let Some(parent) = path.parent() {
        err_str(fs::create_dir_all(parent))?;
    }
    err_str(fs::create_dir(path))
}

use tuckpane_win32::organized_file::FileIdentity;

#[derive(Default)]
pub(super) struct InFlight {
    pub(super) dirty: bool,
    quit_requested: bool,
}

pub(super) enum FollowUp {
    Open,
    Collect(Vec<PathBuf>),
    Organize(HashSet<String>),
}
pub(super) struct Draft {
    org: OrgDef,
    mapping: Option<PathBuf>,
    rename: bool,
}
enum Created {
    Existing(Uuid),
    New(Vec<Draft>),
}

/// Only store immutable inputs here. Path resolution, existence checks and
/// canonicalization can block for mapped or temporarily offline directories.
struct Storage<'a> {
    paths: &'a AppPaths,
    state: &'a AppStateV2,
    i18n: I18n,
}

impl<'a> Storage<'a> {
    fn new(paths: &'a AppPaths, state: &'a AppStateV2) -> Self {
        Self {
            paths,
            state,
            i18n: I18n::new(state.global_settings.language),
        }
    }
    fn collect_protected_storage_dirs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut push = |p: Option<PathBuf>| {
            if let Some(d) = p.filter(|d| !d.as_os_str().is_empty()) {
                out.push(normalize_path(&d));
            }
        };
        push(std::env::var_os("USERPROFILE").map(PathBuf::from));
        push(dirs::home_dir());
        push(Some(self.paths.desktop_root.clone()));
        push(dirs::desktop_dir());
        push(std::env::var_os("PUBLIC").map(|p| PathBuf::from(p).join("Desktop")));
        push(dirs::document_dir());
        push(dirs::download_dir());
        push(dirs::picture_dir());
        push(dirs::video_dir());
        push(dirs::audio_dir());
        push(dirs::config_dir());
        push(dirs::data_local_dir());
        push(std::env::var_os("APPDATA").map(PathBuf::from));
        push(std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
        push(std::env::var_os("ProgramFiles").map(PathBuf::from));
        push(std::env::var_os("ProgramFiles(x86)").map(PathBuf::from));
        push(std::env::var_os("ProgramData").map(PathBuf::from));
        push(std::env::var_os("SystemRoot").map(PathBuf::from));
        push(std::env::var_os("WINDIR").map(PathBuf::from));
        out
    }

    fn validate_custom_storage_directory(&self, dir: &Path) -> Res<PathBuf> {
        let protected = self.collect_protected_storage_dirs();
        let norm = self
            .paths
            .validate_custom_storage_path(dir, &protected)
            .map_err(|e| match e {
                PathError::AbsolutePathRequired => {
                    self.i18n.get("StorageAbsoluteRequired").to_string()
                }
                PathError::ProtectedPath => self.i18n.get("StorageProtectedPath").to_string(),
                PathError::FolderMissing(_) => self.i18n.get("StorageFolderMissing").to_string(),
                PathError::OutsideUserRoot => self.i18n.get("StorageOutsideRoot").to_string(),
                PathError::PathOccupied => self.i18n.get("StoragePathOverlap").to_string(),
                other => other.to_string(),
            })?;
        let ns = normalize_path_str(&norm);
        for env_key in ["SystemRoot", "WINDIR", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(raw) = std::env::var_os(env_key) {
                let sys_s = normalize_path_str(&normalize_path(&PathBuf::from(raw)));
                if !sys_s.is_empty() && is_ancestor_str(&sys_s, &ns) {
                    return Err(self.i18n.get("StorageProtectedPath").to_string());
                }
            }
        }
        for org in &self.state.organizers {
            if let Ok(existing) = self.paths.resolve_organizer_storage_path(org)
                && paths_overlap(&norm, &existing)
            {
                return Err(self.i18n.get("StoragePathOverlap").to_string());
            }
        }
        Ok(norm)
    }
    fn drawer_for_directory(&self, path: &Path) -> Option<&OrgDef> {
        if !path.is_absolute() || !path.is_dir() {
            return None;
        }
        let normalized = normalize_path_str(&normalize_path(path));
        self.state
            .organizers
            .iter()
            .filter(|o| self.state.is_active_organizer(o.id))
            .find(|o| {
                self.paths.resolve_organizer_storage_path(o).is_ok_and(|p| {
                    tuckpane_core::models::same_path_str(
                        &normalize_path_str(&normalize_path(&p)),
                        &normalized,
                    )
                })
            })
    }
    fn resolve_new_storage(
        &self,
        name: &str,
        id: Uuid,
        custom: Option<&PathBuf>,
    ) -> Res<(String, Option<String>, bool)> {
        if let Some(dir) = custom {
            let dir = self.validate_custom_storage_directory(dir)?;
            return Ok((String::new(), Some(path_str(&dir)), false));
        }
        if let Some(base) = self
            .state
            .global_settings
            .default_storage_directory
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let target = err_str(AppPaths::create_default_organizer_storage_path(
                Path::new(base),
                id,
            ))?;
            create_owned_directory(&target)?;
            return Ok((String::new(), Some(path_str(&target)), true));
        }
        let rel = AppPaths::create_storage_relative_path(name, id);
        create_owned_directory(&err_str(self.paths.resolve_relative_storage_path(&rel))?)?;
        Ok((rel, None, true))
    }
}

// The rollback list contains newly created folders only. A replacement or
// any nonempty directory is left alone even if a later draft fails to save.
#[derive(Default)]
struct Rollback(Vec<(PathBuf, FileIdentity)>);
impl Drop for Rollback {
    fn drop(&mut self) {
        for (path, identity) in self.0.drain(..).rev() {
            if FileIdentity::read_for_move(&path).is_ok_and(|value| value == identity) {
                let _ = fs::remove_dir(&path);
            }
        }
    }
}
fn prepare_and_commit(
    paths: &AppPaths,
    mut snapshot: AppStateV2,
    mut drafts: Vec<Draft>,
    commit: impl FnOnce(AppStateV2) -> Res<()>,
) -> Res<Created> {
    let mut cleanup = Rollback::default();
    let single = drafts.len() == 1;
    for draft in &mut drafts {
        let storage = Storage::new(paths, &snapshot);
        if single
            && let Some(dir) = &draft.mapping
            && let Some(existing) = storage.drawer_for_directory(dir)
        {
            return Ok(Created::Existing(existing.id));
        }
        let org = &mut draft.org;
        let (rel, abs, owned) =
            storage.resolve_new_storage(&org.name, org.id, draft.mapping.as_ref())?;
        org.storage_relative_path = rel;
        org.storage_absolute_path = abs;
        org.storage_owned_by_app = owned;
        if owned
            && let Ok(dir) = paths.resolve_organizer_storage_path(org)
            && let Ok(identity) = FileIdentity::read_for_move(&dir)
        {
            cleanup.0.push((dir, identity));
        }
        snapshot.organizers.push(org.clone());
    }
    commit(snapshot)?;
    cleanup.0.clear();
    Ok(Created::New(drafts))
}

impl AppController {
    pub fn failed_window(&self) -> Option<Uuid> {
        self.rt
            .failed_windows
            .iter()
            .find(|id| self.organizer(**id).is_some())
            .copied()
    }
    pub fn report_window_availability(
        &mut self,
        id: Uuid,
        available: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if available {
            self.rt.failed_windows.remove(&id)
        } else {
            self.rt.failed_windows.insert(id)
        };
        if changed {
            cx.emit(Ev::WindowAvailabilityChanged);
            cx.notify();
        }
    }
    pub fn validate_custom_storage_directory(&self, dir: &Path) -> Res<PathBuf> {
        Storage::new(&self.paths, &self.state).validate_custom_storage_directory(dir)
    }
    pub(super) fn ensure_creation_idle(&self) -> Res<()> {
        if self.rt.creation.is_some() {
            return Err(crate::console::tr(
                self.language(),
                "正在创建抽屉…",
                "Creating a drawer…",
                "引き出しを作成しています…",
            )
            .into());
        }
        Ok(())
    }
    pub fn defer_quit_while_creating(&mut self) -> bool {
        if let Some(job) = self.rt.creation.as_mut() {
            job.quit_requested = true;
            return true;
        }
        false
    }
    pub(super) fn ensure_writable(&self) -> Res<()> {
        self.ensure_creation_idle()?;
        if self.transfer_active() {
            return Err(self.transfer_label().to_string());
        }
        if self.is_state_write_protected() {
            Err(self
                .state_write_protection_reason()
                .unwrap_or("Read only")
                .to_string())
        } else {
            Ok(())
        }
    }

    pub fn create_organizer(
        &mut self,
        spec: CreateOrganizerSpec,
        cx: &mut Context<Self>,
    ) -> Res<Uuid> {
        self.create_organizer_with(spec, |_| {}, cx)
    }
    pub fn create_organizer_with(
        &mut self,
        spec: CreateOrganizerSpec,
        configure: impl FnOnce(&mut OrgDef),
        cx: &mut Context<Self>,
    ) -> Res<Uuid> {
        let draft = self.draft_organizer(spec, configure)?;
        self.start_creation(vec![draft], FollowUp::Open, cx)
    }
    pub(super) fn draft_organizer(
        &self,
        spec: CreateOrganizerSpec,
        configure: impl FnOnce(&mut OrgDef),
    ) -> Res<Draft> {
        if spec.placement_mode == Pm::Dock {
            return Err("Unsupported placement".into());
        }
        let rename = spec.name.trim().is_empty()
            && spec.custom_directory.is_none()
            && spec.placement_mode != Pm::Station;
        if !OrganizerKinds::can_create(spec.placement_mode, &self.state.organizers) {
            return Err(match self.language() {
                AppLanguage::ChineseSimplified => "中转站数量已达上限（最多 4 个）。".into(),
                AppLanguage::English => "Maximum number of stations reached (up to 4).".into(),
                AppLanguage::Japanese => "ステーション数が上限（最大 4 個）に達しています。".into(),
            });
        }
        let id = Uuid::new_v4();
        let name = if spec.name.trim().is_empty() {
            let base = self.i18n.default_organizer_name();
            let mut name = base.to_string();
            let mut i = 2;
            while self.state.organizers.iter().any(|o| o.name == name) {
                name = format!("{base} {i}");
                i += 1;
            }
            name
        } else {
            spec.name.trim().to_string()
        };
        let mut def = OrgDef {
            id,
            name,
            created_at_utc: Utc::now(),
            placement_mode: spec.placement_mode,
            expansion_mode: spec.expansion_mode,
            dock_edge: spec.dock_edge,
            layout: OrganizerLayout {
                rows: spec.rows,
                columns: spec.columns,
                ..Default::default()
            },
            compact_scale: spec.compact_scale,
            canvas_scale: spec.canvas_scale,
            item_scale: spec.item_scale,
            expanded_content_mode: spec.expanded_content_mode,
            ..Default::default()
        };
        configure(&mut def);
        tuckpane_core::engine::normalize_expansion_mode(&mut def);

        Ok(Draft {
            org: def,
            mapping: spec.custom_directory,
            rename,
        })
    }

    /// Keep unrelated changes live in the UI. While a candidate is in the
    /// writer, enqueue_state sets a dirty bit and the completion appends only
    /// the newly committed definitions to the latest model before resaving.
    pub(super) fn start_creation(
        &mut self,
        drafts: Vec<Draft>,
        follow: FollowUp,
        cx: &mut Context<Self>,
    ) -> Res<Uuid> {
        self.ensure_can_organize()?;
        let request = drafts
            .first()
            .ok_or_else(|| self.i18n.get("AutoOrganizePreviewEmpty").to_string())?
            .org
            .id;
        self.rt.creation = Some(InFlight::default());
        let snapshot = self.state.clone();
        let paths = self.paths.clone();
        let writer = Arc::clone(&self.state_writer);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if writer.is_write_protected() {
                        return Err(writer
                            .store()
                            .write_protection_reason()
                            .unwrap_or_else(|| "Read only".into()));
                    }
                    prepare_and_commit(&paths, snapshot, drafts, |candidate| {
                        writer.enqueue(candidate);
                        err_str(writer.flush_blocking())
                    })
                })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.finish_creation(request, result, follow, cx)
            });
        })
        .detach();
        cx.notify();
        Ok(request)
    }

    fn finish_creation(
        &mut self,
        request: Uuid,
        outcome: Res<Created>,
        follow: FollowUp,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.rt.creation.take() else {
            return;
        };
        let result = match outcome {
            Ok(Created::Existing(id)) => {
                self.activate_tab(id, cx);
                self.focus_and_expand_organizer(id);
                Ok(id)
            }
            Ok(Created::New(drafts)) => {
                self.published_state(cx);
                let mut rename = None;
                let mut ids = Vec::new();
                for draft in drafts {
                    let id = draft.org.id;
                    if draft.rename {
                        rename = Some(id);
                        self.expanded_organizers.insert(id);
                    }
                    ids.push(id);
                    self.state.organizers.push(draft.org);
                    self.refresh_organizer_items(id, cx);
                }
                cx.emit(Ev::OrganizersCreated(ids));
                self.route(Req::SyncWatchers);
                if let Some(id) = rename {
                    self.route(Req::BeginRename(id));
                }
                Ok(request)
            }
            Err(e) => Err(e),
        };
        if job.dirty {
            self.enqueue_state();
        } else {
            self.refresh_save_result(cx);
        }
        cx.emit(Ev::CreationFinished {
            request,
            result: result.clone(),
        });
        let done = match result {
            Ok(id) => match follow {
                FollowUp::Open => Ok(()),
                FollowUp::Collect(paths) => self.finish_collection(id, paths, false, cx),
                FollowUp::Organize(chosen) => self.organize_chosen(chosen, cx),
            },
            Err(e) => {
                if let FollowUp::Collect(paths) = follow {
                    super::collection::merge_selection(&mut self.rt.pending_collection, paths);
                }
                Err(e)
            }
        };
        if let Err(e) = done {
            self.record_err(&e, cx);
            self.open_console();
            self.set_toast(e, cx);
        } else if job.quit_requested {
            self.route(Req::QuitApp);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str) -> Draft {
        Draft {
            org: OrgDef {
                id: Uuid::new_v4(),
                name: name.into(),
                ..Default::default()
            },
            mapping: None,
            rename: false,
        }
    }

    #[test]
    fn create_failure_removes_only_its_empty_directories() {
        let root = std::env::temp_dir().join(format!("TuckDesk-create-{}", Uuid::new_v4()));
        let paths = AppPaths::from_test_root(&root);
        let mut created = Vec::new();
        let mapped = root.join("user");
        fs::create_dir_all(&mapped).unwrap();
        let mut external = draft("mapped");
        external.mapping = Some(mapped.clone());
        let r = prepare_and_commit(
            &paths,
            AppStateV2::default(),
            vec![draft("empty"), draft("changed"), external],
            |state| {
                created = state
                    .organizers
                    .iter()
                    .map(|o| paths.resolve_organizer_storage_path(o).unwrap())
                    .collect();
                fs::write(created[1].join("untouched.txt"), "test").unwrap();
                Err("not saved".into())
            },
        );
        assert!(r.is_err());
        assert_eq!(created.len(), 3);
        assert!(!created[0].exists());
        assert_eq!(
            fs::read_to_string(created[1].join("untouched.txt")).unwrap(),
            "test"
        );
        assert!(mapped.is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mapping_again_reuses_saved_drawer_without_a_write() {
        let root = std::env::temp_dir().join(format!("TuckDesk-repeat-{}", Uuid::new_v4()));
        let paths = AppPaths::from_test_root(&root);
        let mapped = root.join("mapped");
        fs::create_dir_all(&mapped).unwrap();
        let mut first = draft("first");
        let id = first.org.id;
        first.mapping = Some(mapped.clone());
        let mut saved = AppStateV2::default();
        prepare_and_commit(&paths, AppStateV2::default(), vec![first], |state| {
            saved = state;
            Ok(())
        })
        .unwrap();
        let mut again = draft("second");
        again.mapping = Some(mapped.clone());
        let result = prepare_and_commit(&paths, saved, vec![again], |_| {
            panic!("must not write twice")
        })
        .unwrap();
        assert!(matches!(result,Created::Existing(existing) if existing==id));
        assert!(mapped.is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}
