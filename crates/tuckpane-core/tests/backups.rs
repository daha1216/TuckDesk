use std::{fs, path::PathBuf};
use tuckpane_core::models::*;
use uuid::Uuid;

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup() -> (Fixture, AppPaths, AppStateV2) {
    let tmp = Fixture(std::env::temp_dir().join(format!("tuckdesk-bak-{}", Uuid::new_v4())));
    let paths = AppPaths::from_test_root(&tmp.0);
    paths.ensure_created().unwrap();
    let mut state = NewUserDefaults::create_state();
    let mut owned = OrganizerDefinition::default();
    owned.id = Uuid::new_v4();
    owned.storage_owned_by_app = true;
    owned.storage_relative_path = AppPaths::create_storage_relative_path("work", owned.id);
    let dir = paths.resolve_organizer_storage_path(&owned).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("mine.txt"), "contents").unwrap();
    let external = tmp.0.join("mapped");
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("secret.txt"), "outside").unwrap();
    let mapped = OrganizerDefinition {
        id: Uuid::new_v4(),
        storage_absolute_path: Some(external.to_string_lossy().into_owned()),
        storage_owned_by_app: false,
        ..Default::default()
    };
    state.organizers = vec![owned, mapped];
    state.global_settings.reduce_motion = true;
    StateStore::new(paths.clone()).save(&state).unwrap();
    (tmp, paths, state)
}

#[test]
fn backup_preserves_owned_content_and_excludes_mappings() {
    let (tmp, paths, state) = setup();
    let dest = backup::create(&paths, &state, backup::Kind::Full)
        .unwrap()
        .unwrap();
    let id = state.organizers[0].id.to_string();
    assert_eq!(
        fs::read_to_string(dest.join("drawers").join(id).join("mine.txt")).unwrap(),
        "contents"
    );
    assert!(
        !dest
            .join("drawers")
            .join(state.organizers[1].id.to_string())
            .exists()
    );
    assert!(dest.join("tuckdesk.extensions.json").is_file());
    assert!(backup::verify(&dest).is_ok());
    fs::write(dest.join("state.json"), "corrupt").unwrap();
    assert!(backup::verify(&dest).is_err());
    assert!(tmp.0.join("mapped/secret.txt").is_file());
}

#[test]
fn automatic_backup_deduplicates_but_manual_copy_is_independent() {
    let (_tmp, paths, state) = setup();
    let auto = backup::create(&paths, &state, backup::Kind::Daily)
        .unwrap()
        .unwrap();
    assert!(
        backup::create(&paths, &state, backup::Kind::Daily)
            .unwrap()
            .is_none()
    );
    let manual = backup::create(&paths, &state, backup::Kind::Settings)
        .unwrap()
        .unwrap();
    assert_ne!(auto, manual);
    assert!(!manual.join("drawers").exists());
    assert!(backup::verify(&manual).is_ok());
}

