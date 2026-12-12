use super::*;
mod drag;
use std::time::Instant;
use tuckpane_win32::organized_file::FileIdentity;

pub(super) struct RecordedChange {
    entry: AutoOrganizeUndoEntry,
    identity: Option<FileIdentity>,
}

impl RecordedChange {
    fn capture(src: &Path, dst: &Path, created_shortcut_only: bool) -> Self {
        Self {
            entry: AutoOrganizeUndoEntry {
                original_path: path_str(src),
                moved_path: path_str(dst),
                created_shortcut_only,
            },
            identity: if created_shortcut_only {
                FileIdentity::read(dst)
            } else {
                FileIdentity::read_for_move(dst)
            }
            .ok(),
        }
    }

    pub(super) fn original_key(&self) -> String {
        self.entry.original_path.to_lowercase()
    }

    pub(super) fn moved_pair(&self) -> Option<(&Path, &Path)> {
        (!self.entry.created_shortcut_only).then(|| {
            (
                Path::new(&self.entry.moved_path),
                Path::new(&self.entry.original_path),
            )
        })
    }

    pub(super) fn undo(&self) -> Res<bool> {
        let Some(expected) = self.identity else {
            return Ok(false);
        };
        let dst = Path::new(&self.entry.moved_path);
        let actual = if self.entry.created_shortcut_only {
            FileIdentity::read(dst)
        } else {
            FileIdentity::read_for_move(dst)
        };
        if actual.ok() != Some(expected) {
            return Ok(false);
        }
        if let Some((dst, orig)) = self.moved_pair() {
            if orig.try_exists().unwrap_or(true) {
                return Ok(false);
            }
            move_path_cross_volume(dst, orig)?;
            Ok(true)
        } else {
            err_str(expected.remove_if_same(dst))
        }
    }
}

fn shortcut_destination(src: &Path, directory: &Path) -> Option<PathBuf> {
    use tuckpane_core::engine::normalize_match_path;
    let file = src.file_name()?.to_str()?;
    let destination = directory.join(format!("{file}.lnk"));
    if destination.try_exists().unwrap_or(true) {
        return None;
    }
    // Old releases omitted the source extension. Only a matching target should
    // suppress the new link: report.pdf and report.doc can both be referenced.
    let old = directory.join(format!("{}.lnk", src.file_stem()?.to_str()?));
    if old != destination
        && old.is_file()
        && let Ok(link) = inspect_link(&old)
        && tuckpane_core::models::same_path_str(
            &normalize_match_path(&link.expanded_target_path),
            &normalize_match_path(&path_str(src)),
        )
    {
        return None;
    }
    Some(destination)
}

fn publish_shortcut(src: &Path, dst: &Path) -> Res<()> {
    // IPersistFile::Save can overwrite a link. Save privately and use a
    // no-replacement rename in the destination directory for publication.
    let staged = dst.with_file_name(format!(".tuckdesk-{}.lnk", Uuid::new_v4()));
    drop(err_str(fs::File::create_new(&staged))?);
    let result = err_str(create_shortcut(
        &staged,
        src,
        None,
        src.parent(),
        Some(src),
        0,
    ))
    .and_then(|()| move_path_cross_volume(&staged, dst));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

fn protected_attributes(entry: &fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        !entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & (0x2 | 0x4 | 0x400) == 0)
    }
    #[cfg(not(windows))]
    {
        entry.file_name().to_string_lossy().starts_with('.')
    }
}

#[derive(Default)]
pub(super) struct Schedule {
    pending: HashMap<String, (Uuid, u64, SystemTime, Instant)>,
    pub(super) ignored: HashSet<String>,
    busy: bool,
    transfer: Option<Arc<AtomicBool>>,
    quit_after_transfer: bool,
    summary: Option<String>,
}

