//! Contract tests for `tuckpane-core` C# fixtures, i18n, layout, and engines.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, TimeZone, Utc};
use uuid::Uuid;

use tuckpane_core::{documents::*, engine::*, grid::*, i18n::*, layout::*, models::*};
use {
    AppLanguage as Lang, AutoOrganizeCandidate as AOC, AutoOrganizeRules as AOR,
    AutoOrganizeSource as AOS, CanvasResizeEdge as CRE, CompactPlacementMath as CPM,
    CrossWindowDragMath as CWDM, DesktopUpdateMatchKind as DMK, DesktopUpdateMatchRules as DMR,
    DropValidator as DV, FreeGridReorderEngine as FGRE, FreeGridSlotMap as FGSM,
    GlobalHotkeyDefinitions as GHD, LayoutSnapshotMath as LSM, MarqueeSelectionMath as MSM,
    OrganizerDockEdge as DE, OrganizerExpansionMode as EM, OrganizerLimits as Lim,
    OrganizerMenuVisibility as OMV, OrganizerPlacementMode as PM, OrganizerSearchEntry as OSE,
    PortableNoteDocument as PND, PortableTodoDocument as PTD, WidgetItemKind as WIK,
    WindowAlignmentInsets as WAI,
};

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("tp-c-{tag}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
    fn j(&self, sub: &str) -> PathBuf {
        self.0.join(sub)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn r(l: i32, t: i32, ri: i32, b: i32) -> RectPx {
    RectPx::new(l, t, ri, b)
}
fn xywh(x: i32, y: i32, w: i32, h: i32) -> RectPx {
    RectPx::from_xywh(x, y, w, h)
}
fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}
fn org(name: &str) -> OrganizerDefinition {
    OrganizerDefinition {
        id: Uuid::new_v4(),
        name: name.into(),
        ..Default::default()
    }
}
fn disp(dev: &str, l: i32, w: i32, h: i32, wh: i32, sc: f64, p: bool) -> DisplayInfo {
    DisplayInfo::new(dev, xywh(l, 0, w, h), xywh(l, 0, w, wh), sc, p)
}
fn ss(s: &str) -> Vec<String> {
    s.split(',').map(Into::into).collect()
}

#[test]
fn schema16_csharp_fixture_migrations_paths_menu_and_hotkeys() {
    let t = Tmp::new("s16");
    let paths = AppPaths::from_test_root(&t.0);
    let sp = paths.state_path();
    let raw = r#"{"SchemaVersion":16,"GlobalSettings":{"Language":0,"PerformanceProfile":2,"CompactVisualStyle":2,"SolidColorMode":false,"ThemeColorArgb":2864071167,"ThemeTransparency":0.42,"ThemeBlurStrength":0.65,"SolidThemeOpacity":1.0,"FreeGridPlacementEnabled":true,"FreeGridPreferDirectSwap":false,"QuickHideHotkey":1,"SearchHotkey":2,"PeekHotkey":1},"Organizers":[{"Id":"11111111-1111-1111-1111-111111111111","Name":"AI 工具","PlacementMode":0,"ExpansionMode":1,"ExpandedContentMode":0,"Layout":{"Mode":0,"Rows":8,"Columns":8},"ItemOrder":["a.lnk","b.lnk"],"ItemSlots":{"a.lnk":0,"b.lnk":63},"AutoOrganizeRules":[{"Id":"33333333-3333-3333-3333-333333333333","Enabled":true,"Source":0,"Extensions":".pdf, .md","NamePatterns":"Report*","MinAgeDays":3}]},{"Id":"22222222-2222-2222-2222-222222222222","Name":"子收纳","PlacementMode":0,"ContainerStationId":"11111111-1111-1111-1111-111111111111","ExpansionMode":1,"Layout":{"Mode":0,"Rows":3,"Columns":3}},{"Id":"44444444-4444-4444-4444-444444444444","Name":"底部程序坞","PlacementMode":3,"DockOrientation":1,"DockEdge":3,"Layout":{"Mode":0,"Rows":1,"Columns":6}}]}"#;
    fs::create_dir_all(sp.parent().unwrap()).unwrap();
    fs::write(&sp, raw).unwrap();
    let store = StateStore::new(paths);
    let mut ld = store.load().unwrap();
    let gs = &ld.global_settings;
    assert!(ld.schema_version == 16 && gs.language == Lang::ChineseSimplified);
    assert!(gs.performance_profile == PerformanceProfile::HighPerformance);
    assert!(gs.compact_visual_style == CompactVisualStyle::FluentFolder);
    let pid = Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap();
    let cid = Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap();
    let par = ld.organizers.iter().find(|o| o.id == pid).unwrap();
    let ch = ld.organizers.iter().find(|o| o.id == cid).unwrap();
    assert!(par.layout.rows == 8 && par.item_slots.get("b.lnk") == Some(&63));
    assert!(ch.container_organizer_id == Some(pid) && ch.expansion_mode == EM::Collapsible);
    ld.global_settings.free_grid_prefer_direct_swap = true;
    store.save(&ld).unwrap();
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&sp).unwrap()).unwrap();
    assert!(v["SchemaVersion"] == 16 && v["GlobalSettings"]["FreeGridPreferDirectSwap"] == true);

    let t2 = Tmp::new("mig");
    let p2 = AppPaths::from_test_root(&t2.0);
    fs::create_dir_all(&p2.local_root).unwrap();
    let v15 = r#"{"SchemaVersion":15,"GlobalSettings":{"ThemeColorArgb":4280391411,"ThemeTransparency":0.55,"ThemeBlurStrength":0.70,"SolidColorMode":true,"SolidThemeOpacity":0.90},"Organizers":[]}"#;
    fs::write(p2.state_path(), v15).unwrap();
    let m1 = StateStore::new(p2).load().unwrap();
    let ot = m1.global_settings.get_theme(ThemeTarget::Organizer);
    assert!(m1.schema_version == 16 && m1.global_settings.get_theme(ThemeTarget::Station) == ot);
    assert!(m1.global_settings.get_theme(ThemeTarget::Dock) == ot);

    let t3 = Tmp::new("paths");
    let (up, la) = (t3.j("Profile"), t3.j("LocalAppData"));
    let (desk, lu, ll) = (
        up.join("Desktop"),
        up.join("GlassFolder"),
        la.join("GlassFolder"),
    );
    for d in [&desk, &lu, &ll] {
        fs::create_dir_all(d).unwrap();
    }
    let leg = AppPaths::select_roots(&up, &la, desk.clone(), false);
    assert!(leg.user_root == lu && leg.local_root == ll);
    let mu = up.join("TuckPane");
    fs::create_dir_all(&mu).unwrap();
    assert!(AppPaths::select_roots(&up, &la, desk, false).user_root == mu);
    let iso = AppPaths::from_test_root(&t.0);
    iso.ensure_created().unwrap();
    assert!(
        iso.validate_custom_storage_path(Path::new(r"C:\"), &[])
            .is_err()
            && iso
                .validate_custom_storage_path(&iso.desktop_root, &[])
                .is_err()
    );

    const {
        assert!(Lim::MAXIMUM_STATIONS == 4 && Lim::MAXIMUM_LAYOUT_DIMENSION == 8);
        assert!(Lim::MINIMUM_GRID_ROWS == 1 && Lim::MINIMUM_GRID_COLUMNS == 2);
    }
    let keys = OMV::ACTIONS;
    assert!(keys.len() == 19 && keys.iter().copied().collect::<HashSet<_>>().len() == 19);
    for lang in [Lang::ChineseSimplified, Lang::English, Lang::Japanese] {
        assert!(keys.iter().all(|&k| locale_table(lang).contains_key(k)));
    }
    let gs = GlobalSettings::default();
    assert!(
        OMV::is_visible(&gs, "ContextCompactGridGaps", PM::Floating)
            && !OMV::is_visible(&gs, "ContextCompactGridGaps", PM::Dock)
            && !OMV::is_visible(&gs, "ContextRename", PM::Station)
            && OMV::show_separator(&OMV::visible_actions(&gs, PM::Floating))
    );
    let h = GHD::resolve_quick_hide(QuickHideHotkeyPreset::CtrlAltSpace);
    let s = GHD::resolve_search(SearchHotkeyPreset::CtrlAltSpace);
    let p = GHD::resolve_peek(PeekHotkeyPreset::CtrlAltP);
    assert!(GHD::conflicts_with_any(s, &[h, p]) && !GHD::conflicts_with_any(p, &[h, s]));
}

#[test]
fn snapshots_ledger_portable_docs_and_i18n() {
    let d1 = disp(r"\\.\DISPLAY1", 0, 2560, 1600, 1528, 1.5, true);
    let single = [d1];
    let t = Tmp::new("snap");
    let store = LayoutSnapshotStore::new(t.j("snap.json"));
    let mut o = org("右侧");
    o.position = Some(WidgetPosition {
        monitor_device: r"\\.\DISPLAY1".into(),
        x_dip: 1617.3,
        y_dip: 120.0,
        saved_work_area_width_dip: 1706.7,
        saved_work_area_height_dip: 1018.7,
    });
    let saved = store
        .save_snapshot("单屏", true, &single, std::slice::from_ref(&o))
        .unwrap();
    o.position.as_mut().unwrap().x_dip = 800.0;
    let found = store.find_auto_snapshot(&single).unwrap();
    assert_eq!(LSM::apply_snapshot(&found, std::slice::from_mut(&mut o)), 1);
    assert!((o.position.as_ref().unwrap().x_dip - 1617.3).abs() < 0.01);
    let ep = t.j("exp.json");
    store.export_to_file(&ep).unwrap();
    let imp = LayoutSnapshotStore::new(t.j("s2.json"))
        .import_from_file(&ep)
        .unwrap();
    assert!(imp == 1 && store.delete_snapshot(saved.id).unwrap());

    let (lp, oid, t0) = (t.j("origins.json"), Uuid::new_v4(), utc(2026, 11, 20, 12));
    let mut lg = DesktopOriginLedger::new(&lp);
    for i in 0..520 {
        let (p, n) = (format!(r"C:\Desk\Item{i}.lnk"), format!("Item{i}.lnk"));
        lg.record_moved_from_desktop(&p, oid, &n, false, None, t0 + Duration::seconds(i));
    }
    assert_eq!(
        DesktopOriginLedger::new(&lp).snapshot().len(),
        DesktopOriginLedger::MAX_RECORDS
    );

    let fx = r#"{"format":"TuckPane.Note","version":1,"theme":6,"fontSize":17,"showRuledLines":true,"placement":null,"html":"<div>hi</div><img src=\"data:image/png;base64,AA==\">"}"#;
    let p = PND::from_json_str(fx).unwrap();
    let rt = PND::from_json_str(&p.to_json_string().unwrap()).unwrap();
    assert!(p.theme == NoteTheme::WheatPaper && p == rt);
    let no_pl = r#"{"format":"TuckPane.Note","version":1,"theme":0,"fontSize":15,"showRuledLines":true,"html":""}"#;
    assert!(PND::from_json_str(no_pl).is_err());
    let css = r#"<div><img src="data:image/png;base64,AA==" style="; ; bogus; width: 320px; ; height: 180px;"></div>"#;
    let cdoc = NoteDoc::from_html(css);
    let ok_img = matches!(&cdoc.blocks[0], NoteBlock::Paragraph(ins) if matches!(&ins[0], NoteInline::Image(im) if im.width_px == Some(320) && im.height_px == Some(180)));
    assert!(ok_img);
    let m = InlineImage::compute_ruled_margin_bottom_dip(100.0, 15.0, 1.5, true);
    let lh = ((15.0_f64 * 1.8) * 1.5).round() / 1.5;
    assert!(((106.0 + m) / lh - ((106.0 + m) / lh).round()).abs() < 0.02);

    let mut todo = PTD::new(NoteTheme::RainBlue);
    let id1 = TodoRules::add(&mut todo, "  Ship\nRust ").unwrap().id;
    let id2 = TodoRules::add(&mut todo, "Tests").unwrap().id;
    assert!(todo.tasks[0].text == "Ship Rust" && TodoRules::move_task(&mut todo, id2, 0));
    let t1 = todo.tasks.iter_mut().find(|x| x.id == id1).unwrap();
    TodoRules::set_done(t1, true, t0);
    let mid = TodoRules::get_opacity(t1, t0 + Duration::milliseconds(2870));
    assert!(
        mid > 0.0
            && mid < 1.0
            && TodoRules::get_opacity(t1, t0 + Duration::milliseconds(3000)) == 0.0
    );
    assert_eq!(
        TodoRules::remove_expired(&mut todo, t0 + Duration::milliseconds(3001)),
        1
    );
    let bad_tz = r#"{"format":"TuckPane.Todo","version":1,"theme":0,"fontSize":14,"placement":null,"tasks":[{"id":"11111111-1111-1111-1111-111111111111","text":"A","done":true,"completedAtUtc":"2026-11-20T18:00:00+08:00"}]}"#;
    assert!(PTD::from_json_str(bad_tz).is_err());

    let n0 = PND::new(NoteTheme::SunYellow);
    let p1 = DocumentStore::create_note(&t.0, "Sprint", &n0).unwrap();
    let p2 = DocumentStore::create_note(&t.0, "Sprint", &n0).unwrap();
    assert!(p1 != p2 && p2.file_name().unwrap().to_string_lossy().contains("(2)"));
    let (zh, en, ja) = (
        locale_table(Lang::ChineseSimplified),
        locale_table(Lang::English),
        locale_table(Lang::Japanese),
    );
    let zk: HashSet<_> = zh.keys().collect();
    assert_eq!(zh.len(), I18n::EXPECTED_KEY_COUNT);
    assert_eq!(zk, en.keys().collect());
    assert_eq!(zk, ja.keys().collect());
    for table in [zh, en, ja] {
        for key in ["DrawerEmptyHint", "DrawerAddFiles"] {
            assert!(!table[key].trim().is_empty());
        }
    }
    let fmt = I18n::new(Lang::English).format("DragBadgeMoveToOrganizerFormat", &["T"]);
    assert!(fmt.contains('T'));
}

#[test]
fn grid_dock_layout_placement_and_engines() {
    let mut eng = FGRE::new(vec![0, 1], 0, true, 12, None);
    let c1 = FGSM::slot_center(1, 6, 100.0, 100.0, 10.0);
    let st = |e: &mut FGRE, p, ms| e.update_from_pointer(p, 100.0, 100.0, 10.0, 6, 2, ms, false);
    assert!(!st(&mut eng, c1, 16.0) && (0..6).any(|_| st(&mut eng, c1, 16.0)));
    assert_eq!(
        FGSM::point_to_slot(PointDip::new(550.0, 440.0), 100.0, 100.0, 10.0, 6, 5),
        29
    );

    let ord = ss("a,b,c,d");
    let mut sel = ItemSelectionModel::default();
    sel.handle_click(&ord, 1, false, false);
    sel.handle_click(&ord, 3, false, true);
    sel.handle_click(&ord, 2, true, false);
    assert_eq!(sel.ordered_selection(&ord), vec!["b", "d"]);
    let mq = MSM::normalize_rect(PointPx::new(100, 40), PointPx::new(20, 10));
    assert!(MSM::intersects(mq, r(0, 0, 50, 50)) && !MSM::intersects(mq, r(200, 200, 250, 250)));

    let g = DockLayoutMath::calculate(5, 64.0, DockOrientation::Horizontal, 0.75);
    let mut hm = DockHoverMotion::new();
    hm.retarget(Some(g.item_center(1)), 1.25);
    for _ in 0..30 {
        hm.step(1.0 / 60.0);
    }
    let poses = hm.calculate_poses(&g, 5);
    assert!(poses.len() == 5 && poses.iter().all(|p| p.scale >= 1.0 && p.bounds.x >= -0.05));
    hm.retarget(None, 1.25);
    assert!((0..180).any(|_| hm.step(1.0 / 60.0)) && !hm.is_active());
    let (mut b, mut pk, mut t) = (ItemBounceMotion::new(), [0.0f32; 3], 0.0);
    b.restart(64.0, true);
    let bdone = (0..200).any(|_| {
        let d = b.step(0.005);
        t += 0.005;
        let k = if t <= 0.24 {
            0
        } else if t <= 0.44 {
            1
        } else {
            2
        };
        pk[k] = pk[k].max(-b.offset());
        d
    });
    assert!(bdone && pk[0] > pk[1] && pk[1] > pk[2] && pk[2] > 1.0);
    let mut wave = OrganizerHoverWave::default();
    wave.set_availability(true, false);
    assert!(wave.move_pointer(Vec2::new(100.0, 90.0)));
    let sc = wave.row_magnification_scales(6, 36.0, 1.25);
    assert!((sc[2] - 1.25).abs() < 1e-4 && (sc[1] - sc[3]).abs() < 1e-4 && sc[5] == 1.0);

    let wider = disp(r"\\.\DISPLAY1", 0, 3840, 2160, 2088, 1.5, true);
    let ins = WAI::new(43, 0, 44, 63);
    let wp = WidgetPosition {
        monitor_device: r"\\.\DISPLAY1".into(),
        x_dip: 1617.3333,
        y_dip: 364.6667,
        saved_work_area_width_dip: 1706.6667,
        saved_work_area_height_dip: 1018.6667,
    };
    let (rx, ry) = CPM::resolve_restored_origin_px(&wp, &wider, 178, 154, Some(ins));
    assert!((ins.to_frame(xywh(rx, ry, 178, 154)).right - wider.work.right).abs() <= 4);
    let ht = |x, y| CanvasResizeHitZones::hit_test_panel(x, y, 400.0, 300.0, false, 1.0);
    assert!(
        ht(2.0, 2.0) == CRE::TOP_LEFT
            && ht(398.0, 298.0) == CRE::BOTTOM_RIGHT
            && ht(200.0, 150.0) == CRE::NONE
    );
    let (id1, id2, esw, esi) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        r(0, 0, 2560, 1528),
        WAI::new(32, 24, 44, 24),
    );
    let cs = [
        EdgeStackCandidate {
            organizer_id: id2,
            window_bounds: xywh(2410, 500, 178, 178),
            insets: esi,
        },
        EdgeStackCandidate {
            organizer_id: id1,
            window_bounds: xywh(2420, 140, 178, 178),
            insets: esi,
        },
    ];
    let pl = EdgeStackAlignMath::compute_tidy_stack(&cs, DE::Right, esw, 1.5, Some(id1));
    assert!(
        pl.len() == 2
            && pl[0].organizer_id == id1
            && esi.to_frame(pl[0].new_window_bounds).right == esw.right
    );
    let t1 = CWDM::compute_velocity_tilt_target_deg(720.0, 1.0);
    let t2 = CWDM::compute_velocity_tilt_target_deg(1440.0, 2.0);
    assert!(
        (t1 - t2).abs() < 0.01
            && (CWDM::compute_velocity_tilt_target_deg(5e4, 1.0) - 8.5).abs() < 0.01
    );
    let mut scr =
        OrganizerScrollMath::consume_wheel_delta(SmoothScrollState::EMPTY, -240, 40.0, 500.0);
    for _ in 0..120 {
        scr = OrganizerScrollMath::step(scr, 1.0 / 120.0, 500.0, false);
    }
    assert!((scr.current_offset - 80.0).abs() < 0.1);

    let oid = Uuid::new_v4();
    let mk = |o, n: &str, ext| {
        OSE::new(
            oid,
            o,
            n,
            format!("{n}{ext}"),
            format!(r"C:\TP\{n}{ext}"),
            WIK::File,
        )
    };
    let ents = vec![
        mk("开发工具", "Visual Studio Code", ".lnk"),
        mk("开发工具", "Code", ".lnk"),
        mk("项目文档", "Café Resume", ".docx"),
    ];
    let ch = OrganizerSearch::search(&ents, Some("code"), 50);
    assert!(ch.len() == 2 && ch[0].entry.item_name == "Code" && ch[0].score > ch[1].score);
    assert!(
        OrganizerSearch::search(&ents, Some("vsc"), 50)[0]
            .entry
            .item_name
            == "Visual Studio Code"
            && OrganizerSearch::search(&ents, Some("ｃａｆｅ"), 50)[0]
                .entry
                .item_name
                == "Café Resume"
    );

    let now = utc(2026, 11, 19, 12);
    let cand = |n: &str, ext: &str, d| AOC {
        full_path: format!(r"C:\Desk\{n}"),
        file_name: n.into(),
        extension: ext.into(),
        source: AOS::Desktop,
        last_write_utc: now - Duration::days(d),
        ..Default::default()
    };
    let mk_t = |n: &str, p| AutoOrganizeTarget {
        organizer_id: Uuid::new_v4(),
        organizer_name: n.into(),
        target_directory: format!(r"C:\TP\{n}"),
        rules: vec![AOR::create_preset(p, AOS::Desktop)],
        move_originals: None,
    };
    let plan = AOR::evaluate_plan(
        &[cand("Spec.pdf", ".pdf", 5), cand("Setup.exe", ".exe", 1)],
        &[mk_t("Docs", "documents"), mk_t("Apps", "installers")],
        now,
    );
    let bs: HashMap<_, _> = plan
        .iter()
        .map(|p| (&*p.source_path, p.creates_shortcut))
        .collect();
    assert!(plan.len() == 2 && !bs[r"C:\Desk\Spec.pdf"] && bs[r"C:\Desk\Setup.exe"]);
    assert!(AOR::matches_wildcard(
        "Report_2026_Q4.pdf",
        "report_*_q?.pdf"
    ));

    let (ai, core) = (Uuid::new_v4(), Uuid::new_v4());
    let snap =
        |id, rel: &str, ext: &str, tgt: Option<&str>, args: Option<&str>| OrganizerItemSnapshot {
            organizer_id: id,
            organizer_name: "Org".into(),
            storage_directory: r"C:\TP\O".into(),
            relative_name: rel.into(),
            full_path: format!(r"C:\TP\O\{rel}"),
            extension: ext.into(),
            is_directory: ext.is_empty(),
            normalized_target_path: tgt.map(Into::into),
            normalized_arguments: args.map(Into::into),
            ..Default::default()
        };
    let desk = |n: &str, ext: &str, tgt: Option<&str>, args: Option<&str>| DesktopItemSnapshot {
        full_path: format!(r"C:\Desk\{n}"),
        name: n.into(),
        extension: ext.into(),
        is_directory: ext.is_empty(),
        normalized_target_path: tgt.map(Into::into),
        normalized_arguments: args.map(Into::into),
        ..Default::default()
    };
    let chrome = r"C:\Chrome\chrome.exe";
    let mut url_s = snap(core, "WE.url", ".url", None, None);
    url_s.url_target = Some("steam://rungameid/431960".into());
    let mut dir_s = snap(core, "vpn", "", None, None);
    dir_s.child_entry_names = ss("Bettbox");
    let inv = vec![
        snap(ai, "AG.lnk", ".lnk", Some(r"C:\AG\AG.exe"), None),
        snap(ai, "App 1.0.lnk", ".lnk", Some(r"D:\App\App.exe"), None),
        snap(
            ai,
            "无界2.0.lnk",
            ".lnk",
            Some(r"C:\wj\2.1.23.5\wj.exe"),
            None,
        ),
        snap(
            ai,
            "Chrome1.lnk",
            ".lnk",
            Some(chrome),
            Some(r#"--profile-directory="P1""#),
        ),
        url_s,
        dir_s,
        snap(core, "Tool.exe", ".exe", None, None),
    ];
    let bm = |d: &DesktopItemSnapshot, r: &[DesktopOriginRecord]| {
        DMR::find_best_match(d, &inv, r).map(|m| m.kind)
    };
    for (d, want) in [
        (
            desk("AG.lnk", ".lnk", Some(r"C:\AG\AG.exe"), None),
            Some(DMK::ShortcutExactName),
        ),
        (
            desk("App 2.0.lnk", ".lnk", Some(r"D:\App\App.exe"), None),
            Some(DMK::ShortcutSameTarget),
        ),
        (
            desk("无界2.1.lnk", ".lnk", Some(r"C:\wj\2.1.24.0\wj.exe"), None),
            Some(DMK::ShortcutVersionedTarget),
        ),
        (
            desk(
                "Chrome2.lnk",
                ".lnk",
                Some(chrome),
                Some(r#"--profile-directory="P2""#),
            ),
            None,
        ),
    ] {
        assert_eq!(bm(&d, &[]), want);
    }
    let mut s4 = desk("WE 2.url", ".url", None, None);
    s4.url_target = Some("steam://rungameid/431960".into());
    let mut vpn = desk("vpn", "", None, None);
    (vpn.child_entry_names, vpn.contains_app_artifacts) = (ss("Bettbox"), true);
    let rec = DesktopOriginRecord {
        original_desktop_path: r"C:\Desk\Tool.exe".into(),
        organizer_id: core,
        relative_name: "Tool.exe".into(),
        is_directory: false,
        normalized_target_path: None,
        tracked_at_utc: now,
    };
    assert_eq!(bm(&s4, &[]), Some(DMK::ShortcutSameUrl));
    assert_eq!(bm(&vpn, &[]), Some(DMK::DirectoryOverlap));
    assert_eq!(
        bm(&desk("Tool.exe", ".exe", None, None), &[rec]),
        Some(DMK::TrackedFileUpdate)
    );

    let tmp = Tmp::new("drop");
    let (root, ext) = (tmp.j("Org"), tmp.j("Ext"));
    let (ef, nf) = (ext.join("a.txt"), root.join("Sub").join("b.txt"));
    let _ = (
        fs::create_dir_all(root.join("Sub")),
        fs::create_dir_all(&ext),
        fs::write(&ef, "hi"),
        fs::write(&nf, "in"),
    );
    let i18n = I18n::new(Lang::English);
    let vb = |p: &Path| DV::validate_batch(&[p.to_string_lossy().as_ref()], &root, &i18n).is_valid;
    assert!(vb(&ef) && !vb(&root) && !vb(&tmp.0) && !vb(&nf));
    assert!(
        DV::try_get_kind(&ext) == Some(WIK::Folder) && DV::try_get_kind(&ef) == Some(WIK::File)
    );
    let mut sts: Vec<_> = (0..4)
        .map(|i| OrganizerDefinition {
            placement_mode: PM::Station,
            ..org(&format!("S{i}"))
        })
        .collect();
    assert!(!OrganizerKinds::can_create(PM::Station, &sts));
    sts.pop();
    assert!(OrganizerKinds::can_create(PM::Station, &sts));
}
