use super::*;

/// Drive the actual IDropTarget with files generated inside the demo only.
pub(super) async fn probe_file_drop(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    dir: &Path,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let Some((station, desktop, dest, initial)) = rt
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
            if !c.paths().is_test_mode || !desktop.starts_with(&root) || !dest.starts_with(root) {
                return None;
            }
            Some((
                station,
                desktop,
                dest,
                c.state().station_items(station).len(),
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
                reg.probe_drop(std::slice::from_ref(source))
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
        let correct = !from.exists() && std::fs::read(&to).is_ok_and(|v| v == bytes);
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
            Some((other, c.organizer_storage_path(other)?))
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
    let _ = std::fs::write(dir.join("drop.csv"), log);
}
