use super::*;
mod drag;
mod rules;
mod shortcuts;
pub(crate) use rules::{ObservedMove, OrganizeDraft, OrganizePreview};
use rules::{Scope, scan};
use shortcuts::ShortcutIndex;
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

    pub(super) fn original_path(&self) -> &str {
        &self.entry.original_path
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

#[derive(Default)]
pub(super) struct Schedule {
    shortcuts: shortcuts::Targets,
    pending: HashMap<String, (ObservedMove, Instant)>,
    ignored: HashMap<String, FileIdentity>,
    revision: u64,
    busy: bool,
    transfer: Option<Arc<AtomicBool>>,
    quit_after_transfer: bool,
    summary: Option<String>,
}

impl Schedule {
    fn reset_drawer(&mut self, id: Uuid) {
        self.shortcuts.clear();
        self.revision = self.revision.wrapping_add(1);
        self.pending
            .retain(|_, (entry, _)| entry.plan.target_organizer_id != id);
    }

    // An undo or cancellation excludes this version of the file. A new
    // download under the same name is eligible after its own settling period.
    pub(super) fn ignore(&mut self, path: &str) {
        if let Ok(identity) = FileIdentity::read(Path::new(path)) {
            self.ignored
                .insert(normalize_lookup_key(Path::new(path)), identity);
        }
    }

    fn ready(&mut self, items: Vec<ObservedMove>, now: Instant) -> Vec<ObservedMove> {
        let mut old = std::mem::take(&mut self.pending);
        let mut ready = Vec::new();
        for item in items {
            let key = normalize_lookup_key(Path::new(&item.plan.source_path));
            if self.ignored.get(&key) == Some(&item.identity) {
                continue;
            }
            self.ignored.remove(&key);
            let first = old
                .remove(&key)
                .filter(|(prev, _)| *prev == item)
                .map_or(now, |(_, t)| t);
            if now.duration_since(first) >= Duration::from_secs(30) {
                ready.push(item);
            } else {
                self.pending.insert(key, (item, first));
            }
        }
        ready
    }
}

fn collect_auto_organize_candidates(
    dir: &Path,
    source: AutoOrganizeSource,
    out: &mut Vec<AutoOrganizeCandidate>,
) -> std::io::Result<()> {
    let entries = fs::read_dir(dir)?;
    for entry in entries.flatten() {
        use std::os::windows::fs::MetadataExt;
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let path = entry.path();
        let modified = meta
            .modified()
            .ok()
            .and_then(system_time_to_utc)
            .unwrap_or_else(Utc::now);
        out.push(AutoOrganizeCandidate {
            source,
            full_path: path_str(&path),
            file_name: entry.file_name().to_string_lossy().into_owned(),
            extension: dotted_ext(&path),
            is_directory: false,
            is_hidden_or_system: meta.file_attributes() & (0x2 | 0x4) != 0,
            is_reparse_point: meta.file_attributes() & 0x400 != 0,
            last_write_utc: modified,
        });
    }
    Ok(())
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
fn transfer_files(plan: Vec<ObservedMove>, mut cancelled: impl FnMut() -> bool) -> TransferResult {
    let mut out = TransferResult::default();
    let mut shortcuts = ShortcutIndex::default();
    let mut items = plan.into_iter();
    while let Some(ObservedMove { plan: pl, identity }) = items.next() {
        if cancelled() {
            out.unstarted.push(pl.source_path);
            out.unstarted.extend(items.map(|p| p.plan.source_path));
            break;
        }
        let src = Path::new(&pl.source_path);
        let dir = Path::new(&pl.target_directory);
        let Some(name) = src.file_name().and_then(|n| n.to_str()) else {
            out.report.failed += 1;
            continue;
        };
        if FileIdentity::read_for_organize(src).ok() != Some(identity)
            || !dir.is_dir()
            || unsafe_reparse(dir)
            || src.parent().is_none_or(unsafe_reparse)
            || (!pl.creates_shortcut && DropValidator::is_executable_extension(src))
        {
            out.report.failed += 1;
            continue;
        }
        let dst = if pl.creates_shortcut {
            let Some(dst) = shortcuts.destination(src, dir) else {
                continue;
            };
            let created = if path_ext(src).eq_ignore_ascii_case("lnk") {
                // Preserve existing arguments, working directory and custom icons.
                err_str(tuckpane_win32::organized_file::copy_file_without_replace(
                    src, &dst,
                ))
            } else {
                publish_shortcut(src, &dst)
            };
            if created.is_err() {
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

    fn execute_plan(&mut self, plan: Vec<ObservedMove>, cx: &mut Context<Self>) -> Res<()> {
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
        cx.emit(Ev::TransferChanged);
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
            for path in &result.unstarted {
                self.rt.schedule.ignore(path);
            }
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
        cx.emit(Ev::TransferChanged);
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
        let _ = collect_auto_organize_candidates(dir, AutoOrganizeSource::Desktop, &mut items);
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
        let plan = scan(&self.paths, &self.state, Scope::Initial)?
            .items
            .into_iter()
            .filter(|item| chosen.contains(&item.plan.source_path))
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

    pub fn tick_organizing(&mut self, cx: &mut Context<Self>) {
        if self.state.extensions.scheduled_drawers.is_empty()
            || self.rt.schedule.busy
            || self.rt.backup_busy
            || (self.paths.is_test_mode && std::env::var_os("TUCKDESK_PROBE_AUTO").is_none())
            || self.is_interaction_busy()
            || self.is_state_write_protected()
            || self.save_error().is_some()
        {
            return;
        }
        let state = self.state.clone();
        let paths = self.paths.clone();
        let revision = self.rt.schedule.revision;
        self.rt.schedule.busy = true;
        let mut links =
            ShortcutIndex::with_previous(std::mem::take(&mut self.rt.schedule.shortcuts));
        cx.spawn(async move |this, cx| {
            let (result, old, known) = cx
                .background_executor()
                .spawn(async move {
                    let result =
                        rules::scan_with_links(&paths, &state, Scope::Scheduled, &mut links);
                    (result, state, links.known)
                })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.rt.schedule.busy = false;
                if ctrl.is_interaction_busy()
                    || ctrl.rt.backup_busy
                    || ctrl.save_error().is_some()
                    || ctrl.rt.schedule.revision != revision
                    || ctrl.state.organizers != old.organizers
                    || ctrl.state.extensions.scheduled_drawers != old.extensions.scheduled_drawers
                    || ctrl.state.extensions.custom_sources != old.extensions.custom_sources
                    || ctrl.state.extensions.organize_transfers != old.extensions.organize_transfers
                {
                    return;
                }
                let Ok(preview) = result else {
                    return;
                };
                ctrl.rt.schedule.shortcuts = known;
                let ready = ctrl.rt.schedule.ready(preview.items, Instant::now());
                if !ready.is_empty() {
                    let _ = ctrl.execute_plan(ready, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct Fixture(pub(super) PathBuf);
    impl Fixture {
        pub(super) fn new() -> Self {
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
            ObservedMove::observe(AutoOrganizePlannedMove {
                source_path: path_str(&src),
                target_organizer_id: Uuid::new_v4(),
                target_organizer_name: "drawer".into(),
                target_directory: path_str(&target),
                creates_shortcut: false,
            })
            .unwrap()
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
        let a = ShortcutIndex::default().destination(&pdf, &target).unwrap();
        let b = ShortcutIndex::default().destination(&doc, &target).unwrap();
        assert_ne!(a, b);
        let legacy = target.join("report.lnk");
        create_shortcut(&legacy, &pdf, None, None, None, 0).unwrap();
        let original = fs::read(&legacy).unwrap();
        assert!(
            ShortcutIndex::default()
                .destination(&pdf, &target)
                .is_none()
        );
        assert_eq!(
            ShortcutIndex::default().destination(&doc, &target).unwrap(),
            b
        );
        publish_shortcut(&doc, &b).unwrap();
        assert!(
            ShortcutIndex::default()
                .destination(&doc, &target)
                .is_none()
        );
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