fn collect_auto_organize_candidates(
    dir: &Path,
    source: AutoOrganizeSource,
    out: &mut Vec<AutoOrganizeCandidate>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let modified = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(system_time_to_utc)
            .unwrap_or_else(Utc::now);
        out.push(AutoOrganizeCandidate {
            source,
            full_path: path_str(&path),
            file_name: entry.file_name().to_string_lossy().into_owned(),
            extension: dotted_ext(&path),
            is_directory: path.is_dir(),
            is_hidden_or_system: protected_attributes(&entry),
            is_reparse_point: unsafe_reparse(&path),
            last_write_utc: modified,
        });
    }
}
#[derive(Default)]
struct TransferResult {
    drop_target: Option<Uuid>,
    /// Remember the chosen destination only after a successful shell import.
    collection: Option<bool>,
    source: Option<Uuid>,
    validation_error: Option<String>,
    report: AutoOrganizeRunReport,
    done: Vec<(Uuid, RecordedChange)>,
    unstarted: Vec<String>,
}

// This worker owns the ordered plan. Cancellation never interrupts a file
// operation, so every completed item can still be undone as one batch.
fn transfer_files(
    plan: Vec<AutoOrganizePlannedMove>,
    mut cancelled: impl FnMut() -> bool,
) -> TransferResult {
    let mut out = TransferResult::default();
    let mut items = plan.into_iter();
    while let Some(pl) = items.next() {
        if cancelled() {
            out.unstarted.push(pl.source_path.to_lowercase());
            out.unstarted
                .extend(items.map(|p| p.source_path.to_lowercase()));
            break;
        }
        let src = Path::new(&pl.source_path);
        let dir = Path::new(&pl.target_directory);
        let Some(name) = src.file_name().and_then(|n| n.to_str()) else {
            out.report.failed += 1;
            continue;
        };
        if !src.is_file() || FileIdentity::read(src).is_err() || !dir.is_dir() {
            out.report.failed += 1;
            continue;
        }
        let dst = if pl.creates_shortcut {
            let Some(dst) = shortcut_destination(src, dir) else {
                continue;
            };
            if publish_shortcut(src, &dst).is_err() {
                out.report.failed += 1;
                continue;
            }
            notify_shell_created(&dst);
            out.report.shortcuts += 1;
            dst
        } else {
            let dst = allocate_unique_path(dir, name);
            if move_path_cross_volume(src, &dst).is_err() {
                out.report.failed += 1;
                continue;
            }
            notify_shell_moved(src, &dst);
            let _ = repair_moved_shortcut_if_needed(Some(src), &dst);
            out.report.moved += 1;
            dst
        };
        out.done.push((
            pl.target_organizer_id,
            RecordedChange::capture(src, &dst, pl.creates_shortcut),
        ));
    }
    out
}

