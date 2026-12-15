//! End-to-end tests with a private desktop, downloads directory and drawers.
use super::super::tests::Fixture;
use super::*;
use std::os::windows::fs::OpenOptionsExt;

struct Desk {
    root: Fixture,
    paths: AppPaths,
    state: AppStateV2,
    id: Uuid,
    target: PathBuf,
    downloads: PathBuf,
    other: PathBuf,
}
impl Desk {
    fn new() -> Self {
        let root = Fixture::new();
        let paths = AppPaths::from_test_root(&root.0);
        paths.ensure_created().unwrap();
        let downloads = root.0.join("Downloads");
        let other = root.0.join("工作 资料");
        let target = paths.windows_root().join("文档");
        for p in [&paths.desktop_root, &downloads, &other, &target] {
            fs::create_dir_all(p).unwrap();
        }
        let id = Uuid::new_v4();
        let mut state = AppStateV2::default();
        state.organizers.push(OrgDef {
            id,
            name: "文档".into(),
            storage_relative_path: r"Windows\文档".into(),
            ..Default::default()
        });
        Self {
            root,
            paths,
            state,
            id,
            target,
            downloads,
            other,
        }
    }
    fn draft(&self, source: Source, custom: Option<&Path>, moving: bool) -> OrganizeDraft {
        OrganizeDraft {
            drawer: self.id,
            source,
            custom: custom.map(Path::to_owned),
            extensions: ".PDF, .exe".into(),
            patterns: String::new(),
            move_originals: moving,
        }
    }
    fn job(&self, draft: &OrganizeDraft) -> DraftScan {
        DraftScan {
            paths: self.paths.clone(),
            state: self.state.clone(),
            draft: draft.clone(),
        }
    }
    fn save(&mut self, draft: &OrganizeDraft, enabled: bool) {
        let src = draft
            .validate(&self.paths, &self.state, AppLanguage::ChineseSimplified)
            .unwrap();
        draft.apply(&mut self.state, src, enabled);
    }
    fn scheduled(&self) -> Vec<ObservedMove> {
        scan(&self.paths, &self.state, Scope::Scheduled)
            .unwrap()
            .items
    }
}

#[test]
fn desktop_downloads_and_custom_round_trip_real_moves_links_and_undo() {
    for kind in 0..3 {
        for moving in [false, true] {
            let mut d = Desk::new();
            let dir = match kind {
                0 => &d.paths.desktop_root,
                1 => &d.downloads,
                _ => &d.other,
            }
            .clone();
            let draft = d.draft(
                if kind == 0 {
                    Source::Desktop
                } else {
                    Source::Downloads
                },
                (kind == 2).then_some(&dir),
                moving,
            );
            let file = dir.join("项目 A.PDF");
            let app = dir.join("setup.exe");
            fs::write(&file, b"document bytes").unwrap();
            fs::write(&app, b"inert test fixture").unwrap();
            let preview = d.job(&draft).run().unwrap();
            assert_eq!(preview.items.len(), 2);
            assert!(d.scheduled().is_empty());
            assert_eq!(fs::read_dir(&d.target).unwrap().count(), 0);
            d.save(&draft, true);
            let store = StateStore::new(d.paths.clone());
            store.save(&d.state).unwrap();
            d.state = StateStore::new(d.paths.clone()).load().unwrap();
            assert_eq!(OrganizeDraft::load(&d.paths, &d.state, d.id), draft);
            let scheduled = d.scheduled();
            assert_eq!(preview.items, scheduled);
            let result = transfer_files(scheduled, || false);
            assert_eq!(result.report.failed, 0);
            assert_eq!(result.report.moved, usize::from(moving));
            assert_eq!(result.report.shortcuts, if moving { 1 } else { 2 });
            assert_eq!(result.done.len(), 2);
            let doc = d.target.join("项目 A.PDF");
            let link = d.target.join("项目 A.PDF.lnk");
            assert_eq!(doc.is_file(), moving);
            assert_eq!(file.is_file(), !moving);
            assert_eq!(link.is_file(), !moving);
            if moving {
                assert_eq!(fs::read(&doc).unwrap(), b"document bytes");
            } else {
                assert_eq!(
                    PathBuf::from(inspect_link(&link).unwrap().expanded_target_path),
                    file
                );
            }
            assert_eq!(
                PathBuf::from(
                    inspect_link(&d.target.join("setup.exe.lnk"))
                        .unwrap()
                        .expanded_target_path
                ),
                app
            );
            assert!(app.is_file());
            assert!(
                d.scheduled().is_empty(),
                "a second scan must not duplicate a shortcut"
            );
            for (_, change) in result.done {
                assert!(change.undo().unwrap());
            }
            assert_eq!(fs::read(&file).unwrap(), b"document bytes");
            assert_eq!(fs::read(&app).unwrap(), b"inert test fixture");
            assert_eq!(fs::read_dir(&d.target).unwrap().count(), 0);
        }
    }
}

