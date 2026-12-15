//! Deterministic capture of isolated app windows for visual regression checks.
use super::*;

mod activation;
mod auto;
mod persistence;
mod search;
mod transfer;
mod transitions;
use persistence::{probe_creation, probe_save_retry};
use transfer::probe_file_drop;
use transitions::{probe_motion, probe_tabs};

impl AppRuntime {
    pub(super) fn schedule_shots(&mut self, cx: &mut Cx<'_>) {
        let Some(dir) = self.shot_dir.clone() else {
            // An isolated --startup residency run must follow the normal
            // shutdown path after the external sampler finishes.
            if self.c.read(cx).paths().is_test_mode
                && let Some(seconds) = std::env::var("TUCKDESK_PROBE_IDLE_SECONDS")
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|n| (10..=3600).contains(n))
            {
                self.after(Duration::from_secs(seconds), cx, |rt, cx| rt.quit(cx));
            }
            return;
        };
        let (forced, cap_tabs) = (self.theme_override, self.cap_tabs);
        if !self.c.read(cx).paths().is_test_mode {
            return;
        }
        self.open_console(cx);

        if let Some(f) = self.fixture.clone() {
            for _ in 0..probe_cycles("TUCKDESK_PROBE_DOCUMENTS").unwrap_or(1) {
                self.open_doc(0, f.demo_note_path.clone(), cx);
                self.open_doc(1, f.demo_todo_path.clone(), cx);
            }
        }
        cx.spawn(async move |this, cx| {
            run_screenshot_sweep(&this, &dir, forced, cap_tabs, cx).await
        })
        .detach();
    }
    fn capture_windows(&self, dir: &Path, tag: &str, docs: bool, cx: &Cx<'_>) -> usize {
        let mut n = snap(
            self.w.con.as_ref().and_then(|c| c.2),
            &dir.join(format!("console-{tag}.png")),
        );

        if docs {
            for (k, pfx) in [(0, "note"), (1, "todo")] {
                for (i, &(_, h)) in self.w.docs[k].values().enumerate() {
                    n += snap(h, &dir.join(format!("{pfx}-{i}.png")));
                }
            }
        }
        let c = self.c.read(cx);
        for (i, org) in c.root_organizers().iter().enumerate() {
            let Some(e) = self.w.orgs.get(&org.id) else {
                continue;
            };
            let m = match e.mode {
                PlaceMode::Floating => "floating",
                PlaceMode::Positioned => "positioned",
                PlaceMode::Station => "station",
                PlaceMode::Dock => "dock",
            };
            let st = match (e.mode == PlaceMode::Dock, c.is_organizer_expanded(org.id)) {
                (true, _) => "",
                (false, true) => "-expanded",
                (false, false) => "-compact",
            };
            n += snap(
                e.win.2,
                &dir.join(format!("organizer-{i}-{m}{st}-{tag}.png")),
            );
        }
        n
    }
    fn find_shot_orgs(&self, cx: &Cx<'_>) -> (Option<Uuid>, Option<Uuid>) {
        let c = self.c.read(cx);
        let f = |exp| {
            c.root_organizers()
                .into_iter()
                .find(|o| {
                    o.placement_mode == PlaceMode::Floating && c.is_organizer_expanded(o.id) == exp
                })
                .map(|o| o.id)
        };
        (f(true), f(false))
    }
    fn shot_op(&mut self, id: Uuid, step: &Step, cx: &mut Cx<'_>) -> bool {
        if self.fixture.is_none() {
            return false;
        }
        match *step {
            Step::Collapsible => self.upd(cx, |c, cx| {
                let _ = c.update_organizer(id, |o| o.expansion_mode = ExpMode::Collapsible, cx);
                c.set_organizer_expanded(id, true, cx);
            }),
            Step::CompactList => self.upd(cx, |c, cx| {
                let _ = c.update_organizer(
                    id,
                    |o| {
                        o.expansion_mode = ExpMode::AlwaysExpanded;
                        o.expanded_content_mode = ContentMode::CompactList;
                    },
                    cx,
                );
                c.set_organizer_expanded(id, true, cx);
            }),
            Step::IconMode => {
                let _ = self.upd(cx, |c, cx| {
                    c.update_organizer(id, |o| o.expanded_content_mode = ContentMode::Icon, cx)
                });
            }
            Step::Expand(v) => self.upd(cx, |c, cx| c.set_organizer_expanded(id, v, cx)),
            Step::Sel1(name) => {
                return self
                    .w
                    .orgs
                    .get(&id)
                    .is_some_and(|e| e.win.1.update(cx, |v, cx| v.select_item_by_name(name, cx)));
            }
            Step::Sel(names, hover) => {
                if let Some(e) = self.w.orgs.get(&id) {
                    e.win.1.update(cx, |v, cx| {
                        let _ = v.select_items_by_names(names, cx);
                        v.set_qa_header_hover(hover, cx);
                    });
                }
            }
            Step::Clear => {
                if let Some(e) = self.w.orgs.get(&id) {
                    e.win.1.update(cx, |v, cx| {
                        v.clear_selection(cx);
                        v.set_qa_header_hover(false, cx);
                    });
                }
            }
            Step::Panel(name) => {
                if let Some(e) = self.w.orgs.get(&id) {
                    let _ = e.win.0.update(cx, |_, w, cx| {
                        e.win.1.update(cx, |v, cx| v.qa_panel(name, w, cx))
                    });
                }
            }
            Step::Drop(h) => self.upd(cx, |c, cx| c.set_organizer_drop_hovered(id, h, cx)),
        }
        true
    }
}

