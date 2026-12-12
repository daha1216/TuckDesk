//! **显示 (Display)** tab — 5 bento cards:
//! 1. 外观与层级  2. 名称文字缩放  3. 统一入口尺寸  4. 原生桌面融合  5. 多屏布局快照.

use chrono::Local;
use gpui_kit::component::select::{Select, SelectEvent};
use tuckpane_core::models::{
    CompactVisualStyle as Style, LayoutSnapshot, OrganizerLimits as Lim,
    OrganizerPlacementMode as Pm,
};
use uuid::Uuid;

use crate::console::prelude::*;
use crate::dialogs::open_text_input_dialog;
use crate::theme::{TuckPaneThemeTokens as Tokens, rgba_u8};

const ICON_ALIGN: u64 = icon_motion_id("console:display:align-grid");
const ICON_TIDY: u64 = icon_motion_id("console:display:tidy-edge");
const ICON_EXPORT: u64 = icon_motion_id("console:display:export-snaps");
const ICON_IMPORT: u64 = icon_motion_id("console:display:import-snaps");

const CN_LO: f32 = Gs::MINIMUM_COMPACT_NAME_SCALE as f32;
const CN_HI: f32 = Gs::MAXIMUM_COMPACT_NAME_SCALE as f32;
const CS_LO: f32 = Lim::MINIMUM_COMPACT_SCALE as f32;
const CS_HI: f32 = Lim::MAXIMUM_COMPACT_SCALE as f32;
const CS_PHI: f32 = Lim::MAXIMUM_POSITIONED_COMPACT_SCALE as f32;
macro_rules! disp_specs {
    ($($item:item)*) => { $($item)* };
}
disp_specs! {
    const SLIDER_CFG: [(f32, f32, f32, f32); 4] = [
        (CN_LO, CN_HI, 0.01, 0.004), (CN_LO, CN_HI, 0.01, 0.004),
        (CS_LO, CS_HI, 0.01, 0.004), (CS_LO, CS_PHI, 0.01, 0.004),
    ];
    const APP_TOGS: [ToggleSpec; 3] = [
        gs_toggle!("disp-hide-collapse", "HideCollapseIndicatorTitle", hide_collapse_indicator),
        gs_toggle!("disp-note-top", "NoteAlwaysOnTopTitle", note_always_on_top),
        gs_toggle!("disp-edge-glow", "EdgeGlowTitle", edge_glow_enabled),
    ];
    const TS_UF: TsSpec = ts_spec!("disp-uniform-floating", "UniformFloatingCompactScaleTitle", use_uniform_floating_compact_scale, "disp-uniform-floating-collapsible", "CompactScaleLabel");
    const TS_UP: TsSpec = ts_spec!("disp-uniform-positioned", "UniformPositionedCompactScaleTitle", use_uniform_positioned_compact_scale, "disp-uniform-positioned-collapsible", "CompactScaleLabel");
    const TOG_SNAP: ToggleSpec = gs_toggle!("disp-snap-desktop-grid", "SnapFloatingToDesktopGridTitle", snap_floating_to_desktop_grid);
    const TOG_MARQ: ToggleSpec = gs_toggle!("disp-marquee-sync", "DesktopMarqueeSelectionTitle", desktop_marquee_selection_enabled);
    const TOG_AUTO: ToggleSpec = gs_toggle!("disp-auto-topology-snap", "LayoutSnapshotsAutoTitle", auto_apply_topology_snapshots);
    const STYLE_CARDS: [(Style, &str, &str); 3] = [
        (Style::GlassTile, "disp-visual-style-glass", "CompactVisualStyleGlassTile"),
        (Style::NativeDesktop, "disp-visual-style-native", "CompactVisualStyleNativeDesktop"),
        (Style::FluentFolder, "disp-visual-style-fluent", "CompactVisualStyleFluentFolder"),
    ];
    fn read_sl(s: &Gs, i: usize) -> f32 {
        match i {
            0 => Gs::normalize_compact_name_scale(s.uniform_floating_compact_name_scale) as f32,
            1 => Gs::normalize_compact_name_scale(s.expanded_name_scale) as f32,
            2 => Gs::normalize_compact_scale(Pm::Floating, s.uniform_floating_compact_scale) as f32,
            _ => Gs::normalize_compact_scale(Pm::Positioned, s.uniform_positioned_compact_scale) as f32,
        }
    }
    fn write_sl(g: &mut Gs, i: usize, v: f64) {
        match i {
            0 => { let n = Gs::normalize_compact_name_scale(v);
                (g.uniform_floating_compact_name_scale, g.uniform_positioned_compact_name_scale) = (n, n); }
            1 => g.expanded_name_scale = Gs::normalize_compact_name_scale(v),
            2 => g.uniform_floating_compact_scale = Gs::normalize_compact_scale(Pm::Floating, v),
            _ => g.uniform_positioned_compact_scale = Gs::normalize_compact_scale(Pm::Positioned, v),
        }
    }
}