#[test]
fn unsaved_preview_respects_current_source_drawer_and_excluded_items() {
    let mut d = Desk::new();
    let desktop = d.draft(Source::Desktop, None, true);
    d.save(&desktop, false);
    fs::write(d.paths.desktop_root.join("old.pdf"), b"unchanged").unwrap();
    let saved = d.state.clone();
    let mut draft = d.draft(Source::Downloads, Some(&d.other), true);
    draft.extensions.clear();
    draft.patterns = "发票*.txt".into();
    for name in ["发票 1.txt", "发票 2.txt", "leave.txt", "old.pdf"] {
        fs::write(d.other.join(name), b"file").unwrap();
    }
    let mut preview = d.job(&draft).run().unwrap().items;
    assert_eq!(preview.len(), 2);
    assert_eq!(d.state, saved);
    preview.pop();
    fs::write(d.other.join("发票 3.txt"), b"new arrival").unwrap();
    let approved = d.job(&draft).revalidate(preview).unwrap();
    let r = transfer_files(approved, || false);
    assert_eq!(r.report.moved, 1);
    assert!(d.target.join("发票 1.txt").is_file());
    assert!(d.paths.desktop_root.join("old.pdf").is_file());
    for name in ["发票 2.txt", "发票 3.txt", "leave.txt", "old.pdf"] {
        assert!(d.other.join(name).is_file());
    }
    assert_eq!(d.state, saved);
}

#[test]
fn only_scheduled_drawers_compete_and_aliases_cannot_bypass_conflicts() {
    let mut d = Desk::new();
    let original = d.draft(Source::Downloads, None, true);
    d.save(&original, true);
    let mut second = original.clone();
    second.drawer = Uuid::new_v4();
    second.custom = Some(d.root.0.join("downloads"));
    second.move_originals = false;
    fs::create_dir(d.paths.windows_root().join("Other")).unwrap();
    d.state.organizers.push(OrgDef {
        id: second.drawer,
        name: "Other".into(),
        storage_relative_path: r"Windows\Other".into(),
        ..Default::default()
    });
    d.save(&second, false);
    fs::write(d.downloads.join("proposal.pdf"), b"unchanged").unwrap();
    let selected = d.scheduled();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].plan.target_organizer_id, d.id);
    d.save(&second, true);
    assert!(d.scheduled().is_empty());
    assert_eq!(d.job(&original).run().unwrap().conflicts, 1);
    assert!(d.downloads.join("proposal.pdf").is_file());
    second.extensions = ".jpg".into();
    d.save(&second, true);
    fs::write(d.downloads.join("photo.jpg"), b"image").unwrap();
    let manual = d.job(&original).run().unwrap();
    assert_eq!(manual.items.len(), 1);
    assert_eq!(manual.items[0].plan.target_organizer_id, d.id);
    assert_eq!(d.scheduled().len(), 2);
}

