use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use tuckpane_core::models::{
    AppPaths, AppStateV2, OrganizerPlacementMode as Mode, StateLoadStatus, StateStore,
    StateStoreError,
};
use uuid::Uuid;

struct Fixture(PathBuf, StateStore);
impl Fixture {
    fn new() -> Self {
        let root = std::env::var_os(AppPaths::TEST_ROOT_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("tuckdesk-state-{}", Uuid::new_v4()));
        let paths = AppPaths::from_test_root(&root);
        fs::create_dir_all(&paths.local_root).expect("isolated app data");
        Self(root, StateStore::new(paths))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated fixture");
    }
}

const FUTURE: &[u8] = br#"{"SchemaVersion":17,"FutureField":42,"Organizers":[]}"#;
const KNOWN: &[u8] = br#"{"SchemaVersion":16,"Organizers":[]}"#;

#[test]
fn future_state_never_downgrades_even_with_a_valid_backup() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    fs::write(store.state_path(), FUTURE).unwrap();
    fs::write(store.backup_path(), KNOWN).unwrap();
    let report = store.load_with_report().unwrap();
    assert!(report.write_protected);
    assert_eq!(report.state.schema_version, 17);
    assert!(matches!(
        store.save(&report.state),
        Err(StateStoreError::WriteProtected { .. })
    ));
    assert_eq!(fs::read(store.state_path()).unwrap(), FUTURE);
    assert_eq!(fs::read(store.backup_path()).unwrap(), KNOWN);
}

#[test]
fn direct_save_checks_disk_even_without_loading() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    fs::write(store.state_path(), FUTURE).unwrap();
    assert!(matches!(
        store.save(&AppStateV2::default()),
        Err(StateStoreError::WriteProtected { .. })
    ));
    assert_eq!(fs::read(store.state_path()).unwrap(), FUTURE);
    assert!(!store.backup_path().exists());
}

#[test]
fn unreadable_future_primary_and_future_backup_never_trigger_migration() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    let legacy = br#"{"SchemaVersion":15,"Organizers":[]}"#;
    let future = br#"{"SchemaVersion":999999999999,"Organizers":"unrecognized"}"#;
    for (main, backup) in [
        (future.as_slice(), legacy.as_slice()),
        (legacy.as_slice(), future.as_slice()),
    ] {
        fs::write(store.state_path(), main).unwrap();
        fs::write(store.backup_path(), backup).unwrap();
        assert!(store.load_with_report().unwrap().write_protected);
        store.clear_write_protection();
        assert!(store.save(&AppStateV2::default()).is_err());
        assert_eq!(fs::read(store.state_path()).unwrap(), main);
        assert_eq!(fs::read(store.backup_path()).unwrap(), backup);
        assert!(!store.extensions_path().exists());
    }
}

#[test]
fn bad_json_shape_does_not_replace_good_backup_or_become_v1_defaults() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    for bad in [
        "{}",
        r#"{"SchemaVersion":16,"Organizers":"oops"}"#,
        r#"{"SchemaVersion":0}"#,
    ] {
        fs::write(store.state_path(), bad).unwrap();
        fs::write(store.backup_path(), KNOWN).unwrap();
        let report = store.load_with_report().unwrap();
        assert!(matches!(
            report.status,
            StateLoadStatus::RecoveredFromBackup { .. }
        ));
        store.save(&report.state).unwrap();
        assert_eq!(fs::read(store.backup_path()).unwrap(), KNOWN);
    }
    fs::write(store.state_path(), "{}").unwrap();
    fs::write(store.backup_path(), "{}").unwrap();
    assert!(store.load_with_report().unwrap().write_protected);
    assert!(store.save(&AppStateV2::default()).is_err());
    fs::write(store.state_path(), KNOWN).unwrap();
    assert!(!store.reload_and_unlock().unwrap().write_protected);
}

fn legacy_layout(profile: u8) -> Value {
    json!({
        "SchemaVersion":16, "GlobalSettings":{"PerformanceProfile":profile,"SearchHotkey":2,"PeekHotkey":1,"QuickHideHotkey":3},
        "Organizers":[
            {"Id":Uuid::from_u128(1),"Name":"Old Dock","PlacementMode":3,"DockOrientation":1,"StorageOwnedByApp":false,
             "StorageAbsolutePath":r"Z:\External\Links","ItemOrder":["b.lnk","a.lnk"],"ItemSlots":{"a.lnk":3,"b.lnk":0}},
            {"Id":Uuid::from_u128(2),"Name":"Nested","ContainerStationId":Uuid::from_u128(1),"StorageRelativePath":r"Windows\nested"},
            {"Id":Uuid::from_u128(3),"Name":"Normal","StorageRelativePath":r"Windows\normal"}
        ]
    })
}

