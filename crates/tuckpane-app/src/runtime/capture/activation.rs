//! Native activation smoke test. Only a private demo shortcut to this binary
//! with --smoke-check is ever opened. No user file or association is modified.
use super::*;
use std::fmt::Write as _;
use tuckpane_win32::{shell_launch::launch_with_shell, shortcut::create_shortcut};

struct Call {
    began: Instant,
    returned: Instant,
    accepted: bool,
}

fn press(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    link: &Path,
    second: bool,
    cx: &mut AsyncApp,
) -> bool {
    rt.update(cx, |rt, cx| {
        let entry = rt.w.orgs.get(&id)?;
        entry
            .win
            .0
            .update(cx, |_, w, cx| {
                entry
                    .win
                    .1
                    .update(cx, |v, cx| v.qa_press_link(link, second, w, cx))
            })
            .ok()
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

pub(super) async fn probe_launch(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    dir: &Path,
    cx: &mut AsyncApp,
) {
    let Some((hwnd, link, reduced)) = rt
        .update(cx, |rt, cx| {
            let fixture = rt.fixture.as_ref()?;
            let c = rt.c.read(cx);
            let target = c.organizer_storage_path(id)?;
            if !c.paths().is_test_mode || !target.starts_with(&fixture.root) {
                return None;
            }
            Some((
                rt.w.orgs.get(&id)?.hwnd()?,
                target.join("TuckDesk.lnk"),
                c.settings().reduce_motion,
            ))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if link.try_exists().unwrap_or(true)
        || create_shortcut(&link, &exe, Some("--smoke-check"), exe.parent(), None, 0).is_err()
    {
        return;
    }
    let mut report = String::from(
        "case,selected,changed_ms,shell_start_ms,shell_return_ms,accepted,calls,pending,other_selected,stayed_open\n",
    );
    let (tx, rx) = async_channel::unbounded();
    let path = link.clone();
    let fail_next = Arc::new(AtomicBool::new(false));
    let inject_failure = fail_next.clone();
    let _ = rt.update(cx, |rt, cx| {
        rt.upd(cx, |c, cx| {
            c.set_capture_launcher(Some(Arc::new(move |request| {
                if request != path {
                    return Err("unexpected sandbox target".into());
                }
                let began = Instant::now();
                let result = if inject_failure.swap(false, Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(820));
                    Err("模拟打开失败".to_string())
                } else {
                    launch_with_shell(request, None)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                };
                let _ = tx.try_send(Call {
                    began,
                    returned: Instant::now(),
                    accepted: result.is_ok(),
                });
                result
            })));
            c.refresh_organizer_items(id, cx);
        })
    });
    for (label, mode) in [
        ("grid", Some(Step::IconMode)),
        ("list", Some(Step::CompactList)),
        ("failure", None),
        ("retry", None),
        ("reduced", Some(Step::IconMode)),
    ] {
        let fail = label == "failure";
        let retry = label == "retry";
        if label == "reduced" {
            let _ = rt.update(cx, |rt, cx| {
                rt.upd(cx, |c, cx| {
                    c.mutate_state(cx, |s| s.global_settings.reduce_motion = true)
                })
            });
        }
        if let Some(step) = mode {
            run_step(rt, id, &step, 460, None, cx).await;
        }
        fail_next.store(fail, Ordering::Relaxed);
        let mut selected = true;
        if !retry {
            run_step(rt, id, &Step::Clear, 120, None, cx).await;
            selected = press(rt, id, &link, false, cx);
            sleep_ms(185, cx).await;
            snap(Some(hwnd), &dir.join(format!("open-{label}-press.png")));
        }
        let before = capture_window_bgra(hwnd).ok();
        let t0 = Instant::now();
        if retry {
            let _ = rt.update(cx, |rt, cx| rt.shot_op(id, &Step::Panel("retry-open"), cx));
        } else {
            selected &= press(rt, id, &link, true, cx);
        }
        // Report the first changed native-window readback, not monitor latency.
        let mut changed = None;
        while t0.elapsed() < Duration::from_millis(160) {
            sleep_ms(3, cx).await;
            if let (Some(a), Ok(b)) = (&before, capture_window_bgra(hwnd))
                && *a != b
            {
                changed = Some(t0.elapsed());
                break;
            }
        }
        sleep_ms(72_u64.saturating_sub(t0.elapsed().as_millis() as u64), cx).await;
        snap(Some(hwnd), &dir.join(format!("open-{label}.png")));
        let mut other = false;
        let mut pending = false;
        if fail {
            sleep_ms(520_u64.saturating_sub(t0.elapsed().as_millis() as u64), cx).await;
            pending = rt
                .update(cx, |rt, cx| rt.c.read(cx).launch_pending(&link))
                .unwrap_or(false);
            snap(Some(hwnd), &dir.join("open-waiting.png"));
            other = rt
                .update(cx, |rt, cx| rt.shot_op(id, &Step::Sel1("架构纪要.txt"), cx))
                .unwrap_or(false);
            sleep_ms(100, cx).await;
            snap(Some(hwnd), &dir.join("open-other.png"));
        }
        for _ in 0..100 {
            if !rx.is_empty() {
                break;
            }
            sleep_ms(20, cx).await;
        }
        sleep_ms(350, cx).await;
        if fail || retry {
            snap(Some(hwnd), &dir.join(format!("open-{label}-end.png")));
        }
        let calls = rx.len();
        let call = rx.try_recv().ok();
        while rx.try_recv().is_ok() {}
        let stayed = rt
            .update(cx, |rt, cx| rt.c.read(cx).is_organizer_expanded(id))
            .unwrap_or(false);
        let elapsed = |x: Instant| x.saturating_duration_since(t0).as_secs_f64() * 1000.;
        let (a, b, accepted) = call.map_or((-1., -1., false), |s| {
            (elapsed(s.began), elapsed(s.returned), s.accepted)
        });
        let frame = changed.map_or(-1., |d| d.as_secs_f64() * 1000.);
        let _ = writeln!(
            report,
            "{label},{selected},{frame:.3},{a:.3},{b:.3},{accepted},{calls},{pending},{other},{stayed}"
        );
    }
    let _ = std::fs::write(dir.join("launch.csv"), report);
    let _ = std::fs::remove_file(&link);
    let _ = rt.update(cx, |rt, cx| {
        rt.upd(cx, |c, cx| {
            c.set_capture_launcher(None);
            c.clear_error(cx);
            c.mutate_state(cx, |s| s.global_settings.reduce_motion = reduced);
            c.refresh_organizer_items(id, cx);
        })
    });
}
