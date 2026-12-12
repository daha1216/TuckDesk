use gpui_kit::component::switch::Switch;

use crate::console::prelude::*;

const H_MIN: f32 = Gs::MINIMUM_HOVER_DELAY_MS as f32;
const H_MAX: f32 = Gs::MAXIMUM_HOVER_DELAY_MS as f32;
const H_STEP: f32 = Gs::HOVER_DELAY_STEP_MS as f32;
const SD_MIN: f32 = Gs::MINIMUM_STATION_ACTIVATION_DISTANCE_DIP as f32;
const SD_MAX: f32 = Gs::MAXIMUM_STATION_ACTIVATION_DISTANCE_DIP as f32;
const SD_ST: f32 = Gs::STATION_ACTIVATION_DISTANCE_STEP_DIP as f32;
const SH_MIN: f32 = Gs::MINIMUM_STATION_HOVER_EXPAND_DELAY_MS as f32;
const SH_MAX: f32 = Gs::MAXIMUM_STATION_HOVER_EXPAND_DELAY_MS as f32;
const SH_ST: f32 = Gs::STATION_HOVER_EXPAND_DELAY_STEP_MS as f32;

macro_rules! inter_specs {
    ($($item:item)*) => { $($item)* };
}
inter_specs! {
    const SLIDER_CFG: [(f32, f32, f32, f32); 6] = [
(1.0, 1.25, 0.01, 0.004),
        (H_MIN, H_MAX, H_STEP, 1.0), (H_MIN, H_MAX, H_STEP, 1.0),
        (SD_MIN, SD_MAX, SD_ST, 0.5), (SH_MIN, SH_MAX, SH_ST, 1.0), (H_MIN, H_MAX, H_STEP, 1.0),
    ];
    const TS_CH: TsSpec = ts_spec!("inter-compact-hover-mag", "CompactHoverMagnificationTitle", compact_hover_magnification_enabled, "inter-compact-hover-collapsible", "HoverMagnificationScaleLabel");

    const TS_EXP: TsSpec = ts_spec!("inter-expand-on-hover", "ExpandOnHoverTitle", expand_on_hover, "inter-hover-expand-collapsible", "HoverExpandDelayLabel");
    const TS_LV: TsSpec = ts_spec!("inter-collapse-on-leave", "CollapseOnPointerLeaveTitle", collapse_on_pointer_leave, "inter-pointer-leave-collapsible", "PointerLeaveCollapseDelayLabel");
    const TOG_FREE: ToggleSpec = gs_toggle!("inter-free-grid-placement", "FreeGridPlacementTitle", free_grid_placement_enabled);
    const BEH_TOGS: [ToggleSpec; 4] = [
        gs_toggle!("inter-collapse-outside", "CollapseOutsideTitle", collapse_on_outside_click),
        gs_toggle!("inter-exclusive-expansion", "ExclusiveExpansionTitle", exclusive_expansion),
        gs_toggle!("inter-window-alignment", "WindowAlignmentTitle", window_alignment_enabled),
        gs_toggle!("inter-remember-expanded-pos", "RememberExpandedOrganizerPositionTitle", remember_expanded_organizer_position),
    ];
    fn read_sl(s: &Gs, i: usize) -> f32 {
        match i {
            0 => Gs::normalize_hover_magnification_scale(s.compact_hover_magnification_scale) as f32,

            1 => Gs::normalize_hover_delay_ms(s.hover_expand_delay_ms) as f32,
            2 => Gs::normalize_hover_delay_ms(s.pointer_leave_collapse_delay_ms) as f32,
            3 => Gs::normalize_station_activation_distance_dip(s.station_activation_distance_dip) as f32,
            4 => Gs::normalize_station_hover_expand_delay_ms(s.station_hover_expand_delay_ms) as f32,
            _ => Gs::normalize_hover_delay_ms(s.station_pointer_leave_collapse_delay_ms) as f32,
        }
    }
    fn write_sl(g: &mut Gs, i: usize, v: f64) {
        let r = v.round() as i32;
        match i {
            0 => g.compact_hover_magnification_scale = Gs::normalize_hover_magnification_scale(v),

            1 => g.hover_expand_delay_ms = Gs::normalize_hover_delay_ms(r),
            2 => g.pointer_leave_collapse_delay_ms = Gs::normalize_hover_delay_ms(r),
            3 => g.station_activation_distance_dip = Gs::normalize_station_activation_distance_dip(r),
            4 => g.station_hover_expand_delay_ms = Gs::normalize_station_hover_expand_delay_ms(r),
            _ => g.station_pointer_leave_collapse_delay_ms = Gs::normalize_hover_delay_ms(r),
        }
    }
}

pub(crate) struct InteractionPage {
    controller: Ctrl,
    sliders: [Sl; 6],