#[test]
fn all_legacy_profiles_and_dock_recovery_round_trip_without_rewriting_v16() {
    for profile in 0..=2 {
        let fixture = Fixture::new();
        let store = &fixture.1;
        let raw = serde_json::to_vec(&legacy_layout(profile)).unwrap();
        fs::write(store.state_path(), &raw).unwrap();
        let mut state = store.load().unwrap();
        let [dock, child, normal, group] = [1, 2, 3, 4].map(Uuid::from_u128);
        assert!(!state.is_active_organizer(dock) && !state.is_active_organizer(child));
        assert!(state.is_active_organizer(normal));
        assert!(!state.global_settings.reduce_motion);
        assert!(state.restore_legacy_dock(dock));
        assert!(!state.restore_legacy_dock(dock));
        assert!(state.is_active_organizer(child));
        state.global_settings.reduce_motion = true;
        state
            .extensions
            .tab_groups
            .insert(group, vec![normal, dock]);
        state
            .extensions
            .appearance_overrides
            .entry(dock)
            .or_default()
            .insert("Accent".into(), json!("#153742"));
        store.save(&state).unwrap();
        assert!(fs::read(store.state_path()).unwrap() == raw);
        let mut loaded = store.load().unwrap();
        assert!(loaded.global_settings.reduce_motion && loaded.is_active_organizer(child));
        assert_eq!(loaded.organizers[0].placement_mode, Mode::Floating);
        assert_eq!(loaded.extensions, state.extensions);
        assert!(!loaded.organizers[0].storage_owned_by_app);
        assert_eq!(loaded.organizers[1].container_organizer_id, Some(dock));
        loaded.global_settings.exclusive_expansion = false;
        store.save(&loaded).unwrap();
        let disk: Value = serde_json::from_slice(&fs::read(store.state_path()).unwrap()).unwrap();
        assert_eq!(disk["Organizers"], legacy_layout(profile)["Organizers"]);
        assert_eq!(disk["GlobalSettings"]["ExclusiveExpansion"], false);
        assert_eq!(disk["Organizers"][0]["PlacementMode"], 3);
        assert_eq!(disk["GlobalSettings"]["PerformanceProfile"], profile);
        assert_eq!(disk["GlobalSettings"]["SearchHotkey"], 2);
        assert_eq!(disk["GlobalSettings"]["QuickHideHotkey"], 3);
        assert_eq!(disk["GlobalSettings"]["PeekHotkey"], 1);
        assert!(disk["GlobalSettings"].get("ReduceMotion").is_none());
        assert!(disk.get("Extensions").is_none());
        fs::remove_file(store.extensions_path()).unwrap();
        let base = store.load().unwrap();
        assert!(!base.global_settings.reduce_motion && !base.is_active_organizer(dock));
    }
}

#[test]
fn rejoin_external_changes_by_stable_id_and_ignore_deleted_organizers() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    let mut old = legacy_layout(0);
    fs::write(store.state_path(), old.to_string()).unwrap();
    let mut state = store.load().unwrap();
    let [dock, child, normal, group] = [1, 2, 3, 4].map(Uuid::from_u128);
    state.restore_legacy_dock(dock);
    state.extensions.recent_drawers = vec![normal, dock];
    state
        .extensions
        .tab_groups
        .insert(group, vec![dock, normal]);
    state.global_settings.reduce_motion = true;
    store.save(&state).unwrap();
    old["Organizers"][0]["Name"] = json!("Renamed by older build");
    old["Organizers"][2]["Id"] = json!(Uuid::new_v4());
    fs::write(store.state_path(), old.to_string()).unwrap();
    let mut state = store.load().unwrap();
    assert!(state.extensions.tab_groups.is_empty());
    assert_eq!(state.extensions.recent_drawers, vec![dock]);
    assert!(state.global_settings.reduce_motion && state.is_active_organizer(child));
    assert_eq!(state.organizers[0].name, "Renamed by older build");
    state.organizers[0].container_organizer_id = Some(child);
    assert!(!state.is_active_organizer(child));
    assert!(!state.is_active_organizer(normal));
}