enum Step {
    Panel(&'static str),
    Collapsible,
    CompactList,
    IconMode,
    Expand(bool),
    Sel1(&'static str),
    Sel(&'static [&'static str], bool),
    Clear,
    Drop(bool),
}
const DRAWER_STEPS: &[(Step, u64, &str)] = &[
    (Step::Panel("current"), 400, "drawer-search-current"),
    (Step::Panel("all"), 400, "drawer-search-all"),
    (Step::Panel("appearance"), 460, "drawer-appearance"),
    (Step::Panel("close"), 280, ""),
    (Step::Collapsible, 300, ""),
    (
        Step::Sel(&["架构纪要.txt", "设计草图.svg"], true),
        420,
        "drawer-multiselect-hover",
    ),
    (Step::Clear, 350, ""),
    (Step::Expand(false), 950, "drawer-compact-overflow"),
    (Step::CompactList, 950, "drawer-compact-list"),
    (Step::IconMode, 380, ""),
    (Step::Drop(true), 420, "drawer-drop-zone"),
    (Step::Drop(false), 380, ""),
];
fn snap(h: Option<Hwnd>, p: &Path) -> usize {
    usize::from(h.is_some_and(|h| capture_window_png(h, p).is_ok()))
}
async fn run_step(
    rt: &WeakEntity<AppRuntime>,
    id: Uuid,
    step: &Step,
    ms: u64,
    out: Option<PathBuf>,
    cx: &mut AsyncApp,
) -> (bool, usize) {
    if !rt
        .update(cx, |rt, cx| rt.shot_op(id, step, cx))
        .unwrap_or(false)
    {
        return (false, 0);
    }
    sleep_ms(ms, cx).await;
    let n = out.map_or(0, |p| {
        rt.update(cx, |rt, _| {
            snap(rt.w.orgs.get(&id).and_then(|e| e.win.2), &p)
        })
        .unwrap_or(0)
    });
    (true, n)
}
async fn run_screenshot_sweep(
    rt: &WeakEntity<AppRuntime>,
    dir: &Path,
    forced: Option<Appear>,
    cap_tabs: bool,
    cx: &mut AsyncApp,
) {
    sleep_ms(1400, cx).await;
    if std::env::var_os("TUCKDESK_PROBE_AUTO").is_some() {
        auto::probe(rt, dir, cx).await;
        let _ = rt.update(cx, |rt, cx| rt.quit(cx));
        return;
    }
    if let Some(cycles) = probe_cycles("TUCKDESK_PROBE_DISPLAYS") {
        transitions::probe_displays(rt, dir, cycles, cx).await;
        let _ = rt.update(cx, |rt, cx| rt.quit(cx));
        return;
    }
    if let Some(cycles) = probe_cycles("TUCKDESK_PROBE_SEARCH") {
        search::probe_search(rt, dir, cycles, cx).await;
        let _ = rt.update(cx, |rt, cx| rt.quit(cx));
        return;
    }
    if std::env::var_os("TUCKDESK_PROBE_DROP").is_some() {
        let _ = rt.update(cx, |rt, cx| {
            use std::fmt::Write as _;
            if rt.fixture.is_none() {
                return;
            }
            let mut report = String::from("window,hwnd_valid,drop_target_registered\n");
            for (i, o) in rt.c.read(cx).root_organizers().iter().enumerate() {
                let slot = rt.w.orgs.get(&o.id);
                let _ = writeln!(
                    report,
                    "{i},{},{}",
                    slot.and_then(OrgWin::hwnd).is_some(),
                    slot.is_some_and(|s| s.drop_target.is_some())
                );
            }
            let _ = std::fs::write(dir.join("targets.csv"), report);
        });
    }
    type SweepPass = (&'static str, Option<Appear>, u64, bool, bool, bool);
    let passes: &[SweepPass] = match forced {
        Some(Appear::Dark) => &[("dark", None, 0, true, false, true)],
        Some(_) => &[("light", None, 0, true, false, true)],
        None => &[
            ("light", Some(Appear::Light), 450, true, false, true),
            ("dark", Some(Appear::Dark), 650, false, cap_tabs, false),
        ],
    };
    let (mut n, mut exp_id, mut col_id) = (0usize, None, None);
    for (idx, &(tag, pref, wait, docs, reset_tab, restore_col)) in passes.iter().enumerate() {
        if let Some(p) = pref {
            let _ = rt.update(cx, |rt, cx| {
                rt.upd(cx, |c, cx| c.set_appearance(p, None, cx));
                if reset_tab {
                    let _ =
                        rt.w.con
                            .as_ref()
                            .map(|c| select_tab(c, ConsoleTab::System, cx));
                }
            });
            sleep_ms(wait, cx).await;
        }
        let _ = rt.update(cx, |rt, cx| n += rt.capture_windows(dir, tag, docs, cx));
        if cap_tabs {
            for (i, tab) in ConsoleTab::ALL.iter().copied().enumerate() {
                if !rt
                    .update(cx, |rt, cx| {
                        rt.w.con.as_ref().is_some_and(|c| select_tab(c, tab, cx))
                    })
                    .unwrap_or(false)
                {
                    continue;
                }
                sleep_ms(380, cx).await;
                let p = dir.join(format!("console-{:02}-{}-{tag}.png", i + 1, tab.slug()));
                n += rt
                    .update(cx, |rt, _| snap(rt.w.con.as_ref().and_then(|c| c.2), &p))
                    .unwrap_or(0);
                if tab == ConsoleTab::Theme
                    && std::env::var_os("TUCKDESK_PROBE_APPEARANCE").is_some()
                {
                    for (station, solid, tag2) in [
                        (false, false, "drawer"),
                        (true, false, "station"),
                        (true, true, ""),
                        (false, true, ""),
                    ] {
                        let _ = rt.update(cx, |rt, cx| {
                            rt.fixture.as_ref()?;
                            let con = rt.w.con.as_ref()?;
                            con.0
                                .update(cx, |_, w, cx| {
                                    con.1
                                        .update(cx, |v, cx| v.qa_material(station, solid, w, cx))
                                })
                                .ok()
                        });
                        if !tag2.is_empty() {
                            sleep_ms(500, cx).await;
                            let path = dir.join(format!("console-glass-{tag2}-{tag}.png"));
                            n += rt
                                .update(cx, |rt, _| {
                                    snap(rt.w.con.as_ref().and_then(|c| c.2), &path)
                                })
                                .unwrap_or(0);
                        }
                    }
                }
            }
        }
        if idx == 0 {
            (exp_id, col_id) = rt
                .update(cx, |rt, cx| rt.find_shot_orgs(cx))
                .unwrap_or((None, None));
        }
        if let Some(id) = exp_id {
            if let Some(times) = probe_cycles("TUCKDESK_PROBE_TABS") {
                probe_tabs(rt, id, dir, times, cx).await;
            }
            let p = dir.join(format!("organizer-0-selected-{tag}.png"));
            let (ok, k) = run_step(rt, id, &Step::Sel1("架构纪要.txt"), 300, Some(p), cx).await;
            n += k;
            if ok {
                let _ = run_step(rt, id, &Step::Clear, 200, None, cx).await;
            }
            if let Some(times) = probe_cycles("TUCKDESK_PROBE_MOTION") {
                probe_motion(rt, id, dir, times, cx).await;
            }
            for (step, ms, pfx) in DRAWER_STEPS {
                let out = (!pfx.is_empty()).then(|| dir.join(format!("{pfx}-{tag}.png")));
                n += run_step(rt, id, step, *ms, out, cx).await.1;
                if matches!(step, Step::Panel("appearance")) {
                    n += rt
                        .update(cx, |rt, _| {
                            snap(
                                rt.w.editor.as_ref().and_then(|v| v.2),
                                &dir.join(format!("appearance-panel-{tag}.png")),
                            )
                        })
                        .unwrap_or(0);
                    if std::env::var_os("TUCKDESK_PROBE_APPEARANCE").is_some() {
                        for glass in [true, false] {
                            let _ = rt.update(cx, |rt, cx| {
                                if let Some(panel) = &rt.w.editor {
                                    panel.1.update(cx, |v, cx| v.qa_material(glass, cx));
                                }
                            });
                            sleep_ms(620, cx).await;
                            if glass {
                                n += rt
                                    .update(cx, |rt, _| {
                                        snap(
                                            rt.w.editor.as_ref().and_then(|v| v.2),
                                            &dir.join(format!("appearance-glass-{tag}.png")),
                                        ) + snap(
                                            rt.w.orgs.get(&id).and_then(OrgWin::hwnd),
                                            &dir.join(format!("drawer-frost-{tag}.png")),
                                        )
                                    })
                                    .unwrap_or(0);
                            }
                        }
                    }
                }
                if matches!(step, Step::CompactList)
                    && std::env::var_os("TUCKDESK_PROBE_DRAG").is_some()
                {
                    for (op, name) in [
                        ("drag-row", "moving"),
                        ("release-row", "moved"),
                        ("drag-up", "pending"),
                        ("cancel-row", "cancelled"),
                        ("release-row", "released"),
                        ("drag-back", "returning"),
                        ("release-row", "restored"),
                    ] {
                        let path = dir.join(format!("row-{name}-{tag}.png"));
                        n += run_step(rt, id, &Step::Panel(op), 400, Some(path), cx)
                            .await
                            .1;
                    }
                    let _ = run_step(rt, id, &Step::Clear, 200, None, cx).await;
                }
                if matches!(step, Step::CompactList)
                    && let Some(times) = probe_cycles("TUCKDESK_PROBE_REORDER")
                {
                    transitions::probe_reorder(rt, id, dir, times, cx).await;
                }
            }
        }
        if cap_tabs {
            let station = rt
                .update(cx, |rt, cx| {
                    rt.fixture.as_ref()?;
                    rt.c.read(cx)
                        .root_organizers()
                        .iter()
                        .find(|o| o.placement_mode == PlaceMode::Station)
                        .map(|o| o.id)
                })
                .ok()
                .flatten();
            if let Some(id) = station {
                if let Some(times) = probe_cycles("TUCKDESK_PROBE_MOTION") {
                    probe_motion(rt, id, dir, times, cx).await;
                }
                let p = dir.join(format!("station-expanded-{tag}.png"));
                n += run_step(rt, id, &Step::Expand(true), 750, Some(p), cx)
                    .await
                    .1;
                let _ = run_step(rt, id, &Step::Expand(false), 650, None, cx).await;
            }
        }
        if let Some(id) = col_id {
            let p = dir.join(format!("organizer-collapsible-expanded-{tag}.png"));
            n += run_step(rt, id, &Step::Expand(true), 950, Some(p), cx)
                .await
                .1;
            if restore_col {
                let _ = run_step(rt, id, &Step::Expand(false), 950, None, cx).await;
            }
        }
    }
    if std::env::var_os("TUCKDESK_PROBE_DROP").is_some()
        && let Some(id) = exp_id
    {
        probe_file_drop(rt, id, dir, cx).await;
    }
    if std::env::var_os("TUCKDESK_PROBE_OPEN").is_some()
        && let Some(id) = exp_id
    {
        activation::probe_launch(rt, id, dir, cx).await;
    }
    if std::env::var_os("TUCKDESK_PROBE_SAVE").is_some() {
        probe_save_retry(rt, dir, cx).await;
    }
    if std::env::var_os("TUCKDESK_PROBE_CREATE").is_some() {
        probe_creation(rt, dir, cx).await;
    }
    let _ = rt.update(cx, |rt, cx| {
        info!(captured = n, dir = %dir.display(), "screenshot capture sweep complete");
        rt.quit(cx);
    });
}

fn probe_cycles(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()?
        .parse()
        .ok()
        .filter(|n| (1..=500).contains(n))
}