impl AppController {
    pub fn transfer_active(&self) -> bool {
        self.rt.schedule.transfer.is_some()
    }
    pub fn cancel_transfer(&mut self, quit: bool) {
        if let Some(token) = &self.rt.schedule.transfer {
            self.rt.schedule.quit_after_transfer |= quit;
            token.store(true, Ordering::Release);
        }
    }
    pub fn transfer_label(&self) -> &'static str {
        crate::console::tr(
            self.language(),
            "正在整理文件…",
            "Organizing files…",
            "ファイルを整理中…",
        )
    }
    pub fn transfer_result(&self) -> Option<&str> {
        self.rt.schedule.summary.as_deref()
    }

    pub fn organize_selection(
        &mut self,
        selected: &[AutoOrganizePlannedMove],
        cx: &mut Context<Self>,
    ) -> Res<()> {
        let mut plan = self.compute_auto_organize_plan();
        plan.retain(|i| selected.contains(i));
        self.execute_plan(plan, cx)
    }

    pub(super) fn ensure_can_organize(&self) -> Res<()> {
        self.ensure_writable()?;
        if self.rt.backup_busy {
            return Err(crate::console::tr(
                self.language(),
                "备份或恢复完成后再整理。",
                "Wait for backup or restore to finish.",
                "バックアップまたは復元が完了してから整理してください。",
            )
            .into());
        }
        Ok(())
    }

    fn execute_plan(
        &mut self,
        plan: Vec<AutoOrganizePlannedMove>,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_can_organize()?;
        if plan.is_empty() {
            return Err(self.i18n.get("AutoOrganizePreviewEmpty").into());
        }
        self.start_transfer(cx, move |token| {
            transfer_files(plan, || token.load(Ordering::Acquire))
        });
        Ok(())
    }

    fn start_transfer(
        &mut self,
        cx: &mut Context<Self>,
        worker: impl FnOnce(Arc<AtomicBool>) -> TransferResult + Send + 'static,
    ) {
        let token = Arc::new(AtomicBool::new(false));
        self.rt.schedule.transfer = Some(token.clone());
        self.rt.schedule.summary = None;
        self.route(Req::RefreshTray);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker(token) })
                .await;
            let _ = this.update(cx, |ctrl, cx| ctrl.finish_transfer(result, cx));
        })
        .detach();
    }

    fn finish_transfer(&mut self, result: TransferResult, cx: &mut Context<Self>) {
        self.rt.schedule.transfer = None;
        let quit = std::mem::take(&mut self.rt.schedule.quit_after_transfer);
        let remaining = result.unstarted.len();
        let stopped = remaining > 0;
        if result.drop_target.is_none() {
            self.rt.schedule.ignored.extend(result.unstarted);
        }
        let completed = result.done.len();
        let mut undo = Vec::new();
        let mut touched = HashSet::new();
        for (id, change) in result.done {
            if let Some((dst, src)) = change.moved_pair() {
                if let Some(name) = dst.file_name().and_then(|v| v.to_str())
                    && DropValidator::is_from_desktop(src, Some(&self.paths.desktop_root), None)
                {
                    self.ledger.record_moved_from_desktop(
                        &change.entry.original_path,
                        id,
                        name,
                        dst.is_dir(),
                        None,
                        Utc::now(),
                    );
                }
                self.file_moved(src, dst, cx);
            }
            touched.insert(id);
            undo.push(change);
        }
        if !undo.is_empty() {
            touched.extend(result.source);
            self.rt.last_auto_organize_undo = undo;
        }
        for id in touched {
            self.refresh_organizer_items(id, cx);
        }
        let r = result.report;
        let mut msg = self.i18n.format(
            "AutoOrganizeRunResultFormat",
            &[
                &r.moved.to_string(),
                &r.shortcuts.to_string(),
                &r.failed.to_string(),
            ],
        );
        if let Some(err) = result.validation_error {
            msg = err;
        } else if result.drop_target.is_some() {
            let tr = crate::console::tr;
            let lang = self.language();
            msg = format!("{} {completed}", tr(lang, "已完成", "Done", "完了"));
            if r.failed > 0 {
                msg.push_str(&format!(
                    " · {} {}",
                    tr(lang, "失败", "Failed", "失敗"),
                    r.failed
                ));
            }
            if stopped {
                msg.push_str(&format!(
                    " · {} {remaining}",
                    tr(lang, "未执行", "Not started", "未実行")
                ));
            }
        } else if stopped {
            let label = crate::console::tr(self.language(), "已停止", "Stopped", "停止しました");
            msg = format!("{label} · {msg}");
        }
        if let (Some(focus), Some(id)) = (result.collection, result.drop_target) {
            if completed > 0 {
                self.remember_collection(id, focus, cx);
                if !stopped && r.failed == 0 {
                    msg = self
                        .i18n
                        .format("FileMenuDoneFormat", &[&completed.to_string()]);
                }
            }
            self.set_toast(msg.clone(), cx);
        }
        self.rt.schedule.summary = Some(msg.clone());
        if let Some(id) = result.drop_target {
            cx.emit(Ev::OrganizerMessage(id, msg));
        } else {
            self.set_toast(msg, cx);
        }
        self.route(Req::RefreshTray);
        if quit {
            self.route(Req::QuitApp);
        }
        cx.notify();
    }

    pub(crate) fn suggest_desktop(dir: &Path) -> Vec<(&'static str, Vec<String>)> {
        let mut items = vec![];
        collect_auto_organize_candidates(dir, AutoOrganizeSource::Desktop, &mut items);
        let now = Utc::now();
        [
            "documents",
            "images",
            "media",
            "archives",
            "shortcuts",
            "installers",
        ]
        .into_iter()
        .filter_map(|preset| {
            let rule = AutoOrganizeRules::create_preset(preset, AutoOrganizeSource::Desktop);
            let names: Vec<_> = items
                .iter()
                .filter(|c| !c.is_directory && AutoOrganizeRules::matches_rule(&rule, c, now))
                .map(|c| c.full_path.clone())
                .collect();
            (!names.is_empty()).then_some((preset, names))
        })
        .collect()
    }

    pub(crate) fn accept_suggestions(
        &mut self,
        suggestions: Vec<(&str, &str, Vec<String>)>,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_can_organize()?;
        if !self.fresh_install() {
            return Err(self.i18n.get("AutoOrganizePreviewEmpty").to_string());
        }
        let mut chosen = HashSet::new();
        let mut drafts = Vec::new();
        for (preset, name, shown) in suggestions {
            let rule = AutoOrganizeRules::create_preset(preset, AutoOrganizeSource::Desktop);
            drafts.push(self.draft_organizer(
                CreateOrganizerSpec {
                    name: name.to_string(),
                    ..Default::default()
                },
                |o| o.auto_organize_rules.push(rule),
            )?);
            chosen.extend(shown.into_iter().map(|v| v.replace('/', "\\")));
        }
        self.start_creation(drafts, super::creation::FollowUp::Organize(chosen), cx)
            .map(|_| ())
    }

    pub(super) fn organize_chosen(
        &mut self,
        chosen: HashSet<String>,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        let plan = self
            .compute_auto_organize_plan()
            .into_iter()
            .filter(|item| chosen.contains(&item.source_path))
            .collect();
        self.execute_plan(plan, cx)
    }

    pub(crate) fn dismiss_suggestions(&mut self, cx: &mut Context<Self>) {
        self.state_load_status = StateLoadStatus::Loaded;
        self.mutate_state(cx, |_| {});
    }

    pub fn fresh_install(&self) -> bool {
        matches!(self.state_load_status, StateLoadStatus::FreshInstall)
            && self.state.organizers.is_empty()
            && !self.is_state_write_protected()
    }

    pub fn schedule_organizing(&mut self, id: Uuid, enabled: bool, cx: &mut Context<Self>) {
        self.mutate_state(cx, |s| {
            if enabled {
                s.extensions.scheduled_drawers.insert(id);
            } else {
                s.extensions.scheduled_drawers.remove(&id);
            }
        });
        self.rt.schedule.pending.clear();
    }

    pub(super) fn compute_auto_organize_plan(&self) -> Vec<AutoOrganizePlannedMove> {
        plan_for(&self.paths, &self.state)
    }

    pub fn tick_organizing(&mut self, cx: &mut Context<Self>) {
        if self.state.extensions.scheduled_drawers.is_empty()
            || self.rt.schedule.busy
            || self.rt.backup_busy
            || self.paths.is_test_mode
            || self.is_interaction_busy()
            || self.is_state_write_protected()
        {
            return;
        }
        let state = self.state.clone();
        let paths = self.paths.clone();
        self.rt.schedule.busy = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut items = vec![];
                    for item in plan_for(&paths, &state) {
                        if !state
                            .extensions
                            .scheduled_drawers
                            .contains(&item.target_organizer_id)
                        {
                            continue;
                        }
                        if let Ok(m) = fs::metadata(&item.source_path)
                            && m.is_file()
                            && let Ok(t) = m.modified()
                        {
                            items.push((item, m.len(), t));
                        }
                    }
                    (items, state)
                })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.rt.schedule.busy = false;
                let (items, old) = result;
                if ctrl.is_interaction_busy()
                    || ctrl.rt.backup_busy
                    || ctrl.state.organizers != old.organizers
                    || ctrl.state.extensions.scheduled_drawers != old.extensions.scheduled_drawers
                    || ctrl.state.extensions.custom_sources != old.extensions.custom_sources
                {
                    return;
                }
                let schedule = &mut ctrl.rt.schedule;
                let mut old = std::mem::take(&mut schedule.pending);
                let mut ready = Vec::new();
                let now = Instant::now();
                for (item, len, changed) in items {
                    let key = item.source_path.to_lowercase();
                    if schedule.ignored.contains(&key) {
                        continue;
                    }
                    let first = old
                        .remove(&key)
                        .filter(|&(id, n, t, _)| {
                            id == item.target_organizer_id && n == len && t == changed
                        })
                        .map_or(now, |v| v.3);
                    if now.duration_since(first) >= Duration::from_secs(30) {
                        ready.push(item);
                    } else {
                        schedule
                            .pending
                            .insert(key, (item.target_organizer_id, len, changed, first));
                    }
                }
                if !ready.is_empty() {
                    let _ = ctrl.execute_plan(ready, cx);
                }
            });
        })
        .detach();
    }
}