pub(crate) struct DisplayPage {
    controller: Ctrl,
    sliders: [Sl; 4],
    snap_sel: Sel<Uuid>,
    selected_snap: Option<Uuid>,
    align_status: Option<String>,
    snap_status: Option<String>,
    icons: IconCueRunner,
    _subscriptions: Vec<Subscription>,
}

impl DisplayPage {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctrl.read(cx);
        let (i18n, s, snaps) = (c.i18n(), c.settings().clone(), c.layout_snapshots());
        let (sliders, mut subs) =
            build_indexed_sliders(&SLIDER_CFG, &s, read_sl, write_sl, &ctrl, w, cx);
        let items = snap_opts(i18n, &snaps);
        let selected_snap = items.first().map(|o| o.value);
        let snap_sel = new_select(items, selected_snap.as_ref(), w, cx);
        subs.push(
            cx.subscribe_in(&snap_sel, w, |t, _, ev: &SelectEvent<Opts<Uuid>>, _, cx| {
                let SelectEvent::Confirm(id) = ev;
                t.selected_snap = *id;
                cx.notify();
            }),
        );
        Self {
            controller: ctrl,
            sliders,
            snap_sel,
            selected_snap,
            align_status: None,
            snap_status: None,
            icons: IconCueRunner::new(),
            _subscriptions: subs,
        }
    }

    pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let (i18n, s, snaps) = (c.i18n(), c.settings().clone(), c.layout_snapshots());
        sync_indexed_sliders(&self.sliders, &SLIDER_CFG, &s, read_sl, w, cx);
        self.refresh_snaps(&snaps, i18n, w, cx);
        cx.notify();
    }

    fn refresh_snaps(
        &mut self,
        snaps: &[LayoutSnapshot],
        i18n: I18n,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = snap_opts(i18n, snaps);
        if self
            .selected_snap
            .is_none_or(|id| !snaps.iter().any(|s| s.id == id))
        {
            self.selected_snap = items.first().map(|o| o.value);
        }
        sync_select_items(&self.snap_sel, items, self.selected_snap.as_ref(), w, cx);
    }

    fn run_snap_action(&mut self, del: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_snap else { return };
        let ek = "LayoutSnapshotsErrorTitle";
        if del {
            let ok = run_ctrl_op(&self.controller, w, cx, ek, |c, cx| {
                c.delete_layout_snapshot(id, cx)
            });
            if ok.is_some() {
                let c = self.controller.read(cx);
                let (i18n, snaps) = (c.i18n(), c.layout_snapshots());
                self.selected_snap = None;
                self.refresh_snaps(&snaps, i18n, w, cx);
                self.snap_status = Some(i18n.get("LayoutSnapshotDeleted").to_string());
            }
        } else if let Some(n) = run_ctrl_op(&self.controller, w, cx, ek, |c, cx| {
            c.restore_layout_snapshot(id, cx)
        }) {
            let i = self.controller.read(cx).i18n();
            self.snap_status = Some(i.format("LayoutSnapshotRestoredFormat", &[&n.to_string()]));
        }
        cx.notify();
    }

    fn handle_transfer(&mut self, export: bool, w: &mut Window, cx: &mut Context<Self>) {
        let cue = pick(export, ICON_EXPORT, ICON_IMPORT);
        let tk = pick(export, "LayoutSnapshotExport", "LayoutSnapshotImport");
        let ek = "LayoutSnapshotsErrorTitle";
        self.icons
            .fire(&self.controller, cue, SemanticIconKind::Nudge, cx);
        cx.notify();
        spawn_path_picker(
            &self.controller,
            tk,
            ek,
            export,
            w,
            cx,
            move |t, res, w, cx| {
                let Ok(path) = res else { return };
                let i18n = t.controller.read(cx).i18n();
                if export {
                    let f = path.join(format!(
                        "tuckpane-layout-snapshots-{}.json",
                        Local::now().format("%Y%m%d-%H%M%S")
                    ));
                    if run_ctrl_op(&t.controller, w, cx, ek, |c, cx| {
                        c.export_layout_snapshots(&f, cx)
                    })
                    .is_some()
                    {
                        t.icons.fire(&t.controller, cue, SemanticIconKind::Pop, cx);
                        t.snap_status = Some(
                            i18n.format("LayoutSnapshotExportedFormat", &[&f.to_string_lossy()]),
                        );
                    }
                } else if let Some(n) = run_ctrl_op(&t.controller, w, cx, ek, |c, cx| {
                    c.import_layout_snapshots(&path, cx)
                }) {
                    let snaps = t.controller.read(cx).layout_snapshots();
                    t.icons.fire(&t.controller, cue, SemanticIconKind::Pop, cx);
                    t.refresh_snaps(&snaps, i18n, w, cx);
                    t.snap_status =
                        Some(i18n.format("LayoutSnapshotImportedFormat", &[&n.to_string()]));
                }
                cx.notify();
            },
        );
    }

    fn open_save_dialog(&self, w: &mut Window, cx: &mut Context<Self>) {
        let i18n = self.controller.read(cx).i18n();
        let def = format!(
            "{} {}",
            i18n.get("LayoutSnapshotDefaultPrefix"),
            Local::now().format("%m-%d %H:%M")
        );
        let (pg, ctrl) = (cx.entity().downgrade(), self.controller.clone());
        let (ttl, pref) = (
            i18n.get("LayoutSnapshotSave").to_string(),
            i18n.get("LayoutSnapshotDefaultPrefix").to_string(),
        );
        let (sv, cn) = (i18n.get("Save").to_string(), i18n.get("Cancel").to_string());
        open_text_input_dialog(w, cx, ttl, pref, &def, sv, cn, move |name, w, cx| {
            let ek = "LayoutSnapshotsErrorTitle";
            let Some(saved) = run_ctrl_op(&ctrl, w, cx, ek, |c, cx| {
                c.save_layout_snapshot(&name, false, cx)
            }) else {
                return;
            };
            let c = ctrl.read(cx);
            let (i18n, snaps) = (c.i18n(), c.layout_snapshots());
            let msg = i18n.format(
                "LayoutSnapshotSavedFormat",
                &[&saved.name, &saved.entries.len().to_string()],
            );
            let _ = pg.update(cx, |pg, cx| {
                pg.selected_snap = Some(saved.id);
                pg.refresh_snaps(&snaps, i18n, w, cx);
                pg.snap_status = Some(msg);
                cx.notify();
            });
        });
    }

    fn render_style_cards(&self, p: PageCtx<'_>, cur: Style, cx: &mut Context<Self>) -> Div {
        let t = p.t;
        let backdrop = pick(
            t.is_dark,
            rgba_u8(20, 25, 36, 1.0),
            rgba_u8(229, 236, 248, 1.0),
        );
        let (hbg, abg, hbd) = (
            t.control_bg_hover,
            t.control_bg_active,
            t.accent.alpha(0.45),
        );
        let mut grid = div()
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(10.0));
        for (st, id, key) in STYLE_CARDS {
            let sel = st == cur;
            let chk = icon_tile(16.0, 8.0, t.accent, Ic::Check, 10.0, t.accent_foreground);
            let chk = chk.absolute().top(px(7.0)).right(px(7.0));
            let lbl = txt(12.0, pick(sel, t.accent, t.ink_primary), p.s(key));
            let lbl = lbl.w_full().text_center().fw(sel).truncate();
            let (cbg, cbd) = (
                pick(sel, t.active_pill, t.sidebar),
                pick(sel, t.accent, t.border),
            );
            let c = card_col(11.0, cbg, cbd, 8.0)
                .id(id)
                .grow()
                .cursor_pointer()
                .relative();
            let c = c.p_(10.0).items_center();
            let c = c.hover(move |s| if sel { s } else { s.bg(hbg).border_color(hbd) });
            let c = c.active(move |s| if sel { s } else { s.bg(abg) });
            let c = c.click(cx, move |t, _, cx| {
                mutate_gs(&t.controller, cx, |g| g.compact_visual_style = st)
            });
            let card = c
                .when(sel, |d| d.child(chk))
                .ch2(render_miniature(t, st, backdrop), lbl);
            grid = grid.child(card);
        }
        col(10.0).py(px(6.0)).ch2(
            txt_m(13.0, t.ink_primary, p.s("CompactVisualStyleTitle")),
            grid,
        )
    }
}

