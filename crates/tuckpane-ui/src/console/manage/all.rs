//! The aggregate form is a view of the active drawers, never a saved template.
use super::*;
use gpui_kit::component::select::Select;

pub(super) const ALL_KEY: usize = usize::MAX;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DrawerSelection {
    Empty,
    One(Uuid),
    All,
}

impl DrawerSelection {
    pub(super) fn single(id: Option<Uuid>) -> Self {
        id.map_or(Self::Empty, Self::One)
    }

    pub(super) fn id(self) -> Option<Uuid> {
        if let Self::One(id) = self {
            Some(id)
        } else {
            None
        }
    }
}

fn common<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn range<'a>(items: impl Iterator<Item = &'a OrgDef>, gs: &Gs, index: usize) -> (f64, f64) {
    items
        .filter(|o| index > 1 || o.expanded_content_mode == Cm::Icon)
        .map(|o| match index {
            2 => gs.resolve_compact_scale(o.placement_mode, o.compact_scale),
            _ => f64::from(read_sl(o, index)),
        })
        .map(|v| (v * 100.).round() / 100.)
        .map(|v| (v, v))
        .reduce(|(lo, hi), (v, _)| (lo.min(v), hi.max(v)))
        .unwrap_or_else(|| {
            let fallback = f64::from(SL_CFG[index].3);
            (fallback, fallback)
        })
}

impl ManagePage {
    pub(super) fn editing_all(&self) -> bool {
        !self.creating && self.category == Tt::Organizer && self.selection == DrawerSelection::All
    }

    pub(super) fn select_drawer(
        &mut self,
        next: DrawerSelection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A click can arrive before the previous name input loses focus.
        if !self.creating
            && self.selection != next
            && let Some(id) = self.selection.id()
        {
            let name = self.name_input.read(cx).value().trim().to_owned();
            if !name.is_empty()
                && self
                    .controller
                    .read(cx)
                    .organizer(id)
                    .is_some_and(|o| o.name != name)
            {
                self.controller.update(cx, |c, cx| {
                    let _ = c.update_organizer(id, |o| o.name = name, cx);
                });
            }
        }
        self.creating = false;
        self.selection = next;
        self.load_form(w, cx);
        cx.notify();
    }

