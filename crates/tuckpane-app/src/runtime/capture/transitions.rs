use super::*;

/// Only reachable from an explicit screenshot run using the sandbox demo.
pub(super) async fn probe_tabs(
    rt: &WeakEntity<AppRuntime>,
    host: Uuid,
    dir: &Path,
    times: usize,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let pair = rt
        .update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let initial = rt.w.orgs.get(&host)?;
            let other =
                rt.c.read(cx)
                    .drawer_tabs(host)
                    .into_iter()
                    .find(|o| o.id != host)?;
            Some((other.id, initial.hwnd()?, initial.win.1.entity_id()))
        })
        .ok()
        .flatten();
    let Some((other, hwnd, entity)) = pair else {
        return;
    };
    let mut report = String::from("step,same_hwnd,same_view,correct_content,elapsed_ms\n");
    let steps = times * 2;
    for i in 0..steps {
        let target = if i % 2 == 0 { other } else { host };
        let t0 = Instant::now();
        let _ = rt.update(cx, |rt, cx| rt.upd(cx, |c, cx| c.activate_tab(target, cx)));
        let outcome = loop {
            sleep_ms(8, cx).await;
            let ready = rt
                .update(cx, |rt, cx| {
                    let win = rt.w.orgs.get(&target)?;
                    Some((
                        win.hwnd()? == hwnd,
                        win.win.1.entity_id() == entity,
                        win.win.1.read(cx).organizer_id() == target
                            && !rt
                                .w
                                .orgs
                                .contains_key(&if target == host { other } else { host }),
                    ))
                })
                .ok()
                .flatten();
            if let Some(status) = ready {
                break status;
            }
            if t0.elapsed() > Duration::from_secs(1) {
                break (false, false, false);
            }
        };
        let _ = writeln!(
            report,
            "{i},{},{},{},{:.3}",
            outcome.0,
            outcome.1,
            outcome.2,
            t0.elapsed().as_secs_f64() * 1000.
        );
        if i < 2 {
            sleep_ms(300, cx).await;
            let _ = rt.update(cx, |rt, _| {
                snap(
                    rt.w.orgs.get(&target).and_then(OrgWin::hwnd),
                    &dir.join(format!("tabs-{i}.png")),
                )
            });
        } else {
            sleep_ms(20, cx).await;
        }
    }
    let _ = std::fs::write(dir.join("tabs.csv"), report);
    sleep_ms(300, cx).await;
}