impl Render for DisplayPage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.icons
            .advance(&self.controller, "console.display", w, cx);
        let c = self.controller.read(cx);
        let (tokens, i18n, s, n_snaps) = (
            c.tokens(w),
            c.i18n(),
            c.settings().clone(),
            c.layout_snapshots().len(),
        );
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;

        let t_sw = p.tr("外观与层级", "Appearance & layering", "外観とレイヤー");
        let c_sw = p.card(Ic::Eye, t_sw, APP_TOGS.iter().map(|sp| p.tog(&s, sp)));
        let t_nm = p.tr("名称文字缩放", "Label text scaling", "名前テキストの拡大率");
        let c_nm = p.card(
            Ic::Sparkles,
            t_nm,
            [
                p.sl(
                    "CompactNameScaleTitle",
                    &self.sliders[0],
                    pct(s.uniform_floating_compact_name_scale),
                    176.0,
                ),
                p.sl(
                    "ExpandedNameScaleTitle",
                    &self.sliders[1],
                    pct(s.expanded_name_scale),
                    176.0,
                ),
            ],
        );
        let r_uf = p.tsl(
            &s,
            &TS_UF,
            &self.sliders[2],
            pct(s.uniform_floating_compact_scale),
        );
        let r_up = p.tsl(
            &s,
            &TS_UP,
            &self.sliders[3],
            pct(s.uniform_positioned_compact_scale),
        );
        let c_uni = p.card(Ic::LayoutGrid, p.s("UniformEntrySizes"), [r_uf, r_up]);

        let align_b = p.ibtn(
            &self.icons,
            "disp-align-grid-now",
            Ic::LayoutGrid,
            ICON_ALIGN,
            "DesktopGridAlignNow",
        );
        let align_b = align_b.click(cx, |t, _, cx| {
            t.icons
                .fire(&t.controller, ICON_ALIGN, SemanticIconKind::Pop, cx);
            let n = t.controller.update(cx, |c, cx| c.align_to_desktop_grid(cx));
            let i = t.controller.read(cx).i18n();
            t.align_status = Some(i.format("DesktopGridAlignDoneFormat", &[&n.to_string()]));
            cx.notify();
        });
        let a_row = setting_action_row(t, p.s("ContextAlignToDesktopGrid"), None, align_b);
        let a_note = self
            .align_status
            .clone()
            .map(|st| txt(12.0, t.ink_secondary, st).pb(px(4.0)));
        let align_r = any(col(4.0).child(a_row).opt_child(a_note));
        let t_bl = p.tr(
            "原生桌面融合",
            "Native desktop blending",
            "デスクトップ融合",
        );
        let st_cards = any(self.render_style_cards(p, s.compact_visual_style, cx));
        let c_blend = p.card(
            Ic::Monitor,
            t_bl,
            [
                st_cards,
                p.tog(&s, &TOG_SNAP),
                align_r,
                p.tog(&s, &TOG_MARQ),
            ],
        );

        let s_lbl = match p.lang {
            AppLanguage::ChineseSimplified => format!("{n_snaps} 个快照"),
            AppLanguage::Japanese => format!("{n_snaps} 件"),
            AppLanguage::English => format!("{n_snaps}"),
        };
        let badge = any(status_pill(
            t,
            pick(n_snaps > 0, Spv::Accent, Spv::Neutral),
            s_lbl,
        ));
        let has_sel = self.selected_snap.is_some() && n_snaps > 0;
        let sel_w = Select::new(&self.snap_sel)
            .small()
            .disabled(n_snaps == 0)
            .placeholder(p.s("LayoutSnapshotDefaultPrefix"));
        let res_b = p
            .bs("disp-restore-snap", None, "LayoutSnapshotRestore")
            .disabled(!has_sel);
        let res_b = res_b.click(cx, |t, w, cx| t.run_snap_action(false, w, cx));
        let del_b = p.bg("disp-delete-snap", None, "Delete").disabled(!has_sel);
        let del_b = del_b.click(cx, |t, w, cx| t.run_snap_action(true, w, cx));
        let save_b = p.bp("disp-save-snap", Some(Ic::Plus), "LayoutSnapshotSave");
        let save_b = save_b.click(cx, |t, w, cx| t.open_save_dialog(w, cx));
        let tidy_b = p.ibtn(
            &self.icons,
            "disp-tidy-edge-stack",
            Ic::PanelRight,
            ICON_TIDY,
            "ContextTidyEdgeStack",
        );
        let tidy_b = tidy_b.click(cx, |t, _, cx| {
            t.icons
                .fire(&t.controller, ICON_TIDY, SemanticIconKind::Nudge, cx);
            let n = t.controller.update(cx, |c, cx| c.tidy_edge_stack(None, cx));
            let i = t.controller.read(cx).i18n();
            t.snap_status = Some(i.format("TidyEdgeStackDoneFormat", &[&n.to_string()]));
            cx.notify();
        });
        let exp_b = p.ibtn(
            &self.icons,
            "disp-export-snaps",
            Ic::Download,
            ICON_EXPORT,
            "LayoutSnapshotExport",
        );
        let exp_b = exp_b.click(cx, |t, w, cx| t.handle_transfer(true, w, cx));
        let imp_b = p.ibtn(
            &self.icons,
            "disp-import-snaps",
            Ic::FolderOpen,
            ICON_IMPORT,
            "LayoutSnapshotImport",
        );
        let imp_b = imp_b.click(cx, |t, w, cx| t.handle_transfer(false, w, cx));

        let r1 = row(8.0).ch2(div().grow().child(sel_w), res_b).child(del_b);
        let r2 = row(8.0).flex_wrap().ch2(save_b, tidy_b).ch2(exp_b, imp_b);
        let s_note = self
            .snap_status
            .clone()
            .map(|st| txt(12.0, t.ink_secondary, st));
        let ctrl_box = any(col(10.0).pt(px(4.0)).ch2(r1, r2).opt_child(s_note));
        let t_sn = p.tr(
            "多屏布局快照",
            "Multi-monitor layout snapshots",
            "マルチモニター配置スナップショット",
        );
        let c_snaps = p.card_w(
            Ic::PanelRight,
            t_sn,
            Some(badge),
            8.0,
            [p.tog(&s, &TOG_AUTO), ctrl_box],
        );

        let hdr = p.header(
            "DisplaySettingsTitle",
            "自定义抽屉视觉细节、名称文字与统一入口尺寸、原生桌面融合风格及多屏布局快照",
            "Customize visual details, label and entry sizing, desktop blending style, and multi-monitor layout snapshots",
            "外観の詳細、ラベルと入口サイズ、デスクトップ融合スタイル、マルチモニタースナップショットを設定します",
        );
        page_scroll_shell(
            "console-display-scroll",
            16.0,
            hdr,
            [c_sw, c_nm, c_uni, c_blend, c_snaps].map(any),
        )
    }
}