#[test]
fn damaged_or_future_sidecar_is_preserved_even_when_save_is_called_directly() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    let mut state = AppStateV2::default();
    state.global_settings.reduce_motion = true;
    store.save(&state).unwrap();
    let raw = fs::read(store.state_path()).unwrap();
    let valid = fs::read(store.extensions_path()).unwrap();
    let mut future: Value = serde_json::from_slice(&valid).unwrap();
    future["SchemaVersion"] = json!(2);
    for bad in ["{broken".to_owned(), future.to_string()] {
        fs::write(store.extensions_path(), &bad).unwrap();
        assert!(store.save(&state).is_err());
        assert!(store.load_with_report().unwrap().write_protected);
        assert_eq!(fs::read(store.state_path()).unwrap(), raw);
        assert_eq!(fs::read_to_string(store.extensions_path()).unwrap(), bad);
        fs::write(store.extensions_path(), &valid).unwrap();
        assert!(!store.reload_and_unlock().unwrap().write_protected);
    }
}

#[test]
fn recovery_reads_a_matching_generation_only() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    let mut state = AppStateV2::default();
    state.global_settings.reduce_motion = true;
    state.global_settings.exclusive_expansion = true;
    store.save(&state).unwrap();
    let old_ext = fs::read(store.extensions_path()).unwrap();
    state.global_settings.reduce_motion = false;
    state.global_settings.exclusive_expansion = false;
    store.save(&state).unwrap();
    let latest_ext = fs::read(store.extensions_path()).unwrap();
    let pending = store.extensions_path().with_extension("json.tmp");
    // Interrupt the second save immediately after replacing state.json.
    fs::rename(store.extensions_path(), &pending).unwrap();
    fs::write(store.extensions_path(), &old_ext).unwrap();
    let interrupted = store.load_with_report().unwrap();
    assert!(interrupted.write_protected);
    assert!(
        interrupted.state.global_settings.exclusive_expansion
            && interrupted.state.global_settings.reduce_motion
    );
    assert!(store.save(&state).is_err());
    assert_eq!(fs::read(&pending).unwrap(), latest_ext);
    fs::rename(pending, store.extensions_path()).unwrap();
    let latest = store.reload_and_unlock().unwrap();
    assert!(!latest.write_protected && !latest.state.global_settings.reduce_motion);
    fs::write(store.state_path(), b"{broken").unwrap();
    let recovered = store.load_with_report().unwrap();
    assert!(matches!(
        recovered.status,
        StateLoadStatus::RecoveredFromBackup { .. }
    ));
    assert!(
        recovered.state.global_settings.reduce_motion
            && recovered.state.global_settings.exclusive_expansion
    );
    fs::write(
        store.extensions_path().with_extension("json.bak"),
        latest_ext,
    )
    .unwrap();
    let recovered = store.load_with_report().unwrap();
    assert!(
        !recovered.state.global_settings.reduce_motion
            && recovered.state.global_settings.exclusive_expansion
    );
}

#[test]
fn first_launch_material_defaults_and_independent_target_colors_survive_restarts() {
    use tuckpane_core::models::{
        NewUserDefaults,
        ThemeTarget::{Organizer, Station},
    };
    let fixture = Fixture::new();
    let store = &fixture.1;
    let fresh = store.load_with_report().unwrap();
    assert_eq!(fresh.status, StateLoadStatus::FreshInstall);
    let mut state = fresh.state;
    let g = &mut state.global_settings;
    assert!(g.window_alignment_enabled && g.snap_floating_to_desktop_grid && !g.edge_glow_enabled);
    for target in [Organizer, Station] {
        let t = g.get_theme(target);
        assert!(t.solid_color_mode && t.solid_opacity == 1.0);
        assert_eq!(t.color_argb, NewUserDefaults::SOLID_COLOR_ARGB);
    }
    let mut theme = g.get_theme(Organizer);
    theme.color_argb = 0xFF10_2030;
    theme.solid_opacity = 0.8;
    g.set_theme(Organizer, theme);
    theme.solid_color_mode = false;
    g.set_theme(Organizer, theme);
    let mut glass = g.get_theme(Organizer);
    assert_eq!(glass.color_argb, NewUserDefaults::GLASS_COLOR_ARGB);
    assert_eq!(glass.transparency, 0.64);
    glass.color_argb = 0xFF20_3040;
    glass.transparency = 0.52;
    g.set_theme(Organizer, glass);
    store.save(&state).unwrap();
    let mut loaded = store.load().unwrap();
    let g = &mut loaded.global_settings;
    glass.solid_color_mode = true;
    g.set_theme(Organizer, glass);
    let mut solid = g.get_theme(Organizer);
    assert_eq!(solid.color_argb, 0xFF10_2030);
    assert_eq!(solid.solid_opacity, 0.8);
    solid.solid_color_mode = false;
    g.set_theme(Organizer, solid);
    assert_eq!(g.get_theme(Organizer).color_argb, 0xFF20_3040);
    assert_eq!(g.get_theme(Organizer).transparency, 0.52);
    assert_eq!(
        g.get_theme(Station).color_argb,
        NewUserDefaults::SOLID_COLOR_ARGB
    );
}

