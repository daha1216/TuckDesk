//! End-to-end test of the settings form, file worker and actual 30-second timer.
//! Only run against a newly generated sandbox demo, never the installed profile.
use super::*;
use std::fmt::Write as _;
use std::fs;

fn action(rt: &WeakEntity<AppRuntime>, cx: &mut AsyncApp, step: &str) -> bool {
    rt.update(cx, |rt, cx| {
        let con = rt.w.con.as_ref()?;
        con.0
            .update(cx, |_, w, cx| {
                con.1.update(cx, |v, cx| v.qa_auto(step, w, cx))
            })
            .ok()
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}
async fn shot(rt: &WeakEntity<AppRuntime>, cx: &mut AsyncApp, dir: &Path, label: &str) {
    sleep_ms(400, cx).await;
    let _ = rt.update(cx, |rt, _| {
        snap(
            rt.w.con.as_ref().and_then(|c| c.2),
            &dir.join(format!("auto-{label}.png")),
        )
    });
}
fn finished(rt: &WeakEntity<AppRuntime>, cx: &mut AsyncApp) -> bool {
    rt.update(cx, |rt, cx| rt.c.read(cx).has_auto_organize_undo())
        .unwrap_or(false)
}

pub(super) async fn probe(rt: &WeakEntity<AppRuntime>, dir: &Path, cx: &mut AsyncApp) {
    let Some((paths, root, id, dst)) = rt
        .update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let root = PathBuf::from(std::env::var_os("TUCKPANE_TEST_ROOT")?)
                .canonicalize()
                .ok()?;
            let c = rt.c.read(cx);
            let paths = c.paths().clone();
            let id = c
                .active_organizers()
                .find(|o| o.placement_mode != PlaceMode::Station)?
                .id;
            let dst = c.organizer_storage_path(id)?.canonicalize().ok()?;
            if !paths.is_test_mode
                || !dst.starts_with(&root)
                || !paths.local_root.canonicalize().ok()?.starts_with(&root)
                || !c.state().extensions.scheduled_drawers.is_empty()
            {
                return None;
            }
            if !select_tab(rt.w.con.as_ref()?, ConsoleTab::Auto, cx) {
                return None;
            }
            Some((paths, root, id, dst))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let downloads = root.join("Downloads");
    let folder = root.join("待归档");
    if fs::create_dir(&downloads).is_err() || fs::create_dir(&folder).is_err() {
        return;
    }
    let files = ["项目纪要.pdf", "设计草图.png", "示例安装包.exe"];
    for name in files.into_iter().chain(["未完成.crdownload", "不匹配.bin"]) {
        if fs::write(downloads.join(name), b"sample").is_err() {
            return;
        }
    }
    let mut report = String::from("check,ok\n");
    let mut record = |label: &str, ok: bool| {
        let _ = writeln!(report, "{label},{ok}");
    };
    record("external_defaults_to_links", action(rt, cx, "filters"));
    shot(rt, cx, dir, "simple").await;
    action(rt, cx, "preview");
    for _ in 0..60 {
        sleep_ms(80, cx).await;
        if action(rt, cx, "ready") {
            break;
        }
    }
    record(
        "preview",
        action(rt, cx, "ready")
            && files
                .iter()
                .all(|n| !dst.join(format!("{n}.lnk")).exists() && downloads.join(n).exists()),
    );
    shot(rt, cx, dir, "preview").await;
    action(rt, cx, "run");
    for _ in 0..60 {
        sleep_ms(80, cx).await;
        if finished(rt, cx) {
            break;
        }
    }
    let links = files.iter().all(|n| {
        let src = downloads.join(n);
        let link = dst.join(format!("{n}.lnk"));
        src.is_file()
            && tuckpane_win32::shortcut::inspect_link(&link)
                .ok()
                .and_then(|l| PathBuf::from(l.expanded_target_path).canonicalize().ok())
                .as_ref()
                == Some(&src)
    });
    record(
        "correct_shortcuts",
        links && !dst.join("不匹配.bin.lnk").exists(),
    );
    shot(rt, cx, dir, "results").await;
    action(rt, cx, "undo");
    record(
        "undo_links",
        files
            .iter()
            .all(|n| !dst.join(format!("{n}.lnk")).exists() && downloads.join(n).is_file()),
    );
    let name = "待归档的文件.pdf";
    let file = folder.join(name);
    let target = dst.join(name);
    if fs::write(&file, b"original").is_err() || target.exists() {
        return;
    }
    record("custom_defaults_to_links", action(rt, cx, "custom"));
    shot(rt, cx, dir, "advanced").await;
    record("start", action(rt, cx, "start"));
    let _ = rt.update(cx, |rt, cx| rt.start_organizing_loop(cx));
    shot(rt, cx, dir, "scheduled").await;
    sleep_ms(4600, cx).await;
    let saved = StateStore::new(paths).load().ok();
    record(
        "saved",
        saved.is_some_and(|s| {
            s.extensions.scheduled_drawers.contains(&id)
                && s.extensions
                    .organize_transfers
                    .get(&id)
                    .is_some_and(|p| p.move_originals)
                && s.extensions
                    .custom_sources
                    .get(&id)
                    .and_then(|p| p.canonicalize().ok())
                    .as_ref()
                    == Some(&folder)
        }),
    );
    if fs::write(&file, b"final bytes").is_err() {
        return;
    }
    let changed = Instant::now();
    let mut early = false;
    while changed.elapsed() < Duration::from_secs(55) {
        sleep_ms(200, cx).await;
        if (target.is_file() || !file.is_file()) && changed.elapsed() < Duration::from_secs(30) {
            early = true;
        }
        if finished(rt, cx) && target.is_file() {
            break;
        }
    }
    record("wait_after_edit", !early);
    record(
        "automatic_move",
        !file.exists() && fs::read(&target).is_ok_and(|b| b == b"final bytes"),
    );
    record("stop", action(rt, cx, "stop"));
    action(rt, cx, "undo");
    record(
        "undo_move",
        !target.exists() && fs::read(&file).is_ok_and(|b| b == b"final bytes"),
    );
    shot(rt, cx, dir, "restored").await;
    let _ = fs::write(dir.join("auto.csv"), report);
}