/// Observe actual GPUI renders without forcing redraws. Frame captures are deliberately
/// done in separate cycles so PrintWindow and PNG encoding never pollute the timing run.
pub(super) async fn probe_motion(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    dir: &Path,
    times: usize,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let station = rt
        .update(cx, |rt, cx| {
            rt.c.read(cx)
                .organizer(id)
                .is_some_and(|o| o.placement_mode == PlaceMode::Station)
        })
        .unwrap_or_default();
    let prepare = if station {
        Step::Expand(true)
    } else {
        Step::Collapsible
    };
    if !run_step(rt, id, &prepare, 370, None, cx).await.0 {
        return;
    }
    let mut report = String::from("cycle,opening,elapsed_ms,phase,moving,cloaked\n");
    let captures: &[f32] = if !station && std::env::var_os("TUCKDESK_PROBE_FRAMES").is_some() {
        &[0.05, 0.22, 0.44, 0.65, 0.82, 0.96, 1.002]
    } else {
        &[]
    };
    for i in 0..(times + captures.len()) {
        for opening in [false, true] {
            let t0 = Instant::now();
            let _ = rt.update(cx, |rt, cx| rt.shot_op(id, &Step::Expand(opening), cx));
            let mut last = None;
            let mut captured = false;
            loop {
                sleep_ms(1, cx).await;
                let sample = rt
                    .update(cx, |rt, cx| {
                        let win = rt.w.orgs.get(&id)?;
                        let (phase, moving) = win.win.1.read(cx).qa_transition();
                        Some((phase, moving, win.cloaked, win.hwnd()?))
                    })
                    .ok()
                    .flatten();
                let Some((phase, moving, cloaked, hwnd)) = sample else {
                    return;
                };
                let elapsed = t0.elapsed().as_secs_f64() * 1000.;
                let key = (phase.to_bits(), moving, cloaked);
                if i < times && last != Some(key) {
                    let _ = writeln!(
                        report,
                        "{i},{opening},{elapsed:.3},{phase:.6},{moving},{cloaked}"
                    );
                }
                last = Some(key);
                if i >= times && opening && !captured && !cloaked && phase >= captures[i - times] {
                    snap(
                        Some(hwnd),
                        &dir.join(format!("frame-{}-{phase:.3}.png", i - times)),
                    );
                    captured = true;
                }
                if (!moving && !cloaked && phase == if opening { 1. } else { 0. })
                    || elapsed > 1300.
                {
                    break;
                }
            }
            sleep_ms(100, cx).await;
        }
    }
    let name = if station {
        "station-motion.csv"
    } else {
        "motion.csv"
    };
    let _ = std::fs::write(dir.join(name), report);

    // Reverse while the drawer is still in the union canvas. Wait beyond
    // the oldest watchdog before checking the final viewport, hit box and phase.
    let mut report =
        String::from("expanded,interrupted,settled,hwnd,viewport,hit_bounds,visible\n");
    for target in [false, true] {
        let mut interrupted = 0;
        for (open, ms) in [(target, 62), (!target, 42), (target, 850)] {
            run_step(rt, id, &Step::Expand(open), ms, None, cx).await;
            if ms < 850
                && rt
                    .update(cx, |rt, cx| {
                        rt.w.orgs
                            .get(&id)
                            .is_some_and(|e| e.win.1.read(cx).qa_transition().1)
                    })
                    .unwrap_or_default()
            {
                interrupted += 1;
            }
        }
        let _ = rt.update(cx, |rt, cx| {
            let c = rt.c.read(cx);
            let e = rt.w.orgs.get(&id)?;
            let (phase, moving) = e.win.1.read(cx).qa_transition();
            let settled = !moving
                && !rt.w.trans.contains_key(&id)
                && c.is_organizer_expanded(id) == target
                && phase == if target { 1. } else { 0. };
            let actual = get_window_bounds(e.hwnd()?).ok()?;
            let hit = c.organizer_window_rect(id) == Some(actual);
            let expected = org_phys_rect(
                c.organizer(id)?,
                target,
                c.settings(),
                0,
                &collect_core_displays(),
            )
            .0;
            let matches = actual == expected;
            let visible = !e.cloaked;
            let viewport = e
                .win
                .0
                .update(cx, |_, w, _| {
                    let size = w.viewport_size();
                    let scale = w.scale_factor();
                    ((f32::from(size.width) * scale) - actual.width() as f32).abs() <= 1.
                        && ((f32::from(size.height) * scale) - actual.height() as f32).abs() <= 1.
                })
                .unwrap_or(false);
            let _ = writeln!(
                report,
                "{target},{interrupted},{settled},{matches},{viewport},{hit},{visible}"
            );
            Some(())
        });
    }
    let name = if station {
        "station-reversal.csv"
    } else {
        "reversal.csv"
    };
    let _ = std::fs::write(dir.join(name), report);
}

