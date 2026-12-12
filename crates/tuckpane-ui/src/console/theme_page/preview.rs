//! A fixed illustrative desktop. The panel samples the same coordinates
//! in the blurred landscape. No wallpaper access, per-frame blur or polling.
use super::*;
use crate::theme::{apply_organizer_text_color, hex_rgb, resolve_organizer_surface};
use crate::widgets::{glass_panel_frame, render_doc_card_icon, render_svg_vector_icon};
use gpui_kit::{ObjectFit, RenderImage, StyledImage as _, img};
use std::sync::{Arc, OnceLock};
use tuckpane_core::models::WidgetItemKind as Kind;

const W: f32 = 800.;
const H: f32 = 156.;
const CARD_H: f32 = 118.;
const CARD_W: f32 = 268.;

// The small generated source never leaves the settings window. Share the
// twelve blur steps across both presets and repeated opens of the console.
fn landscape(blur: f32) -> Arc<RenderImage> {
    static SOURCE: OnceLock<image::RgbaImage> = OnceLock::new();
    static LEVELS: [OnceLock<Arc<RenderImage>>; 13] = [const { OnceLock::new() }; 13];
    let level = (blur / 4.).round().clamp(0., 12.) as usize;
    LEVELS[level]
        .get_or_init(|| {
            let source = SOURCE.get_or_init(|| {
                image::RgbaImage::from_fn(400, 78, |x, y| {
                    let x = x as f32 / 399.;
                    let y = y as f32 / 77.;
                    let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
                        std::array::from_fn::<_, 3, _>(|i| a[i] + (b[i] - a[i]) * t.clamp(0., 1.))
                    };
                    // Warm light above overlapping blue ridgelines. Shapes near the
                    // center provide a distinct blur reference even at small sizes.
                    let sun = (1. - ((x - 0.265) * 2.35).abs()).max(0.);
                    let sky = mix([83., 119., 174.], [219., 179., 183.], y * 1.6 + 0.16 * sun);
                    let mut color = mix(sky, [255., 223., 166.], sun * sun * (y + 0.3));
                    for (k, c) in [
                        [148., 144., 176.],
                        [102., 118., 158.],
                        [70., 91., 136.],
                        [41., 64., 108.],
                        [27., 45., 84.],
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let n = k as f32;
                        let ridge = 0.36
                            + 0.119 * n
                            + 0.097 * (8.5 * x + n * 2.1).sin()
                            + 0.068 * (19. * x + n * 1.4).cos()
                            + 0.022 * (47. * x + n * 4.).sin()
                            + 0.009 * (103. * x).cos();
                        let lit = mix(c, [242., 190., 158.], (sun * (4. - n)) * 0.096);
                        let face = mix(lit, [175., 187., 220.], (y - ridge) * 0.49);
                        color = mix(color, face, (y - ridge) * 64. + 0.5);
                    }
                    // RenderImage takes straight BGRA.
                    image::Rgba([color[2] as u8, color[1] as u8, color[0] as u8, 255])
                })
            });
            let pixels = if level == 0 {
                source.clone()
            } else {
                image::imageops::fast_blur(source, level as f32 * 2.)
            };
            Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
        })
        .clone()
}