#[test]
fn full_restore_fills_only_gaps_and_does_not_recreate_mappings() {
    let (tmp, paths, state) = setup();
    let owned = paths
        .resolve_organizer_storage_path(&state.organizers[0])
        .unwrap();
    let mapped = tmp.0.join("mapped");
    let child = owned.join("nested");
    fs::create_dir_all(child.join("empty")).unwrap();
    fs::write(child.join("missing.txt"), "safe").unwrap();
    fs::write(paths.notes_root().join("doc.tucknote"), "note").unwrap();
    let reminders = paths.local_root.join("tuckdesk.reminders.json");
    fs::write(&reminders, r#"{"version":1,"tasks":{}}"#).unwrap();
    let full = backup::create(&paths, &state, backup::Kind::Full)
        .unwrap()
        .unwrap();
    fs::rename(&child, tmp.0.join("detached")).unwrap();
    fs::rename(&mapped, tmp.0.join("outside")).unwrap();
    fs::rename(paths.notes_root().join("doc.tucknote"), tmp.0.join("note")).unwrap();
    fs::write(owned.join("mine.txt"), "new").unwrap();
    fs::write(&reminders, "local").unwrap();
    let plan = backup::prepare_restore(&paths, &state, &full).unwrap();
    assert!(plan.unavailable.contains(&mapped));
    assert!(plan.conflicts.contains(&owned.join("mine.txt")));
    assert!(plan.conflicts.contains(&reminders));
    assert!(plan.missing.contains(&child.join("missing.txt")));
    assert!(!child.exists());
    fs::write(
        paths.notes_root().join("doc.tucknote"),
        "changed during preview",
    )
    .unwrap();
    assert_eq!(plan.restore_missing().unwrap(), 1);
    assert!(child.join("empty").is_dir());
    assert_eq!(
        fs::read_to_string(child.join("missing.txt")).unwrap(),
        "safe"
    );
    assert_eq!(fs::read_to_string(owned.join("mine.txt")).unwrap(), "new");
    assert_eq!(
        fs::read_to_string(paths.notes_root().join("doc.tucknote")).unwrap(),
        "changed during preview"
    );
    assert_eq!(fs::read_to_string(reminders).unwrap(), "local");
    assert!(!mapped.exists());
    assert_eq!(plan.restore_missing().unwrap(), 0);
}

#[test]
fn missing_drawer_and_tampered_backup_are_checked_before_writing() {
    let (tmp, paths, state) = setup();
    let full = backup::create(&paths, &state, backup::Kind::Full)
        .unwrap()
        .unwrap();
    let owned = paths
        .resolve_organizer_storage_path(&state.organizers[0])
        .unwrap();
    fs::rename(&owned, tmp.0.join("detached")).unwrap();
    let plan = backup::prepare_restore(&paths, &state, &full).unwrap();
    let src = full
        .join("drawers")
        .join(state.organizers[0].id.to_string())
        .join("mine.txt");
    fs::write(&src, "tampered").unwrap();
    assert!(plan.restore_missing().is_err());
    assert!(!owned.exists());
    fs::write(src, "contents").unwrap();
    assert_eq!(plan.restore_missing().unwrap(), 1);
    assert_eq!(
        fs::read_to_string(owned.join("mine.txt")).unwrap(),
        "contents"
    );
}

#[test]
fn restoration_preserves_newer_station_entries_and_new_drawers() {
    let (_tmp, _paths, mut current) = setup();
    current.organizers[0].placement_mode = OrganizerPlacementMode::Station;
    let station = current.organizers[0].id;
    let entry = |id, text: &str| StationEntry {
        id,
        content: StationContent::Text(text.into()),
    };
    let id = Uuid::new_v4();
    let mut old = current.clone();
    old.organizers.truncate(1);
    old.stage_content(
        station,
        vec![entry(id, "old"), entry(Uuid::new_v4(), "previous")],
    );
    current.stage_content(
        station,
        vec![entry(id, "now"), entry(Uuid::new_v4(), "new")],
    );
    backup::retain_current(&mut old, &current);
    assert_eq!(old.organizers.len(), 2);
    assert_eq!(old.station_items(station).len(), 3);
    assert_eq!(old.station_items(station)[0], entry(id, "now"));
}

#[test]
fn daily_rotation_deduplicates_across_dates_and_leaves_manual_data_alone() {
    let (_tmp, paths, state) = setup();
    let root = backup::root(&paths);
    let manual = backup::create(&paths, &state, backup::Kind::Settings)
        .unwrap()
        .unwrap();
    for day in 1..=11 {
        fs::write(paths.layout_snapshots_path(), day.to_string()).unwrap();
        let daily = backup::create(&paths, &state, backup::Kind::Daily)
            .unwrap()
            .unwrap();
        let past = root.join(format!("daily-200001{day:02}-000000-deadbeef"));
        fs::rename(daily, past).unwrap();
    }
    assert!(
        backup::create(&paths, &state, backup::Kind::Daily)
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 11);
    assert!(backup::verify(&manual).is_ok());
}