#[test]
fn a_different_source_never_inherits_move_consent() {
    let mut d = Desk::new();
    let draft = d.draft(Source::Downloads, Some(&d.other), true);
    d.save(&draft, true);
    d.state
        .extensions
        .custom_sources
        .insert(d.id, d.downloads.clone());
    assert!(!OrganizeDraft::load(&d.paths, &d.state, d.id).move_originals);
    fs::write(d.downloads.join("safe.pdf"), b"safe").unwrap();
    assert!(d.scheduled()[0].plan.creates_shortcut);
    d.state.extensions.organize_transfers.clear();
    assert!(d.scheduled()[0].plan.creates_shortcut);
    let desktop = d.draft(Source::Desktop, None, true);
    d.save(&desktop, false);
    assert!(d.scheduled().is_empty());
    assert!(!d.state.extensions.custom_sources.contains_key(&d.id));
}

#[test]
fn stable_timer_resets_on_edits_and_replacement_with_identical_size_and_timestamp() {
    let mut d = Desk::new();
    let draft = d.draft(Source::Downloads, None, true);
    d.save(&draft, true);
    let src = d.downloads.join("transfer.pdf");
    fs::write(&src, b"v1").unwrap();
    let mut schedule = Schedule::default();
    let now = Instant::now();
    let time = |seconds| now + Duration::from_secs(seconds);
    assert!(schedule.ready(d.scheduled(), time(0)).is_empty());
    assert!(schedule.ready(d.scheduled(), time(29)).is_empty());
    fs::write(&src, b"v2-longer").unwrap();
    let old = d.scheduled();
    assert!(schedule.ready(old.clone(), time(30)).is_empty());
    let modified = src.metadata().unwrap().modified().unwrap();
    let replaced = d.other.join("replaced.pdf");
    fs::rename(&src, &replaced).unwrap();
    fs::write(&src, b"v3-longer").unwrap();
    fs::File::options()
        .write(true)
        .open(&src)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(src.metadata().unwrap().modified().unwrap(), modified);
    assert!(d.job(&draft).revalidate(old.clone()).is_err());
    assert_eq!(transfer_files(old, || false).report.failed, 1);
    assert!(schedule.ready(d.scheduled(), time(60)).is_empty());
    assert!(schedule.ready(d.scheduled(), time(89)).is_empty());
    let batch = schedule.ready(d.scheduled(), time(90));
    assert_eq!(batch.len(), 1);
    let result = transfer_files(batch, || false);
    assert_eq!(
        fs::read(d.target.join("transfer.pdf")).unwrap(),
        b"v3-longer"
    );
    assert!(result.done[0].1.undo().unwrap());
    schedule.ignore(&path_str(&src));
    assert!(schedule.ready(d.scheduled(), time(120)).is_empty());
    assert!(schedule.ready(d.scheduled(), time(180)).is_empty());
    fs::write(&src, b"later content").unwrap();
    assert!(schedule.ready(d.scheduled(), time(190)).is_empty());
    assert_eq!(schedule.ready(d.scheduled(), time(220)).len(), 1);
}