#[test]
fn uniform_compact_sizes_preserve_each_drawers_scale_across_restarts() {
    use tuckpane_core::models::OrganizerDefinition;
    let fixture = Fixture::new();
    let store = &fixture.1;
    let drawer = |placement_mode, compact_scale| OrganizerDefinition {
        placement_mode,
        compact_scale,
        ..Default::default()
    };
    let mut state = AppStateV2 {
        organizers: vec![
            drawer(Mode::Floating, 1.25),
            drawer(Mode::Floating, 2.5),
            drawer(Mode::Positioned, 1.75),
        ],
        ..Default::default()
    };
    let displayed = |s: &AppStateV2| {
        s.organizers
            .iter()
            .map(|o| {
                s.global_settings
                    .resolve_compact_scale(o.placement_mode, o.compact_scale)
            })
            .collect::<Vec<_>>()
    };
    let g = &mut state.global_settings;
    g.use_uniform_floating_compact_scale = true;
    g.uniform_floating_compact_scale = 2.0;
    g.use_uniform_positioned_compact_scale = true;
    g.uniform_positioned_compact_scale = 1.5;
    store.save(&state).unwrap();
    let mut locked = store.load().unwrap();
    assert_eq!(displayed(&locked), [2.0, 2.0, 1.5]);

    locked.global_settings.use_uniform_floating_compact_scale = false;
    store.save(&locked).unwrap();
    let mut restored = store.load().unwrap();
    assert_eq!(displayed(&restored), [1.25, 2.5, 1.5]);
    restored
        .global_settings
        .use_uniform_positioned_compact_scale = false;
    assert_eq!(displayed(&restored), [1.25, 2.5, 1.75]);
}

#[test]
fn activating_another_tab_keeps_the_layout_anchor_across_restart() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    let mut layout = legacy_layout(0);
    layout["Organizers"][0]["PlacementMode"] = json!(0);
    fs::write(store.state_path(), layout.to_string()).unwrap();
    let [anchor, incoming] = [1, 3].map(Uuid::from_u128);
    let mut state = store.load().unwrap();
    state
        .extensions
        .tab_groups
        .insert(anchor, vec![anchor, incoming]);
    store.save(&state).unwrap();
    state
        .extensions
        .tab_groups
        .get_mut(&anchor)
        .unwrap()
        .rotate_left(1);
    store.save(&state).unwrap();
    let restored = store.load().unwrap();
    assert_eq!(restored.extensions.tab_groups[&anchor], [incoming, anchor]);
}