disp_specs! {
    fn render_miniature(t: &Tokens, style: Style, bg: Hsla) -> Div {
        let grid = |sz: f32, g: f32| {
            let cs = [rgba_u8(59, 130, 246, 0.92), rgba_u8(16, 185, 129, 0.92), rgba_u8(245, 158, 11, 0.92), rgba_u8(139, 92, 246, 0.92)];
            col(g).ch2(row(g).ch2(box_el(sz, sz, 3.0, cs[0]), box_el(sz, sz, 3.0,
                cs[1])), row(g).ch2(box_el(sz, sz, 3.0, cs[2]), box_el(sz, sz, 3.0, cs[3])))
        };
        let bar = div().wh(34.0, 4.0).rounded_full().bg(t.ink_muted.alpha(0.45));
        let sil = match style {
            Style::GlassTile => {
                let (gbg, gbd) = (rgba_u8(255, 255, 255, pick(t.is_dark, 0.11, 0.84)), rgba_u8(255, 255, 255, pick(t.is_dark, 0.22, 0.96)));
                col(5.0).items_center().ch2(box_el(36.0, 36.0, 10.0, gbg).bd(gbd).center_flex().child(grid(9.0, 3.0)), bar)
            }
            Style::NativeDesktop => col(6.0).items_center().ch2(box_el(36.0, 34.0,
                0.0, gpui_kit::transparent_black()).center_flex().child(grid(11.0, 4.0)), bar),
            Style::FluentFolder => {
                let bk = pick(t.is_dark, rgba_u8(217, 155, 38, 1.0), rgba_u8(234, 179, 8, 1.0));
                let fr = pick(t.is_dark, rgba_u8(245, 194, 66, 1.0), rgba_u8(250, 204, 21, 1.0));
                let pp = pick(t.is_dark, rgba_u8(241, 245, 249, 0.92), rgba_u8(255, 255, 255, 0.96));
                let slit = div().wh(16.0, 2.5).rounded_full().bg(rgba_u8(161, 98, 7, 0.35));
                let flap = div().absolute().left_0().right_0().bottom_0().h_(19.0).r(5.0).bg(fr).center_flex().child(slit);
                let paper = div().mx(px(4.0)).mt(px(3.0)).h_(6.0).rounded_t(px(2.0)).bg(pp);
                let body = div().relative().wh(40.0, 26.0).rounded_b(px(6.0)).rounded_tr(px(6.0)).bg(bk).overflow_hidden().ch2(paper, flap);
                let fld = col(0.0).wh(40.0, 34.0).items_start().justify_end().ch2(div().wh(16.0, 5.0).rounded_t(px(3.0)).bg(bk), body);
                col(5.0).items_center().ch2(fld, bar)
            }
        };
        div().w_full().h_(68.0).r(8.0).bg(bg).bd(t.border_subtle).center_flex().child(sil)
    }
    fn snap_opts(i18n: I18n, snaps: &[LayoutSnapshot]) -> Opts<Uuid> {
        snaps.iter().map(|s| {
            let tag = i18n.get(pick(s.is_auto_topology, "LayoutSnapshotAutoTag", "LayoutSnapshotManualTag"));
            let lbl = if s.topology_summary.trim().is_empty() { format!("[{tag}] {}", s.name) } else { format!("[{tag}] {} · {}", s.name, s.topology_summary) };
            SelectOption::new(lbl, s.id)
        }).collect()
    }
}
