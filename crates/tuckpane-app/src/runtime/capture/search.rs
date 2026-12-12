//! Search latency measured on an isolated, pre-seeded directory. Verify
//! matching rows and a native readback change below the animated header.
use super::*;
use std::fmt::Write as _;

type Frame = (u32, u32, Vec<u8>);

fn results_changed(a: &Frame, b: &Frame) -> bool {
    if (a.0, a.1) != (b.0, b.1) {
        return false;
    }
    let skip = a.0 * (a.1 / 6) * 4;
    let end = (a.0 * a.1) * 4 * 4 / 5;
    a.2[skip as usize..end as usize] != b.2[skip as usize..end as usize]
}

pub(super) async fn probe_search(
    rt: &WeakEntity<AppRuntime>,
    dir: &Path,
    cycles: usize,
    cx: &mut AsyncApp,
) {
    let Some((id, hwnd)) = rt
        .update(cx, |rt, cx| {
            let id = rt.find_shot_orgs(cx).0?;
            Some((id, rt.w.orgs.get(&id)?.hwnd()?))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    for _ in 0..100 {
        if rt
            .update(cx, |rt, cx| {
                rt.c.read(cx)
                    .folder_snapshot(id)
                    .is_some_and(|sn| sn.items.len() >= 10000)
            })
            .unwrap_or(false)
        {
            break;
        }
        sleep_ms(50, cx).await;
    }
    let mut report =
        String::from("scope,round,cold,focused,total,hits,correct,submit_ms,rows_ms,changed_ms\n");
    for (scope, all) in [("current", false), ("all", true)] {
        for round in 0..=cycles {
            let i = round * 13 % 10000;
            let name = ["山海", "青禾", "清晨", "新月"][i % 4];
            let query = format!("{name} {i:04}");
            let before = capture_window_bgra(hwnd).ok();
            let at = Instant::now();
            let focused = rt
                .update(cx, |rt, cx| {
                    let e = rt.w.orgs.get(&id)?;
                    e.win
                        .0
                        .update(cx, |_, w, cx| {
                            e.win
                                .1
                                .update(cx, |v, cx| v.qa_search_input(&query, all, w, cx))
                        })
                        .ok()
                })
                .ok()
                .flatten()
                .unwrap_or(false);
            let submit = at.elapsed().as_secs_f64() * 1000.;
            let mut rows = None;
            let mut changed = None;
            while at.elapsed() < Duration::from_millis(2000) {
                sleep_ms(2, cx).await;
                if rows.is_none()
                    && let Some(r) = rt
                        .update(cx, |rt, cx| {
                            rt.w.orgs.get(&id)?.win.1.read(cx).qa_search_results(&query)
                        })
                        .ok()
                        .flatten()
                {
                    rows = Some((r, at.elapsed()));
                }
                if rows.is_some()
                    && let (Some(a), Ok(b)) = (&before, capture_window_bgra(hwnd))
                    && results_changed(a, &b)
                {
                    changed = Some(at.elapsed());
                    break;
                }
            }
            let ((total, hits, first), elapsed) = rows.unwrap_or_default();
            let correct =
                first == format!("{query}.txt") && hits == if all && i == 0 { 2 } else { 1 };
            let _ = writeln!(
                report,
                "{scope},{round},{},{focused},{total},{hits},{correct},{submit:.2},{:.2},{:.2}",
                round == 0,
                elapsed.as_secs_f64() * 1000.,
                changed.map_or(-1., |d| d.as_secs_f64() * 1000.)
            );
            if round == 0 {
                sleep_ms(220, cx).await;
                snap(Some(hwnd), &dir.join(format!("search-{scope}.png")));
                if total < 10000 {
                    break;
                }
            }
            sleep_ms(22, cx).await;
        }
        let _ = std::fs::write(dir.join("search.csv"), &report);
    }
}