pub(super) fn render(p: PageCtx<'_>, target: Tt, values: ThemeValues, gs: &Gs) -> AnyEl {
    let mut sf = resolve_organizer_surface(values, gs.edge_glow_enabled, p.t.is_dark);
    apply_organizer_text_color(&mut sf, gs.organizer_text_color);
    let radius = gs.material_radii
        [crate::theme::material_radius_index(target, values.solid_color_mode)]
        as f32;
    let glass = sf.mode == BgMode::Glass;
    let photo = |level| {
        img(landscape(level))
            .wh(W, H)
            .flex_shrink_0()
            .object_fit(ObjectFit::Fill)
    };
    let plate = |x: f32, y: f32, width: f32, height: f32, r: f32, content: Div| {
        let frame = glass_panel_frame(&sf, r, content).size_full();
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .wh(width, height)
            .overflow_hidden()
            .r(r)
            .when(glass && values.blur_strength > 0., |d| {
                let slice = div().absolute().left(px(-x)).top(px(-y)).wh(W, H);
                d.child(slice.child(photo(values.blur_strength as f32 * 24.)))
            })
            .child(frame)
    };
    let art = |i, sz| {
        let dark = sf.is_dark_surface;
        match i {
            0 => any(super::super::brand_mark(sz)),
            1 => render_doc_card_icon(Kind::PortableNote, None, sz, dark),
            2 => render_doc_card_icon(Kind::PortableTodo, None, sz, dark),
            _ => render_svg_vector_icon(sz, p.t, dark),
        }
    };
    let title = p.tr("工作", "Work", "仕事");
    let mut stage = div().relative().wh(W, H).flex_shrink_0().child(photo(0.));
    let y = (H - CARD_H) / 2.;
    if target == Tt::Station {
        let head = row(6.)
            .ch2(
                icon_px(Ic::Inbox, 15., p.t.accent),
                txt_sb(13., sf.ink, p.s("NavStations")),
            )
            .child(txt_m(11., sf.ink_muted, "2"));
        let line = |ic, name: &'static str| {
            row(9.)
                .h_(26.)
                .child(icon_px(ic, 15., p.t.accent))
                .child(txt(12.5, sf.ink, name))
                .child(div().grow())
                .child(icon_px(Ic::Copy, 13., sf.ink_muted))
        };
        let body = col(6.)
            .pad(16., 11.)
            .child(head)
            .child(line(
                Ic::FileText,
                p.tr("设计草图.svg", "Sketch.svg", "スケッチ.svg"),
            ))
            .child(line(
                Ic::Link,
                p.tr("项目资料", "Project notes", "プロジェクト資料"),
            ));
        stage = stage.child(plate((W - CARD_W) / 2., y, CARD_W, CARD_H, radius, body));
    } else {
        let tile = col(4.)
            .size_full()
            .center_flex()
            .child(row(4.).ch2(art(0, 24.), art(1, 24.)))
            .child(
                row(4.).ch2(
                    art(2, 24.),
                    div()
                        .wh(24., 24.)
                        .center_flex()
                        .child(txt_sb(13., sf.ink, "+5")),
                ),
            );
        let tile_x = W / 2. - 193.;
        let caption = div()
            .absolute()
            .left(px(tile_x - 14.))
            .top(px(107.))
            .w_(100.)
            .center_flex()
            .child(txt_sb(12., hex_rgb(0xffffff), title));
        stage = stage
            .child(plate(tile_x, 30., 72., 72., radius.min(23.), tile))
            .child(caption);
        let head = row_b(0.)
            .w_full()
            .child(
                div()
                    .w_(62.)
                    .child(icon_px(Ic::ChevronsUp, 15., sf.ink_muted)),
            )
            .child(txt_sb(13.5, sf.ink, title))
            .child(
                row(9.)
                    .w_(62.)
                    .justify_end()
                    .child(icon_px(Ic::Search, 14., sf.ink_muted))
                    .child(icon_px(Ic::List, 15., sf.ink_muted))
                    .child(icon_px(Ic::Settings, 15., sf.ink_muted)),
            );
        let mut icons = row_b(0.).w_full();
        for (i, name) in [
            "TuckDesk",
            p.tr("便签", "Note", "メモ"),
            p.tr("待办", "Tasks", "タスク"),
            p.tr("草图.svg", "Art.svg", "図.svg"),
        ]
        .into_iter()
        .enumerate()
        {
            icons = icons.child(
                col(4.)
                    .w_(58.)
                    .items_center()
                    .ch2(art(i, 34.), txt(10.5, sf.ink, name)),
            );
        }
        let inner = col(12.).pad(14., 11.).ch2(head, icons);
        stage = stage.child(plate(W / 2. - 75., y, CARD_W, CARD_H, radius, inner));
    }
    any(div()
        .id("theme-live-material-preview")
        .w_full()
        .h_(H)
        .flex_shrink_0()
        .center_flex()
        .r(14.)
        .overflow_hidden()
        .bd(p.t.border)
        .child(stage))
}