#[test]
fn staging_is_per_station_durable_and_never_touches_the_source() {
    use tuckpane_core::models::{
        OrganizerDefinition, OrganizerDockEdge, StationContent, StationEntry,
    };
    let fixture = Fixture::new();
    let store = &fixture.1;
    let paths = AppPaths::from_test_root(&fixture.0);
    fs::create_dir_all(&paths.desktop_root).unwrap();
    let source = paths.desktop_root.join("保留原件.txt");
    fs::write(&source, "untouched").unwrap();
    let [first, second, other] = [1, 2, 3].map(Uuid::from_u128);
    let mut state = AppStateV2 {
        organizers: vec![
            OrganizerDefinition {
                id: first,
                placement_mode: Mode::Station,
                dock_edge: OrganizerDockEdge::Left,
                ..Default::default()
            },
            OrganizerDefinition {
                id: second,
                placement_mode: Mode::Station,
                dock_edge: OrganizerDockEdge::Right,
                ..Default::default()
            },
            OrganizerDefinition {
                id: other,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let entry = |content| StationEntry {
        id: Uuid::new_v4(),
        content,
    };
    let reference = entry(StationContent::Reference(source.clone()));
    let screenshot = entry(StationContent::Screenshot);
    let png = paths.station_screenshot_path(screenshot.id);
    fs::create_dir_all(png.parent().unwrap()).unwrap();
    fs::write(&png, b"stand-in").unwrap();
    let url = entry(StationContent::Text(
        "https://example.invalid/docs".to_owned(),
    ));
    let text = entry(StationContent::Text("中文\nplain text".to_owned()));
    assert!(url.content.web_link().is_some() && text.content.web_link().is_none());
    assert!(
        StationContent::Text("file:///anything".to_owned())
            .web_link()
            .is_none()
    );
    assert!(
        StationContent::Text("https://example.invalid\nextra".to_owned())
            .web_link()
            .is_none()
    );
    assert_eq!(state.stage_content(other, vec![reference.clone()]), 0);
    assert_eq!(
        state.stage_content(first, vec![reference.clone(), text.clone(), url]),
        3
    );
    assert_eq!(state.stage_content(second, vec![text.clone()]), 1);
    assert_eq!(state.stage_content(first, vec![screenshot]), 1);
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert_eq!(restored.station_items(first), state.station_items(first));
    assert!(
        !fs::read_to_string(store.state_path())
            .unwrap()
            .contains("plain text")
    );
    restored.remove_staged(first, Some(reference.id));
    assert_eq!(restored.station_items(first).len(), 3);
    restored.remove_staged(first, None);
    store.save(&restored).unwrap();
    let restored = store.load().unwrap();
    assert!(restored.station_items(first).is_empty());
    assert_eq!(restored.station_items(second), [text]);
    assert!(png.exists(), "the backup still needs the screenshot");
    store.save(&restored).unwrap();
    assert!(
        !png.exists(),
        "only the expired, app-owned screenshot is reclaimed"
    );
    // Paste and clear can land in a single writer debounce interval.
    let transient = entry(StationContent::Screenshot);
    let transient_path = paths.station_screenshot_path(transient.id);
    fs::write(&transient_path, b"stand-in").unwrap();
    let mut queued = restored.clone();
    queued.stage_content(first, vec![transient]);
    let writer = tuckpane_core::models::BackgroundStateWriter::with_debounce(
        store.clone(),
        std::time::Duration::from_secs(60),
    );
    writer.enqueue(queued);
    writer.enqueue(restored);
    writer.flush_blocking().unwrap();
    assert!(
        !transient_path.exists(),
        "a discarded pending screenshot should not leak"
    );
    assert_eq!(fs::read_to_string(&source).unwrap(), "untouched");
    assert!(!paths.windows_root().exists());
}

#[test]
fn staged_first_save_and_unreadable_sources_do_not_become_writable_defaults() {
    let fixture = Fixture::new();
    let store = &fixture.1;
    fs::write(store.state_path().with_extension("json.tmp"), KNOWN).unwrap();
    assert!(store.load_with_report().unwrap().write_protected);
    fs::write(store.backup_path(), KNOWN).unwrap();
    fs::create_dir(store.state_path()).unwrap();
    let preview = store.load_with_report().unwrap();
    assert!(preview.write_protected);
    assert!(store.save(&preview.state).is_err());
    assert_eq!(fs::read(store.backup_path()).unwrap(), KNOWN);
}

#[test]
fn empty_new_directories_do_not_mask_a_legacy_profile_and_no_roots_are_merged() {
    let fixture = Fixture::new();
    let current = AppPaths::from_test_root(&fixture.0);
    let legacy_root = fixture.0.join("LocalAppData/GlassFolder");
    fs::create_dir_all(&legacy_root).unwrap();
    fs::write(legacy_root.join("state.json.bak"), KNOWN).unwrap();
    let paths = AppPaths::from_test_root(&fixture.0);
    assert!(paths.uses_legacy_roots);
    assert_eq!(paths.local_root, legacy_root);
    assert!(!current.state_path().exists());
    fs::write(current.state_path(), FUTURE).unwrap();
    let paths = AppPaths::from_test_root(&fixture.0);
    assert!(!paths.uses_legacy_roots);
    assert!(
        StateStore::new(paths)
            .load_with_report()
            .unwrap()
            .write_protected
    );
    assert_eq!(fs::read(legacy_root.join("state.json.bak")).unwrap(), KNOWN);
}