#[test]
fn automatic_shortcuts_distinguish_two_sources_with_the_same_name() {
    let mut d = Desk::new();
    let name = "采购清单.pdf";
    let prior = d.other.join(name);
    let file = d.downloads.join(name);
    fs::write(&prior, b"other").unwrap();
    fs::write(&file, b"download").unwrap();
    let link = d.target.join(format!("{name}.lnk"));
    publish_shortcut(&prior, &link).unwrap();
    let original = fs::read(&link).unwrap();
    let draft = d.draft(Source::Downloads, None, false);
    d.save(&draft, true);
    let preview = d.job(&draft).run().unwrap();
    assert_eq!(preview.items.len(), 1);
    let added = transfer_files(d.scheduled(), || false);
    assert_eq!(added.report.shortcuts, 1);
    let second = d.target.join(format!("{name} (2).lnk"));
    let pointed_to = PathBuf::from(inspect_link(&second).unwrap().expanded_target_path);
    assert_eq!(
        pointed_to.canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
    assert_eq!(fs::read(&link).unwrap(), original);
    assert!(d.scheduled().is_empty());
    fs::rename(&link, d.target.join("归档.lnk")).unwrap();
    assert!(
        d.scheduled().is_empty(),
        "a free name must not duplicate an existing reference"
    );
    assert!(added.done[0].1.undo().unwrap());
    assert!(!second.exists());
    assert_eq!(d.scheduled().len(), 1);
    assert_eq!(fs::read(file).unwrap(), b"download");
    assert_eq!(fs::read(prior).unwrap(), b"other");
}

#[test]
fn references_to_existing_shortcuts_are_idempotent_on_cold_and_cached_scans() {
    let mut d = Desk::new();
    let target = d.other.join("工作.txt");
    fs::write(&target, b"contents").unwrap();
    let source = d.downloads.join("工作.lnk");
    create_shortcut(&source, &target, Some("--document"), None, None, 0).unwrap();
    let existing = d.target.join("工作.lnk");
    create_shortcut(&existing, &target, Some("--different"), None, None, 0).unwrap();
    let original = fs::read(&existing).unwrap();
    let mut draft = d.draft(Source::Downloads, None, false);
    draft.extensions = ".lnk".into();
    d.save(&draft, true);
    let batch = transfer_files(d.scheduled(), || false);
    assert_eq!(batch.report.shortcuts, 1);
    assert_eq!(fs::read(&existing).unwrap(), original);
    assert_eq!(
        fs::read(d.target.join("工作 (2).lnk")).unwrap(),
        fs::read(&source).unwrap()
    );
    let mut cache = ShortcutIndex::default();
    for _ in 0..2 {
        let preview = scan_with_links(&d.paths, &d.state, Scope::Scheduled, &mut cache).unwrap();
        assert!(
            preview.items.is_empty(),
            "referencing a Shell shortcut should settle"
        );
        cache = ShortcutIndex::with_previous(cache.known);
    }
    assert!(batch.done[0].1.undo().unwrap());
    let preview = scan_with_links(&d.paths, &d.state, Scope::Scheduled, &mut cache).unwrap();
    assert_eq!(preview.items.len(), 1);
    assert!(source.is_file());
    assert_eq!(fs::read(target).unwrap(), b"contents");
}

#[test]
fn protected_items_and_locked_downloads_never_move_and_collisions_keep_both_copies() {
    let d = Desk::new();
    let mut draft = d.draft(Source::Downloads, None, true);
    draft.patterns = "*".into();
    for name in [
        "~$report.doc",
        "desktop.ini",
        "Thumbs.db",
        "a.TMP",
        "file.part",
        "file.PARTIAL",
        "file.crdownload",
        "file.opdownload",
        "file.download",
        "file.temp",
        ".tuckdesk-private.lnk",
        ".glassfolder-staging-123",
        "locked.bin",
        "real.txt",
    ] {
        fs::write(d.downloads.join(name), b"new").unwrap();
    }
    fs::create_dir(d.downloads.join("folder.pdf")).unwrap();
    fs::write(d.downloads.join("folder.pdf/nested.txt"), b"nested").unwrap();
    for (name, mask) in [("hidden.pdf", 2), ("system.pdf", 4)] {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .attributes(mask)
            .open(d.downloads.join(name))
            .unwrap();
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(d.downloads.join("locked.bin"))
        .unwrap();
    fs::write(d.target.join("real.txt"), b"old").unwrap();
    let preview = d.job(&draft).run().unwrap();
    assert_eq!(
        preview
            .items
            .iter()
            .map(|m| fname(Path::new(&m.plan.source_path)))
            .collect::<Vec<_>>(),
        ["real.txt"]
    );
    assert_eq!(preview.unavailable, 1);
    let r = transfer_files(preview.items, || false);
    assert_eq!(r.report.moved, 1);
    assert_eq!(fs::read(d.target.join("real.txt")).unwrap(), b"old");
    assert_eq!(fs::read(d.target.join("real (2).txt")).unwrap(), b"new");
    assert!(r.done[0].1.undo().unwrap());
    assert!(d.downloads.join("folder.pdf/nested.txt").is_file());
    drop(lock);
    assert_eq!(d.job(&draft).run().unwrap().items.len(), 2);
}

#[test]
fn unavailable_overlapping_and_out_of_sandbox_directories_fail_closed() {
    let d = Desk::new();
    for bad in [
        d.target.clone(),
        d.paths.windows_root(),
        d.target.join("nested"),
        d.root.0.join("absent"),
        d.paths.local_root.clone(),
        std::env::temp_dir(),
    ] {
        assert!(
            d.job(&d.draft(Source::Downloads, Some(&bad), true))
                .run()
                .is_err()
        );
    }
    let mut draft = d.draft(Source::Desktop, None, true);
    draft.extensions.clear();
    assert!(d.job(&draft).run().is_err());
    let mut missing = d.job(&d.draft(Source::Desktop, None, true));
    missing.state.organizers.clear();
    assert!(missing.run().is_err());
    let mut station = d.job(&d.draft(Source::Desktop, None, true));
    station.state.organizers[0].placement_mode = Pm::Station;
    assert!(station.run().is_err());
}

#[test]
fn disabling_or_changing_a_rule_discards_pending_approval() {
    let mut d = Desk::new();
    let mut draft = d.draft(Source::Downloads, None, false);
    fs::write(d.downloads.join("pending.pdf"), b"untouched").unwrap();
    d.save(&draft, true);
    let mut scheduler = Schedule::default();
    let now = Instant::now();
    assert!(scheduler.ready(d.scheduled(), now).is_empty());
    draft.move_originals = true;
    d.save(&draft, true);
    assert!(
        scheduler
            .ready(d.scheduled(), now + Duration::from_secs(32))
            .is_empty()
    );
    scheduler.reset_drawer(d.id);
    d.save(&draft, false);
    assert!(d.scheduled().is_empty());
    d.save(&draft, true);
    assert!(
        scheduler
            .ready(d.scheduled(), now + Duration::from_secs(90))
            .is_empty()
    );
    let ready = scheduler.ready(d.scheduled(), now + Duration::from_secs(120));
    assert_eq!(ready.len(), 1);
    assert!(!ready[0].plan.creates_shortcut);
}

#[test]
fn without_explicit_permission_legacy_custom_and_download_rules_only_reference_files() {
    let mut d = Desk::new();
    let mut rule = AutoOrganizeRules::create_preset("documents", Source::Downloads);
    rule.min_age_days = 2;
    let id = rule.id;
    let second = AutoOrganizeRules::create_preset("images", Source::Downloads);
    d.state.organizers[0].auto_organize_rules = vec![rule, second.clone()];
    d.state
        .extensions
        .custom_sources
        .insert(d.id, d.other.clone());
    let draft = OrganizeDraft::load(&d.paths, &d.state, d.id);
    assert!(!draft.move_originals);
    d.save(&draft, true);
    let rules = &d.state.organizers[0].auto_organize_rules;
    assert_eq!(rules[0].min_age_days, 2);
    assert_eq!(rules[0].id, id);
    assert_eq!(rules[1], second);
    fs::write(d.other.join("too-new.pdf"), b"young").unwrap();
    fs::write(d.other.join("image.jpg"), b"image").unwrap();
    let plan = d.scheduled();
    assert_eq!(plan.len(), 1);
    assert!(plan[0].plan.creates_shortcut);
    assert!(plan[0].plan.source_path.ends_with("image.jpg"));
}

#[test]
fn mapped_drawers_cannot_feed_back_into_each_other() {
    let mut d = Desk::new();
    d.state.organizers[0].storage_absolute_path = Some(path_str(&d.other));
    let forward = d.draft(Source::Downloads, None, true);
    d.save(&forward, true);
    let mut back = d.draft(Source::Downloads, Some(&d.other), true);
    back.drawer = Uuid::new_v4();
    d.state.organizers.push(OrgDef {
        id: back.drawer,
        storage_absolute_path: Some(path_str(&d.downloads)),
        ..Default::default()
    });
    assert!(d.job(&back).run().is_err());
    back.apply(&mut d.state, d.other.clone(), true);
    fs::write(d.other.join("loop.pdf"), b"keep").unwrap();
    fs::write(d.downloads.join("loop.pdf"), b"keep").unwrap();
    assert!(d.scheduled().is_empty());
}