    _subscriptions: Vec<Subscription>,
}

impl InteractionPage {
    pub fn new(ctrl: Ctrl, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let c = ctrl.read(cx);
        let s = c.settings().clone();
        let (sliders, subs) =
            build_indexed_sliders(&SLIDER_CFG, &s, read_sl, write_sl, &ctrl, w, cx);

        Self {
            controller: ctrl,
            sliders,

            _subscriptions: subs,
        }
    }

    pub fn sync_from_controller(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let s = c.settings().clone();
        sync_indexed_sliders(&self.sliders, &SLIDER_CFG, &s, read_sl, w, cx);

        cx.notify();
    }
}

impl Render for InteractionPage {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.controller.read(cx);
        let (tokens, i18n, s) = (c.tokens(w), c.i18n(), c.settings().clone());
        let p = PageCtx::new(&tokens, i18n, &self.controller);
        let t = p.t;
        let ms = |v: i32| i18n.format("MillisecondsFormat", &[&v.to_string()]);
        let sl = |k: &str, i: usize, v: String| p.sl(k, &self.sliders[i], v, 176.0);

        let r_ch = p.tsl(
            &s,
            &TS_CH,
            &self.sliders[0],
            format!("{:.2}×", s.compact_hover_magnification_scale),
        );

        let card_hover = p.card(
            Ic::Sparkles,
            p.tr("悬浮放大", "Hover magnification", "ホバー拡大"),
            [r_ch],
        );

        let (free_on, c_swap) = (s.free_grid_placement_enabled, self.controller.clone());
        let swap_sw =
            Switch::new("inter-free-grid-direct-swap").checked(s.free_grid_prefer_direct_swap);
        let swap_sw = swap_sw.disabled(!free_on).on_change(move |v, _, cx| {
            let n = *v;
            mutate_gs(&c_swap, cx, |g| g.free_grid_prefer_direct_swap = n);
        });
        let swap_bd = pick(
            free_on,
            t.accent.alpha(pick(t.is_dark, 0.35, 0.25)),
            t.border_subtle,
        );
        let swap_lbl = txt_m(
            13.0,
            pick(free_on, t.ink_primary, t.ink_disabled),
            p.s("FreeGridPreferDirectSwapTitle"),
        )
        .grow();
        let swap_r = row_b(16.0)
            .ml(px(6.0))
            .pl(px(14.0))
            .py(px(6.0))
            .border_l_2()
            .border_color(swap_bd);
        let mut beh_rows: Vec<_> = BEH_TOGS.iter().map(|sp| p.tog(&s, sp)).collect();
        beh_rows.push(any(
            col(2.0).ch2(p.tog(&s, &TOG_FREE), swap_r.ch2(swap_lbl, swap_sw))
        ));
        let t_beh = p.tr(
            "窗口与网格行为",
            "Window & grid behavior",
            "ウィンドウとグリッドの動作",
        );
        let card_beh = p.card(Ic::LayoutGrid, t_beh, beh_rows);

        let r_exp = p.tsl(&s, &TS_EXP, &self.sliders[1], ms(s.hover_expand_delay_ms));
        let r_lv = p.tsl(
            &s,
            &TS_LV,
            &self.sliders[2],
            ms(s.pointer_leave_collapse_delay_ms),
        );
        let t_tm = p.tr(
            "普通抽屉悬停计时",
            "Organizer hover timing",
            "通常オーガナイザーのホバー待機",
        );
        let card_time = p.card(Ic::MousePointerClick, t_tm, [r_exp, r_lv]);

        let dip = i18n.format(
            "DipFormat",
            &[&s.station_activation_distance_dip.to_string()],
        );
        let t_st = p.tr(
            "中转站触发灵敏度",
            "Station sensitivity",
            "ステーション感度",
        );
        let card_st = p.card(
            Ic::PanelRight,
            t_st,
            [
                sl("StationActivationDistanceTitle", 3, dip),
                sl(
                    "StationHoverExpandDelayTitle",
                    4,
                    ms(s.station_hover_expand_delay_ms),
                ),
                sl(
                    "StationPointerLeaveCollapseDelayTitle",
                    5,
                    ms(s.station_pointer_leave_collapse_delay_ms),
                ),
            ],
        );

        let hdr = p.header(
            "InteractionTitle",
            "调整抽屉展开、智能吸附、网格摆放与中转站灵敏度。",
            "Adjust drawer behavior, snapping, grid placement and station sensitivity.",
            "引き出し、スナップ、グリッドとステーションの感度を設定します。",
        );
        let secs = [card_hover, card_beh, card_time, card_st].map(any);
        page_scroll_shell("console-interaction-scroll", 16.0, hdr, secs)
    }
}