    pub(super) fn load_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let c = self.controller.read(cx);
        let items: Vec<_> = c
            .active_organizers()
            .filter(|o| Kinds::is_regular(o.placement_mode))
            .collect();
        if items.is_empty() {
            self.selection = DrawerSelection::Empty;
            return;
        }
        let max = items
            .iter()
            .map(|o| compact_max(o.placement_mode))
            .fold(Lim::MAXIMUM_COMPACT_SCALE, f64::min);
        let ranges: [_; 5] = std::array::from_fn(|i| range(items.iter().copied(), c.settings(), i));
        let (exp, mode) = (
            common(
                items
                    .iter()
                    .filter(|o| can_enable_permanent(o))
                    .map(|o| o.expansion_mode),
            ),
            common(items.iter().map(|o| o.expanded_content_mode)),
        );
        self.loading_form = true;
        // Keep open dropdowns and the current text query intact on unrelated changes.
        if self.exp_sel.read(cx).selected_value() != exp.as_ref() {
            self.exp_sel.update(cx, |s, cx| {
                let selected = EXP_PAIRS.iter().position(|(_, v)| Some(*v) == exp);
                s.set_selected_index(selected.map(IndexPath::new), w, cx);
            });
        }
        if self.cm_sel.read(cx).selected_value() != mode.as_ref() {
            self.cm_sel.update(cx, |s, cx| {
                let selected = CM_PAIRS.iter().position(|(_, v)| Some(*v) == mode);
                s.set_selected_index(selected.map(IndexPath::new), w, cx);
            });
        }
        for (i, (lo, hi)) in ranges.into_iter().enumerate() {
            let sl = &self.sliders[i];
            let (min, mut limit, step, _, eps) = SL_CFG[i];
            if i == 2 {
                limit = max as f32;
            }
            if i <= 2 {
                sl.update(cx, |s, cx| {
                    s.set_min(min, w, cx);
                    s.set_max(limit, w, cx);
                });
            }
            // Mixed values only position the thumb. Loading the page must not write anything.
            let middle = ((lo + hi) as f32 * 0.5 / step).round() * step;
            sync_slider_value(sl, middle.clamp(min, limit), eps, w, cx);
        }
        self.loading_form = false;
    }

    pub(super) fn apply_all(&mut self, edit: DrawerEdit, w: &mut Window, cx: &mut Context<Self>) {
        let result = run_ctrl_op(
            &self.controller,
            w,
            cx,
            "OrganizerModeErrorTitle",
            |c, cx| c.update_all_drawers(edit, cx),
        );
        if result.is_none() {
            self.load_all(w, cx);
        }
        cx.notify();
    }

    pub(super) fn apply_all_slider(
        &mut self,
        i: usize,
        raw: f64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = match i {
            0 => DrawerEdit::Rows(clamp_dim(raw.round() as i32, false, true)),
            1 => DrawerEdit::Columns(clamp_dim(raw.round() as i32, false, false)),
            2 => {
                let result = run_ctrl_op(
                    &self.controller,
                    w,
                    cx,
                    "OrganizerModeErrorTitle",
                    |c, cx| c.set_all_drawer_compact_scale(raw, cx),
                );
                if result.is_none() {
                    self.load_all(w, cx);
                }
                cx.notify();
                return;
            }
            3 => DrawerEdit::Canvas(raw),
            _ => DrawerEdit::Content(raw),
        };
        self.apply_all(edit, w, cx);
    }

    pub(super) fn all_entry(&self, p: PageCtx<'_>, cx: &mut Context<Self>) -> Div {
        let (t, selected) = (p.t, self.editing_all());
        let fg = pick(selected, t.accent, t.ink_primary);
        let icon = icon_tile(
            26.,
            7.,
            t.accent.alpha(if t.is_dark { 0.22 } else { 0.12 }),
            Ic::Layers,
            14.,
            t.accent,
        );
        let title = p.tr("全部抽屉", "All drawers", "すべての引き出し");
        let subtitle = p.tr(
            "统一调节大小和布局",
            "Adjust sizes and layout",
            "サイズと配置を一括変更",
        );
        let entry = row(9.)
            .id("manage-all-drawers")
            .relative()
            .pad(12., 8.)
            .r(9.)
            .hover_press(selected, t.control_bg_hover, t.control_bg_active)
            .click(cx, |page, w, cx| {
                page.select_drawer(DrawerSelection::All, w, cx)
            })
            .child(measure_bounds_on_prepaint(self.list_pill.rects(), ALL_KEY))
            .child(icon)
            .child(col(2.).grow_clip().ch2(
                txt_sb(12.5, fg, title),
                txt(11., t.ink_secondary, subtitle).truncate(),
            ));
        col(5.).child(entry).child(card_divider(t)).pb(px(2.))
    }

    pub(super) fn all_form(
        &self,
        p: PageCtx<'_>,
        items: &[OrgDef],
        gs: &Gs,
        cx: &mut Context<Self>,
    ) -> AnyEl {
        let t = p.t;
        let count = items.len();
        let grids = items
            .iter()
            .filter(|o| o.expanded_content_mode == Cm::Icon)
            .count();
        let roots = items.iter().filter(|o| can_enable_permanent(o)).count();
        let label = p.tr("统一调节", "Adjust all", "一括設定");
        let badge = p
            .tr("{n} 个抽屉", "{n} drawers", "引き出し {n} 件")
            .replace("{n}", &count.to_string());
        let mut sizes = vec![any(self.render_scale_block(
            p,
            p.s("ItemScaleLabel"),
            range(items.iter(), gs, 4),
            None,
            cx,
        ))];
        let slider = |i: usize, title: String| {
            let (lo, hi) = range(items.iter(), gs, i);
            let value = if lo == hi {
                if i < 2 { lo.to_string() } else { pct(lo) }
            } else if i < 2 {
                format!("{lo}–{hi}")
            } else {
                format!("{:.0}–{:.0}%", lo * 100., hi * 100.)
            };
            any(setting_slider_row(
                t,
                title,
                None,
                &self.sliders[i],
                value,
                false,
                152.,
            ))
        };
        sizes.push(slider(
            2,
            p.tr("收起尺寸", "Tile size", "タイルサイズ").into(),
        ));
        sizes.push(slider(3, p.s("CanvasScaleLabel")));
        if grids > 0 {
            sizes.push(slider(
                0,
                p.tr("图标行数", "Grid rows", "グリッドの行数").into(),
            ));
            sizes.push(slider(
                1,
                p.tr("图标列数", "Grid columns", "グリッドの列数").into(),
            ));
        }
        let sizes = p.card_w(
            Ic::SlidersHorizontal,
            label,
            Some(any(status_pill(t, Spv::Accent, badge))),
            2.,
            sizes,
        );
        let mixed = p.tr("多种设置", "Mixed", "複数の値");
        let mut behavior = vec![any(setting_action_row(
            t,
            p.s("ExpandedContentModeLabel"),
            None,
            div()
                .w_(200.)
                .child(Select::new(&self.cm_sel).small().placeholder(mixed)),
        ))];
        if roots > 0 {
            let hint = (roots < count).then(|| {
                p.tr(
                    "不含嵌套抽屉",
                    "Excludes nested drawers",
                    "入れ子の引き出しを除く",
                )
                .into()
            });
            behavior.push(any(setting_action_row(
                t,
                p.s("ExpansionModeLabel"),
                hint,
                div()
                    .w_(200.)
                    .child(Select::new(&self.exp_sel).small().placeholder(mixed)),
            )));
        }
        let modes = p.card(
            Ic::LayoutGrid,
            p.tr("展开方式", "Expanded view", "展開時の表示"),
            behavior,
        );
        detail_scroll("manage-all-detail-scroll", col(12.).ch2(sizes, modes))
    }
}
