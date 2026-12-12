use super::*;

// Send a setting edit before the creation task can publish. Verify both
// committed records by re-reading the isolated profile from disk.
pub(super) async fn probe_creation(rt: &WeakEntity<AppRuntime>, dir: &Path, cx: &mut AsyncApp) {
    use std::fmt::Write as _;
    let Some((id, paths, initial, expected, prior)) = rt
        .update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let paths = rt.c.read(cx).paths().clone();
            let root = PathBuf::from(std::env::var_os("TUCKPANE_TEST_ROOT")?);
            if !paths.is_test_mode
                || !paths.local_root.starts_with(&root)
                || !paths.user_root.starts_with(&root)
                || rt
                    .c
                    .read(cx)
                    .settings()
                    .default_storage_directory
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return None;
            }
            let prior =
                rt.w.orgs
                    .iter()
                    .map(|(id, entry)| (*id, entry.hwnd()))
                    .collect::<Vec<_>>();
            let (id, initial, expected) = rt.upd(cx, |c, cx| {
                let initial = c.organizers().len();
                let id = c.create_organizer(Default::default(), cx).ok()?;
                let value = !c.settings().compact_hover_magnification_enabled;
                c.mutate_state(cx, |s| {
                    s.global_settings.compact_hover_magnification_enabled = value
                });
                Some((id, initial, value))
            })?;
            Some((id, paths, initial, expected, prior))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let mut log = "check,ok\n".to_string();
    for _ in 0..80 {
        sleep_ms(50, cx).await;
        if rt
            .update(cx, |rt, cx| {
                rt.w.orgs
                    .get(&id)
                    .is_some_and(|o| o.win.1.read(cx).qa_renaming())
            })
            .unwrap_or(false)
        {
            break;
        }
    }
    sleep_ms(320, cx).await;
    let _ = rt.update(cx, |rt, cx| {
        let new = rt.w.orgs.get(&id);
        let _ = writeln!(log, "window,{}", new.is_some_and(|o| o.hwnd().is_some()));
        let _ = writeln!(
            log,
            "inline_rename,{}",
            new.is_some_and(|o| o.win.1.read(cx).qa_renaming())
        );
        let same = prior
            .iter()
            .all(|(id, hwnd)| rt.w.orgs.get(id).is_some_and(|o| &o.hwnd() == hwnd));
        let _ = writeln!(log, "other_windows_preserved,{same}");
        snap(new.and_then(OrgWin::hwnd), &dir.join("new-drawer.png"));
    });
    let saved = StateStore::new(paths.clone()).load().ok();
    let _ = writeln!(
        log,
        "saved_once,{}",
        saved
            .as_ref()
            .is_some_and(|state| state.organizers.len() == initial + 1
                && state.organizers.iter().filter(|o| o.id == id).count() == 1)
    );
    let _ = writeln!(
        log,
        "concurrent_edit,{}",
        saved.is_some_and(
            |state| state.global_settings.compact_hover_magnification_enabled == expected
        )
    );
    if std::env::var_os("TUCKDESK_PROBE_QUIT").is_some() {
        let accepted = rt
            .update(cx, |rt, cx| {
                rt.upd(cx, |c, cx| {
                    c.create_organizer(
                        CreateOrganizerSpec {
                            name: "Exit test".to_string(),
                            ..Default::default()
                        },
                        cx,
                    )
                    .is_ok()
                })
            })
            .unwrap_or(false);
        let _ = writeln!(log, "accepted_before_quit,{accepted}");
    }
    let _ = std::fs::write(dir.join("creation.csv"), log);
}

/// Simulate a failed atomic write by occupying a temporary path that did
/// not exist before this isolated test. Never modify a live profile.
pub(super) async fn probe_save_retry(rt: &WeakEntity<AppRuntime>, dir: &Path, cx: &mut AsyncApp) {
    let Some((store, want)) = rt
        .update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let c = rt.c.read(cx);
            let root = PathBuf::from(std::env::var_os("TUCKPANE_TEST_ROOT")?);
            if !c.paths().is_test_mode || !c.paths().local_root.starts_with(&root) {
                return None;
            }
            let store = StateStore::new(c.paths().clone());
            let want = !c.settings().free_grid_prefer_direct_swap;
            rt.upd(cx, |c, _| c.flush_state_blocking()).ok()?;
            Some((store, want))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let block = store.state_path().with_extension("json.tmp");
    if std::fs::create_dir(&block).is_err() {
        return;
    }
    let _ = rt.update(cx, |rt, cx| {
        rt.upd(cx, |c, cx| {
            c.mutate_state(cx, |state| {
                state.global_settings.free_grid_prefer_direct_swap = want
            })
        })
    });
    let mut noticed = false;
    for _ in 0..60 {
        sleep_ms(40, cx).await;
        if rt
            .update(cx, |rt, cx| rt.c.read(cx).save_error().is_some())
            .unwrap_or(false)
        {
            noticed = true;
            break;
        }
    }
    if std::fs::remove_dir(&block).is_err() {
        return;
    }
    sleep_ms(180, cx).await;
    let live = rt
        .update(cx, |rt, cx| {
            snap(
                rt.w.con.as_ref().and_then(|c| c.2),
                &dir.join("save-failed.png"),
            );
            let live = rt.c.read(cx).settings().free_grid_prefer_direct_swap == want;
            rt.upd(cx, |c, cx| c.retry_save(cx));
            live
        })
        .unwrap_or(false);
    let mut cleared = false;
    for _ in 0..60 {
        sleep_ms(40, cx).await;
        if rt
            .update(cx, |rt, cx| rt.c.read(cx).save_error().is_none())
            .unwrap_or(false)
        {
            cleared = true;
            break;
        }
    }
    let saved = store
        .load()
        .is_ok_and(|s| s.global_settings.free_grid_prefer_direct_swap == want);
    let _ = std::fs::write(
        dir.join("save.csv"),
        format!(
            "check,ok\nfailed_visible,{noticed}\nretained_live,{live}\nretry_cleared,{cleared}\ndisk_matches,{saved}\n"
        ),
    );
}