fn plan_for(paths: &AppPaths, state: &AppStateV2) -> Vec<AutoOrganizePlannedMove> {
    // A custom directory uses download semantics but is never persisted as a new
    // enum discriminant in the compatibility document.
    let downloads = (!paths.is_test_mode).then(dirs::download_dir).flatten();
    let mut by_source: BTreeMap<PathBuf, Vec<AutoOrganizeTarget>> = BTreeMap::new();
    for org in &state.organizers {
        if org.placement_mode == Pm::Station || !state.is_active_organizer(org.id) {
            continue;
        }
        let Ok(target) = paths.resolve_organizer_storage_path(org) else {
            continue;
        };
        for rule in org.auto_organize_rules.iter().filter(|r| r.enabled) {
            let src = if let Some(dir) = state.extensions.custom_sources.get(&org.id) {
                dir
            } else if rule.source == AutoOrganizeSource::Desktop {
                &paths.desktop_root
            } else if let Some(dir) = &downloads {
                dir
            } else {
                continue;
            };
            if !src.is_absolute() || paths_overlap(src, &target) {
                continue;
            }
            let list = by_source.entry(src.clone()).or_default();
            let mut rule = rule.clone();
            rule.source = if src == &paths.desktop_root {
                AutoOrganizeSource::Desktop
            } else {
                AutoOrganizeSource::Downloads
            };
            if let Some(t) = list.iter_mut().find(|t| t.organizer_id == org.id) {
                t.rules.push(rule);
            } else {
                list.push(AutoOrganizeTarget {
                    organizer_id: org.id,
                    organizer_name: org.name.clone(),
                    target_directory: path_str(&target),
                    rules: vec![rule],
                });
            }
        }
    }
    let mut plan = vec![];
    for (dir, targets) in by_source {
        let mut candidates = vec![];
        let src = if dir == paths.desktop_root {
            AutoOrganizeSource::Desktop
        } else {
            AutoOrganizeSource::Downloads
        };
        collect_auto_organize_candidates(&dir, src, &mut candidates);
        plan.extend(AutoOrganizeRules::evaluate_plan(
            &candidates,
            &targets,
            Utc::now(),
        ));
    }
    plan.retain(|pl| {
        if !pl.creates_shortcut {
            return true;
        }
        shortcut_destination(Path::new(&pl.source_path), Path::new(&pl.target_directory)).is_some()
    });
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::var_os("TUCKPANE_TEST_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(format!("organize-undo-{}", Uuid::new_v4()));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cancel_between_files_preserves_completed_undo_and_remaining_source() {
        let root = Fixture::new();
        let target = root.0.join("drawer");
        fs::create_dir(&target).unwrap();
        let make = |name: &str| {
            let src = root.0.join(name);
            fs::write(&src, b"new").unwrap();
            AutoOrganizePlannedMove {
                source_path: path_str(&src),
                target_organizer_id: Uuid::new_v4(),
                target_organizer_name: "drawer".into(),
                target_directory: path_str(&target),
                creates_shortcut: false,
            }
        };
        let plan = vec![make("a.txt"), make("b.txt")];
        let mut n = 0;
        let result = transfer_files(plan, || {
            n += 1;
            n > 1
        });
        assert_eq!(result.report.moved, 1);
        assert_eq!(result.report.failed, 0);
        assert_eq!(result.unstarted.len(), 1);
        assert!(root.0.join("b.txt").is_file());
        assert!(target.join("a.txt").is_file());
        assert!(result.done[0].1.undo().unwrap());
        assert!(root.0.join("a.txt").is_file());
        assert_eq!(fs::read_dir(target).unwrap().count(), 0);
    }

    #[test]
    fn references_keep_extension_and_respect_existing_legacy_links() {
        let tmp = Fixture::new();
        let target = tmp.0.join("drawer");
        fs::create_dir(&target).unwrap();
        let pdf = tmp.0.join("report.pdf");
        let doc = tmp.0.join("report.doc");
        fs::write(&pdf, b"pdf").unwrap();
        fs::write(&doc, b"doc").unwrap();
        let a = shortcut_destination(&pdf, &target).unwrap();
        let b = shortcut_destination(&doc, &target).unwrap();
        assert_ne!(a, b);
        let legacy = target.join("report.lnk");
        create_shortcut(&legacy, &pdf, None, None, None, 0).unwrap();
        let original = fs::read(&legacy).unwrap();
        assert!(shortcut_destination(&pdf, &target).is_none());
        assert_eq!(shortcut_destination(&doc, &target).unwrap(), b);
        publish_shortcut(&doc, &b).unwrap();
        assert!(shortcut_destination(&doc, &target).is_none());
        let link = fs::read(&b).unwrap();
        assert!(publish_shortcut(&pdf, &b).is_err());
        assert_eq!(fs::read(b).unwrap(), link);
        assert_eq!(fs::read(legacy).unwrap(), original);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 2);
    }
    #[test]
    fn undo_skips_same_name_replacements_even_with_identical_bytes() {
        let tmp = Fixture::new();
        let original = tmp.0.join("original.txt");
        for (name, shortcut) in [("doc.txt", false), ("doc.lnk", true)] {
            let target = tmp.0.join(name);
            let replacement = tmp.0.join("replacement");
            fs::write(&target, b"same bytes").unwrap();
            let change = RecordedChange::capture(&original, &target, shortcut);
            assert!(change.identity.is_some());
            fs::write(&replacement, b"same bytes").unwrap();
            fs::remove_file(&target).unwrap();
            fs::rename(replacement, &target).unwrap();
            assert!(!change.undo().unwrap());
            assert_eq!(fs::read(&target).unwrap(), b"same bytes");
            assert!(!original.exists());
        }
    }

    #[test]
    fn undo_never_overwrites_original_or_removes_an_edited_shortcut() {
        let tmp = Fixture::new();
        let original = tmp.0.join("original.txt");
        let target = tmp.0.join("target.txt");
        fs::write(&target, b"old").unwrap();
        let change = RecordedChange::capture(&original, &target, false);
        fs::write(&original, b"new").unwrap();
        assert!(!change.undo().unwrap());
        assert!(move_path_cross_volume(&target, &original).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"new");
        assert_eq!(fs::read(&target).unwrap(), b"old");
        fs::remove_file(&original).unwrap();
        assert!(change.undo().unwrap());
        assert_eq!(fs::read(&original).unwrap(), b"old");
        let link = tmp.0.join("shortcut.lnk");
        fs::write(&link, b"shortcut").unwrap();
        let change = RecordedChange::capture(&original, &link, true);
        fs::write(&link, b"edited shortcut").unwrap();
        assert!(!change.undo().unwrap());
        assert_eq!(fs::read(&link).unwrap(), b"edited shortcut");
        assert!(
            RecordedChange::capture(&original, &link, true)
                .undo()
                .unwrap()
        );
        assert!(!link.exists());
    }

    #[test]
    fn undo_directory_move_never_merges_existing_folders() {
        let root = Fixture::new();
        let (a, b) = (root.0.join("before"), root.0.join("after"));
        fs::create_dir(&a).unwrap();
        fs::write(a.join("kept.txt"), b"original").unwrap();
        move_path_cross_volume(&a, &b).unwrap();
        let change = RecordedChange::capture(&a, &b, false);
        fs::create_dir(&a).unwrap();
        assert!(!change.undo().unwrap());
        assert!(b.join("kept.txt").is_file());
        fs::remove_dir(&a).unwrap();
        assert!(change.undo().unwrap());
        assert_eq!(fs::read(a.join("kept.txt")).unwrap(), b"original");
    }

    #[test]
    fn failed_directory_rename_never_merges_or_deletes_either_tree() {
        let tmp = Fixture::new();
        let a = tmp.0.join("a");
        let b = tmp.0.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("same"), b"source").unwrap();
        fs::write(b.join("same"), b"existing").unwrap();
        assert!(move_path_cross_volume(&a, &b).is_err());
        assert_eq!(fs::read(a.join("same")).unwrap(), b"source");
        assert_eq!(fs::read(b.join("same")).unwrap(), b"existing");
    }
}
