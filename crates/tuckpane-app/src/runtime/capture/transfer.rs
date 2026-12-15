use super::*;

/// Drive the actual IDropTarget with files generated inside the demo only.
pub(super) async fn probe_file_drop(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    dir: &Path,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let Some((station, desktop, dest, initial, root, original_hwnd)) = rt
        .update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let c = rt.c.read(cx);
            let station = c
                .root_organizers()
                .into_iter()
                .find(|o| o.placement_mode == PlaceMode::Station)?
                .id;
            let root = std::env::var_os("TUCKPANE_TEST_ROOT").map(PathBuf::from)?;
            let dest = c.organizer_storage_path(id)?;
            let desktop = c.paths().desktop_root.clone();
            if !c.paths().is_test_mode
                || !desktop.starts_with(&root)
                || !dest.starts_with(&root)
                || c.state().extensions.move_on_drop
                || !dest
                    .canonicalize()
                    .ok()?
                    .starts_with(root.canonicalize().ok()?)
            {
                return None;
            }
            Some((
                station,
                desktop,
                dest,
                c.state().station_items(station).len(),
                root,
                rt.w.orgs.get(&id)?.hwnd()?,
            ))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let name = format!("隔离测试-{}.txt", Uuid::new_v4());
    let from = desktop.join(&name);
    let to = dest.join(&name);
    let _ = std::fs::create_dir_all(&desktop);
    let mut log = String::from("target,accepted,saved,original_correct\n");
    let bytes = b"TuckDesk drag probe";
    if std::fs::write(&from, bytes).is_err() {
        return;
    }
    for (target, source, label) in [(id, &from, "drawer"), (station, &to, "station")] {
        let accepted = rt
            .update(cx, |rt, _| {
                let reg = rt.w.orgs.get(&target)?.drop_target.as_ref()?;
                let expected = if target == id {
                    DropEffect::Copy
                } else {
                    DropEffect::Link
                };
                reg.probe_drop(std::slice::from_ref(source), DropEffect::None, expected)
                    .inspect_err(|e| warn!(error=%e,"file drop probe"))
                    .ok()
            })
            .ok()
            .flatten()
            .unwrap_or(false);
        let mut saved = false;
        for _ in 0..50 {
            sleep_ms(40, cx).await;
            saved = rt
                .update(cx, |rt, cx| {
                    let c = rt.c.read(cx);
                    if target == id {
                        c.folder_snapshot(id)
                            .is_some_and(|f| f.items.iter().any(|item| item.relative_name == name))
                    } else {
                        c.state().station_items(station).len() == initial + 1
                    }
                })
                .unwrap_or(false);
            if saved || !accepted {
                break;
            }
        }
        let correct = std::fs::read(&from).is_ok_and(|v| v == bytes)
            && std::fs::read(&to).is_ok_and(|v| v == bytes);
        let _ = writeln!(log, "{label},{accepted},{saved},{correct}");
    }
    let other = rt
        .update(cx, |rt, cx| {
            let c = rt.c.read(cx);
            let other = c
                .root_organizers()
                .into_iter()
                .find(|o| o.id != id && o.placement_mode == PlaceMode::Floating)?
                .id;
            let folder = c.organizer_storage_path(other)?;
            folder
                .canonicalize()
                .ok()?
                .starts_with(root.canonicalize().ok()?)
                .then_some((other, folder))
        })
        .ok()
        .flatten();
    if let Some((other, folder)) = other {
        let delivered = folder.join(&name);
        let sent = rt
            .update(cx, |rt, _| {
                let reg = rt.w.orgs.get(&other)?.drop_target.as_ref()?;
                let hwnd = rt.w.orgs.get(&id)?.hwnd()?;
                reg.probe_drawer_drop(std::slice::from_ref(&to), hwnd, id.as_u128())
                    .ok()
            })
            .ok()
            .flatten()
            .unwrap_or(false);
        for _ in 0..50 {
            sleep_ms(40, cx).await;
            if rt
                .update(cx, |rt, cx| !rt.c.read(cx).transfer_active())
                .unwrap_or(true)
            {
                break;
            }
        }
        let moved = !to.exists() && std::fs::read(&delivered).is_ok_and(|a| a == bytes);
        let _ = writeln!(log, "drawer-to-drawer,{sent},{moved},{}", !to.exists());
        if moved {
            let undone = rt
                .update(cx, |rt, cx| {
                    rt.upd(cx, |c, cx| c.undo_auto_organize(cx) == Ok(1))
                })
                .unwrap_or(false);
            let _ = writeln!(
                log,
                "undo,{undone},{},{}",
                !delivered.exists(),
                std::fs::read(&to).is_ok_and(|a| a == bytes)
            );
        }
    }
    // Use one live HWND for all cases. Exercise both defaults, their temporary
    // overrides and the installer exception with real Shell data objects.
    let downloads = root.join(format!("外部文件-{}", Uuid::new_v4()));
    if std::fs::create_dir(&downloads).is_err() {
        return;
    }
    use DropEffect::{Copy, Link, Move};
    let cases = [
        ("external-copy.txt", false, DropEffect::None, Copy),
        ("shift-move.txt", false, Move, Move),
        ("external-move.txt", true, DropEffect::None, Move),
        ("ctrl-copy.txt", true, Copy, Copy),
        ("alt-link.txt", true, Link, Link),
        ("program.msi", true, DropEffect::None, Link),
        ("copy-again.txt", false, DropEffect::None, Copy),
    ];
    let Some(store) = rt
        .update(cx, |rt, cx| StateStore::new(rt.c.read(cx).paths().clone()))
        .ok()
    else {
        return;
    };
    let mut previous = false;
    for (name, move_on_drop, modifier, expected) in cases {
        let src = downloads.join(name);
        let dst = if expected == Link {
            dest.join(format!("{name}.lnk"))
        } else {
            dest.join(name)
        };
        if std::fs::write(&src, bytes).is_err() || dst.exists() {
            return;
        }
        let _ = rt.update(cx, |rt, cx| {
            rt.upd(cx, |c, cx| c.set_move_on_drop(move_on_drop, cx))
        });
        sleep_ms(80, cx).await;
        let accepted = rt
            .update(cx, |rt, cx| {
                let window = rt.w.orgs.get(&id)?;
                if window.hwnd()? != original_hwnd
                    || rt.c.read(cx).state().extensions.move_on_drop != move_on_drop
                {
                    return None;
                }
                window
                    .drop_target
                    .as_ref()?
                    .probe_drop(std::slice::from_ref(&src), modifier, expected)
                    .ok()
            })
            .ok()
            .flatten()
            .unwrap_or(false);
        for _ in 0..75 {
            sleep_ms(40, cx).await;
            if dst.exists()
                && rt
                    .update(cx, |rt, cx| !rt.c.read(cx).transfer_active())
                    .unwrap_or(false)
            {
                break;
            }
        }
        let saved = if expected == Link {
            tuckpane_win32::shortcut::inspect_link(&dst)
                .ok()
                .and_then(|l| PathBuf::from(l.expanded_target_path).canonicalize().ok())
                .is_some_and(|p| Some(p) == src.canonicalize().ok())
        } else {
            std::fs::read(&dst).is_ok_and(|v| v == bytes)
        };
        let correct = if expected == Move {
            !src.exists()
        } else {
            std::fs::read(&src).is_ok_and(|v| v == bytes)
        };
        let undone = saved
            && rt
                .update(cx, |rt, cx| {
                    rt.upd(cx, |c, cx| c.undo_auto_organize(cx) == Ok(1))
                })
                .unwrap_or(false);
        let restored = undone && !dst.exists() && std::fs::read(&src).is_ok_and(|v| v == bytes);
        let mut persisted = move_on_drop == previous;
        if !persisted {
            for _ in 0..40 {
                sleep_ms(100, cx).await;
                if store.load().is_ok_and(|state| {
                    state.organizers.iter().any(|o| o.id == id)
                        && state.extensions.move_on_drop == move_on_drop
                }) {
                    persisted = true;
                    break;
                }
            }
        }
        previous = move_on_drop;
        let _ = writeln!(
            log,
            "{name},{accepted},{},{}",
            saved && persisted,
            correct && restored
        );
    }
    let _ = std::fs::write(dir.join("drop.csv"), log);
}