/// A completed adjacent swap followed by an Escape and a late button-up.
/// Check the full order, including untouched items, against the original snapshot.
pub(super) async fn probe_reorder(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    dir: &Path,
    times: usize,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let inspect = |cx: &mut AsyncApp| {
        rt.update(cx, |rt, cx| {
            rt.fixture.as_ref()?;
            let rows = &rt.c.read(cx).folder_snapshot(id)?.items;
            let drag = rt.w.orgs.get(&id)?.win.1.read(cx).qa_drag_target();
            Some((
                rows.iter()
                    .map(|item| item.relative_name.clone())
                    .collect::<Vec<_>>(),
                drag,
            ))
        })
        .ok()
        .flatten()
    };
    let Some((mut expected, _)) = inspect(cx) else {
        return;
    };
    if expected.len() < 4 {
        return;
    }
    let mut report = String::from(
        "step,projected,reordered,esc_projected,cancelled,late_release_ignored
",
    );
    for step in 0..times {
        let (action, pair) = if step % 2 == 0 {
            ("drag-row", (1, 2))
        } else {
            ("drag-back", (2, 1))
        };
        run_step(rt, id, &Step::Clear, 5, None, cx).await;
        run_step(rt, id, &Step::Panel(action), 32, None, cx).await;
        let projected =
            inspect(cx).is_some_and(|(order, drag)| order == expected && drag == Some(pair));
        run_step(rt, id, &Step::Panel("release-row"), 50, None, cx).await;
        expected.swap(1, 2);
        let unchanged = |cx: &mut AsyncApp| {
            inspect(cx).is_some_and(|(order, drag)| order == expected && drag.is_none())
        };
        let reordered = unchanged(cx);
        run_step(rt, id, &Step::Clear, 5, None, cx).await;
        run_step(rt, id, &Step::Panel("drag-up"), 32, None, cx).await;
        let esc_projected =
            inspect(cx).is_some_and(|(order, drag)| order == expected && drag == Some((2, 0)));
        run_step(rt, id, &Step::Panel("cancel-row"), 20, None, cx).await;
        let cancelled = unchanged(cx);
        run_step(rt, id, &Step::Panel("release-row"), 32, None, cx).await;
        let late_release = unchanged(cx);
        let _ = writeln!(
            report,
            "{step},{projected},{reordered},{esc_projected},{cancelled},{late_release}"
        );
    }
    run_step(rt, id, &Step::Clear, 160, None, cx).await;
    let _ = std::fs::write(dir.join("reorder.csv"), report);
}

pub(super) async fn probe_displays(
    rt: &WeakEntity<AppRuntime>,
    dir: &Path,
    cycles: usize,
    cx: &mut AsyncApp,
) {
    use std::fmt::Write as _;
    let displays = enumerate_displays().unwrap_or_default();
    let Some(primary) = displays.iter().find(|d| d.is_primary) else {
        return;
    };
    let Some(other) = displays
        .iter()
        .find(|d| !d.is_primary && d.dpi_x != primary.dpi_x)
    else {
        return;
    };
    let Some((id, hwnd)) = rt
        .update(cx, |rt, cx| {
            let c = rt.c.read(cx);
            if !c.paths().is_test_mode {
                return None;
            }
            let id = c
                .root_organizers()
                .into_iter()
                .find(|o| {
                    o.placement_mode == PlaceMode::Positioned && !c.is_organizer_expanded(o.id)
                })?
                .id;
            Some((id, rt.w.orgs.get(&id)?.hwnd()?))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    let mut report = String::from(
        "round,dpi,held_dx,held_dy,final_dx,final_dy,width,height,display_matched,hwnd_reused\n",
    );
    for cycle in 0..cycles {
        for target in [other, primary] {
            let sc = target.scale_factor();
            let origin = Pt::new(
                target.work_area.left + (88. * sc).round() as i32,
                target.work_area.top + (130. * sc).round() as i32,
            );
            let point = Pt::new(
                origin.x + (20. * sc).round() as i32,
                origin.y + (24. * sc).round() as i32,
            );
            let Some(held) = rt
                .update(cx, |rt, cx| {
                    let w = &rt.w.orgs.get(&id)?.win;
                    w.0.update(cx, |_, window, cx| {
                        w.1.update(cx, |v, cx| v.qa_drag_to_display(point, window, cx))
                    })
                    .ok()
                    .flatten()
                })
                .ok()
                .flatten()
            else {
                return;
            };
            sleep_ms(120, cx).await;
            let Ok(r) = get_window_bounds(hwnd) else {
                return;
            };
            let (matched, same) = rt
                .update(cx, |rt, cx| {
                    let right = rt
                        .c
                        .read(cx)
                        .organizer_for_window(id)
                        .and_then(|o| o.position)
                        .is_some_and(|p| p.monitor_device == target.device_name)
                        && display_from_window(hwnd).is_ok_and(|d| d.hmonitor == target.hmonitor);
                    (
                        right,
                        rt.w.orgs.get(&id).and_then(OrgWin::hwnd) == Some(hwnd),
                    )
                })
                .unwrap_or_default();
            let _ = writeln!(
                report,
                "{cycle},{},{},{},{},{},{},{},{matched},{same}",
                target.dpi_x,
                held.left - origin.x,
                held.top - origin.y,
                r.left - origin.x,
                r.top - origin.y,
                r.width(),
                r.height()
            );
        }
    }
    let _ = std::fs::write(dir.join("displays.csv"), report);
}
