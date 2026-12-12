//! Pure native GPUI `.tucknote` rich-text & inline-image editor (zero WebView2).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::{
    AnyElement, AppContext as _, Bounds, ClipboardEntry, ClipboardItem, Context, Entity,
    Focusable as _, FontWeight, Hsla, ImageFormat, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Render, RenderImage, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Subscription, Window, canvas, div, fill, img, point, px, size,
    transparent_black,
};
use tuckpane_core::documents::{
    DocumentStore, InlineImage, NOTE_MAX_HTML_LENGTH, NoteBlock, NoteDoc, NoteInline,
    PortableNoteDocument,
};
use tuckpane_core::i18n::I18n;
use tuckpane_core::models::NoteTheme;
use tuckpane_win32::shell_ops::{FilePickerOptions, pick_single_file};
use tuckpane_win32::window::hwnd_from_window_handle;
use uuid::Uuid;

use crate::controller::{AppController, AppEvent};
use crate::motion::{self, SemanticIconKind, icon_motion_id};
use crate::productivity::{
    PortableDocActions, PortableDocKind, PortableDocShell, SaveStatus, UiExt as _, any, cbox,
    clamp_zoom_font_size, col, d_hex, decode_data_url_to_render_image,
    detect_supported_image_format, encode_image_bytes_to_data_url, fid, ibtn, icon_px, load_doc,
    lstr, pick, red_a, row, row_b, scroll_list, scroll_shell, solid_colors, subscribe_title_rename,
    tip, tog_btn, tr,
};
use crate::theme::{ResolvedNotePalette, hex_rgb, resolve_note_palette, rgba_u8};

macro_rules! note_doc_codecs {
    ($($item:item)*) => { $($item)* };
}

const MAX_IMG_BYTES: usize = 16 * 1024 * 1024;
const IMG_STEP_PX: i32 = 40;
const IMG_MIN_W: u32 = 60;
const IMG_MAX_W: u32 = 1200;
const EDITOR_TOP_PAD: f32 = 4.0;
const NOTE_ICON_RULED: u64 = icon_motion_id("note:titlebar:ruled");
const NOTE_ICON_PIN: u64 = icon_motion_id("note:titlebar:pin");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextBlockKind {
    Paragraph,
    Heading(u8),
    BulletList,
    NumberedList,
}

struct TextBlockState {
    id: Uuid,
    kind: TextBlockKind,
    textarea: Entity<TextareaState>,
    chars: usize,
    _selection: Subscription,
    _sub: Subscription,
}
struct ImageBlockState {
    id: Uuid,
    inline: InlineImage,
    render_image: Option<Arc<RenderImage>>,
    nat_w: u32,
    nat_h: u32,
}
enum NoteEditorBlock {
    Text(TextBlockState),
    Image(ImageBlockState),
}
impl NoteEditorBlock {
    fn id(&self) -> Uuid {
        match self {
            Self::Text(t) => t.id,
            Self::Image(i) => i.id,
        }
    }
}

struct EditCtx {
    p: ResolvedNotePalette,
    i18n: I18n,
    fs: f32,
    lh: f32,
    dpi: f64,
    ruled: bool,
    multi: bool,
    wash: Hsla,
}

pub struct NoteWindowView {
    shell: PortableDocShell,
    document: PortableNoteDocument,
    body_dirty: bool,
    blocks: Vec<NoteEditorBlock>,
    focused_block_id: Option<Uuid>,
    selected_image_id: Option<Uuid>,
    picking_image: bool,
    show_format: bool,
    _subscriptions: Vec<Subscription>,
}

impl NoteWindowView {
    pub fn new(
        ctrl: Entity<AppController>,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let result = DocumentStore::load_note(&path);
        Self::from_loaded(ctrl, path, result, w, cx)
    }
    pub fn from_loaded(
        ctrl: Entity<AppController>,
        path: PathBuf,
        result: Result<PortableNoteDocument, tuckpane_core::documents::DocumentError>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let c = ctrl.read(cx);
        let (i18n, theme) = (c.i18n(), c.settings().note_theme);
        let (mut doc, err) = load_doc(&path, i18n, "PortableNoteOpenErrorFormat", result, || {
            PortableNoteDocument::new(theme)
        });
        doc.font_size = clamp_zoom_font_size(doc.font_size);
        let shell = PortableDocShell::new(ctrl.clone(), path, err, true, w, cx);
        let subs = vec![
            subscribe_title_rename(&shell.title_input, w, cx),
            cx.subscribe_in(&ctrl, w, |v, ctrl, ev: &AppEvent, w, cx| match ev {
                AppEvent::FileMoved(old, new) => v.follow_file_move(old, new, w, cx),
                AppEvent::StateChanged | AppEvent::LanguageChanged(_) => {
                    v.shell
                        .sync_topmost(ctrl.read(cx).settings().note_always_on_top, w);
                    let ph = v.placeholder(cx);
                    if let Some(t) = v.first_text() {
                        t.textarea.update(cx, |i, cx| i.set_placeholder(ph, w, cx));
                    }
                    cx.notify();
                }
                AppEvent::AppearanceChanged(_) => cx.notify(),
                _ => {}
            }),
        ];
        let rich = doc.to_rich_doc();
        let mut view = Self {
            shell,
            document: doc,
            body_dirty: false,
            blocks: Vec::new(),
            focused_block_id: None,
            selected_image_id: None,
            picking_image: false,
            show_format: false,
            _subscriptions: subs,
        };
        view.populate_blocks(&rich, w, cx);
        view
    }

    note_doc_codecs! {
        pub fn path(&self) -> &PathBuf { &self.shell.path }
        fn placeholder(&self, cx: &Context<Self>) -> SharedString { tr(self.shell.i18n(cx), "NotePlaceholder") }
        fn first_text(&self) -> Option<&TextBlockState> {
            self.blocks.iter().find_map(|b| match b { NoteEditorBlock::Text(t) => Some(t), _ => None })
        }
        fn populate_blocks(&mut self, doc: &NoteDoc, w: &mut Window, cx: &mut Context<Self>) {
            self.blocks.clear();
            let (ph, mut first) = (self.placeholder(cx), true);
            for seg in note_doc_to_segments(doc) {
                let blk = match seg {
                    DocSegment::Text(kind, text) => {
                        let slot = first.then(|| { first = false; ph.clone() });
                        NoteEditorBlock::Text(self.new_text_block(kind, text, slot, w, cx))
                    }
                    DocSegment::Image(inline) => {
                        let dec = decode_data_url_to_render_image(&inline.src, cx.svg_renderer());
                        let (render_image, nat_w, nat_h) = dec.map_or((None, 260, 180), |(r, w, h)| (Some(r), w, h));
                        NoteEditorBlock::Image(ImageBlockState { id: Uuid::new_v4(), inline, render_image, nat_w, nat_h })
                    }
                };
                self.blocks.push(blk);
            }
            self.ensure_non_empty(w, cx);
        }
        fn ensure_non_empty(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            if self.blocks.is_empty() {
                let blk = self.new_text_block(TextBlockKind::Paragraph, "", Some(self.placeholder(cx)), w, cx);
                self.focused_block_id = Some(blk.id);
                self.blocks.push(NoteEditorBlock::Text(blk));
            } else if self.focused_block_id.is_none() {
                self.focused_block_id = self.first_text().map(|t| t.id);
            }
        }
        fn new_text_block(&self, kind: TextBlockKind, init: impl Into<Formatted>,
            ph: Option<SharedString>, w: &mut Window, cx: &mut Context<Self>) -> TextBlockState {
            let (id, text) = (Uuid::new_v4(), init.into());
            let textarea = cx.new(|cx| {
                let mut st = TextareaState::new(w, cx).soft_wrap(true).auto_grow(1, 200);
                if let Some(p) = ph { st = st.placeholder(p); }
                if !text.text.is_empty() { st.set_value(text.text, w, cx); }
                if !text.marks.is_empty() { st.set_decorations(text.marks,cx); }
                st
            });
            let chars=count_text(&textarea.read(cx).value());
            let _sub = cx.subscribe_in(&textarea, w, move |v, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Focus => { (v.focused_block_id, v.selected_image_id) = (Some(id), None); cx.notify(); }
                InputEvent::Change => {
                    if let Some(NoteEditorBlock::Text(t))=v.blocks.iter_mut().find(|block|block.id()==id){
                        t.chars=count_text(&input.read(cx).value());
                    }
                    v.show_format=false;
                    v.schedule_save(cx);
                },
                _ => {}
            });
            let mut last = 0..0;
            let _selection = cx.observe(&textarea, move |v, input, cx| {
                if v.focused_block_id != Some(id) { return; }
                let next = input.read(cx).selected_range();
                if last != next && (!last.is_empty() || !next.is_empty()) { cx.notify(); }
                last = next;
            });
            TextBlockState { id, kind, textarea, chars, _sub, _selection }
        }
        fn insert_text(&mut self, pos: usize, kind: TextBlockKind, w: &mut Window, cx: &mut Context<Self>) {
            let blk = self.new_text_block(kind, "", None, w, cx);
            let (id, fh) = (blk.id, blk.textarea.focus_handle(cx));
            self.blocks.insert(pos.min(self.blocks.len()), NoteEditorBlock::Text(blk));
            self.focused_block_id = Some(id); fh.focus(w, cx); self.schedule_save(cx);
        }
        fn set_or_append_kind(&mut self, kind: TextBlockKind, w: &mut Window, cx: &mut Context<Self>) {
            if let Some(fid) = self.focused_block_id
                && let Some(pos) = self.blocks.iter().position(|b| b.id() == fid)
                && let NoteEditorBlock::Text(blk) = &mut self.blocks[pos]
            {
                if blk.kind == kind {
                    if blk.textarea.read(cx).selected_range().is_empty(){
                        self.insert_text(pos + 1, kind, w, cx);
                    }
                }
                else { blk.kind = kind; self.schedule_save(cx); }
                return;
            }
            self.insert_text(self.blocks.len(), kind, w, cx);
        }
        fn img_err(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
            self.shell.error_message = Some(self.shell.i18n(cx).get(key).to_string());
            cx.notify(); false
        }
        fn insert_img_bytes(&mut self, fmt: ImageFormat, bytes: &[u8], alt: String, w: &mut Window, cx: &mut Context<Self>) -> bool {
            if bytes.len() > MAX_IMG_BYTES { return self.img_err("NoteTooLarge", cx); }
            let Some(url) = encode_image_bytes_to_data_url(fmt, bytes) else { return self.img_err("NoteImagePasteError", cx); };
            let Some((ri, nat_w, nat_h)) = decode_data_url_to_render_image(&url, cx.svg_renderer()) else { return self.img_err("NoteImagePasteError", cx); };
            let id = Uuid::new_v4();
            let idx = self.focused_block_id.and_then(|f| self.blocks.iter().position(|b| b.id() == f)).map_or(self.blocks.len(), |i| i + 1);
            let inline = InlineImage { src: url, alt, width_px: Some(nat_w.clamp(IMG_MIN_W, 300)), height_px: None };
            self.blocks.insert(idx, NoteEditorBlock::Image(ImageBlockState { id, inline, render_image: Some(ri), nat_w, nat_h }));
            self.selected_image_id = Some(id);
            if self.blocks.get(idx + 1).is_none_or(|b| !matches!(b, NoteEditorBlock::Text(_))) {
                let tr = self.new_text_block(TextBlockKind::Paragraph, "", None, w, cx);
                self.blocks.insert(idx + 1, NoteEditorBlock::Text(tr));
            }
            self.shell.error_message = None; self.schedule_save(cx); true
        }
        fn insert_img_file(&mut self, path: &Path, w: &mut Window, cx: &mut Context<Self>) -> bool {
            let Ok(meta) = fs::metadata(path) else { return self.img_err("NoteImagePasteError", cx); };
            if meta.len() as usize > MAX_IMG_BYTES { return self.img_err("NoteTooLarge", cx); }
            let Ok(bytes) = fs::read(path) else { return self.img_err("NoteImagePasteError", cx); };
            let Some(fmt) = detect_supported_image_format(Some(path), &bytes) else { return self.img_err("NoteImagePasteError", cx); };
            let alt = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.shell.i18n(cx).get("NotePastedImage").to_string());
            self.insert_img_bytes(fmt, &bytes, alt, w, cx)
        }
        fn pick_image(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            if self.picking_image { return; }
            self.picking_image = true;
            let owner = hwnd_from_window_handle(w).ok();
            let title = lstr(self.shell.controller.read(cx).language(), ["插入图片", "画像を挿入", "Insert Image"]).to_string();
            let opts = FilePickerOptions { title: Some(title), ok_button_label: None };
            cx.spawn_in(w, async move |this, cx| {
                let res = cx.background_executor().spawn(async move { pick_single_file(owner, &opts).map_err(|e| e.to_string()) }).await;
                let _ = this.update_in(cx, |v, w, cx| {
                    v.picking_image = false;
                    match res {
                        Ok(Some(p)) => { v.insert_img_file(&p, w, cx); }
                        Err(e) => { v.shell.error_message = Some(e); cx.notify(); }
                        Ok(None) => {}
                    }
                });
            }).detach();
        }
        fn paste_item(&mut self, item: &ClipboardItem, w: &mut Window, cx: &mut Context<Self>) -> bool {
            let (alt, mut ok) = (self.shell.i18n(cx).get("NotePastedImage").to_string(), false);
            for entry in item.entries() {
                match entry {
                    ClipboardEntry::Image(im) => {
                        let fmt = detect_supported_image_format(None, im.bytes()).unwrap_or(im.format());
                        ok |= self.insert_img_bytes(fmt, im.bytes(), alt.clone(), w, cx);
                    }
                    ClipboardEntry::ExternalPaths(ps) => {
                        for p in ps.paths() {
                            if detect_supported_image_format(Some(p), &[]).is_some() {
                                ok |= self.insert_img_file(p, w, cx); }
                        }
                    }
                    _ => {}
                }
            }
            ok
        }
        fn resize_img(&mut self, id: Uuid, delta: i32, cx: &mut Context<Self>) {
            if let Some(NoteEditorBlock::Image(im)) = self.blocks.iter_mut().find(|b| b.id() == id) {
                let cur = im.inline.width_px.unwrap_or_else(|| im.nat_w.clamp(IMG_MIN_W, 320)) as i32;
                im.inline.width_px = Some((cur + delta).clamp(IMG_MIN_W as i32, IMG_MAX_W as i32) as u32);
                im.inline.height_px = None; self.selected_image_id = Some(id); self.schedule_save(cx);
            }
        }
    }

    fn render_toolbar(
        &self,
        p: &ResolvedNotePalette,
        i18n: I18n,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let act_k = self.focused_block_id.and_then(|f| {
            self.blocks.iter().find_map(|b| match b {
                NoteEditorBlock::Text(t) if t.id == f => Some(t.kind),
                _ => None,
            })
        });
        let (lang, sol) = (i18n.language(), solid_colors(*p));
        let mut bar = row_b(4.).w_full().px(px(16.)).h_(40.).flex_shrink_0();
        let sel = self
            .active_text()
            .map(|t| t.read(cx))
            .filter(|t| !t.selected_range().is_empty());
        if sel.is_none() {
            let count: usize = self
                .blocks
                .iter()
                .filter_map(|b| match b {
                    NoteEditorBlock::Text(t) => Some(t.chars),
                    _ => None,
                })
                .sum();
            let status = match self.shell.save_status {
                SaveStatus::Idle | SaveStatus::Saved => {
                    format!("{} {}", count, lstr(lang, ["字", "文字", "chars"]))
                }
                SaveStatus::Saving => lstr(lang, ["正在保存…", "保存中…", "Saving…"]).into(),
                SaveStatus::Error => lstr(lang, ["保存失败", "保存エラー", "Save failed"]).into(),
            };
            let mut controls = row(3.);
            if self.selected_image_id.is_none() {
                let toggle = tog_btn(
                    "note-fmt-toggle".into(),
                    (26., 25., 6.),
                    self.show_format,
                    &sol,
                )
                .child(icon_px(IconName::CaseSensitive, 16., p.muted))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.show_format = !v.show_format;
                    cx.notify();
                }));
                controls = controls.child(tip(
                    toggle,
                    lstr(lang, ["段落格式", "段落の書式", "Paragraph style"]).into(),
                ));
            }
            if !self.show_format || self.selected_image_id.is_some() {
                let c = [p.muted, sol.wash, p.text];
                let add = ibtn("note-insert-image-btn".into(), 26., IconName::ImagePlus, c)
                    .on_click(cx.listener(|v, _, w, cx| v.pick_image(w, cx)));
                let paste = ibtn(
                    "note-paste-image-btn".into(),
                    26.,
                    IconName::ClipboardPaste,
                    c,
                )
                .on_click(cx.listener(|v, _, w, cx| {
                    if !cx
                        .read_from_clipboard()
                        .is_some_and(|c| v.paste_item(&c, w, cx))
                    {
                        v.img_err("NoteImagePasteError", cx);
                    }
                }));
                controls = controls.ch2(
                    tip(
                        add,
                        lstr(lang, ["插入图片", "画像を挿入", "Insert image"]).into(),
                    ),
                    tip(paste, tr(i18n, "NotePastedImage")),
                );
                let label = div().tab_nums().fg_sz(11.5, p.muted).child(status);
                return any(bar.ch2(controls, label));
            }
            bar = bar.child(controls);
        }
        let kinds = [
            (
                TextBlockKind::Paragraph,
                "note-fmt-p",
                IconName::Pilcrow,
                lstr(lang, ["正文", "本文", "Body"]),
            ),
            (
                TextBlockKind::Heading(1),
                "note-fmt-h1",
                IconName::Heading1,
                "H1",
            ),
            (
                TextBlockKind::Heading(2),
                "note-fmt-h2",
                IconName::Heading2,
                "H2",
            ),
            (
                TextBlockKind::BulletList,
                "note-fmt-ul",
                IconName::List,
                lstr(lang, ["无序列表", "箇条書き", "Bullets"]),
            ),
            (
                TextBlockKind::NumberedList,
                "note-fmt-ol",
                IconName::ListOrdered,
                lstr(lang, ["有序列表", "番号リスト", "Numbered"]),
            ),
        ];
        let mut left = row(2.0);
        if let Some(editor) = sel {
            let selection = editor.selected_range();
            let choices = [
                (
                    Emphasis::Bold,
                    IconName::Bold,
                    "note-bold",
                    ["加粗", "太字", "Bold"],
                ),
                (
                    Emphasis::Italic,
                    IconName::Italic,
                    "note-italic",
                    ["斜体", "斜体", "Italic"],
                ),
            ]
            .map(|(kind, ic, id, labels)| {
                (
                    kind,
                    ic,
                    id,
                    labels,
                    kind.active(editor.decorations(), selection.clone()),
                )
            });
            for (kind, ic, id, labels, active) in choices {
                let control = tog_btn(id.into(), (26.0, 22.0, 5.0), active, &sol).child(icon_px(
                    ic,
                    13.0,
                    pick(active, p.accent, p.muted),
                ));
                left = left.child(
                    tip(control, lstr(lang, labels).into()).on_click(cx.listener(
                        move |v, _, w, cx| {
                            v.format_selection(kind, w, cx);
                        },
                    )),
                );
            }
        }
        for (k, id, ic, lbl) in kinds {
            let act = act_k == Some(k);
            let b = tog_btn(id.into(), (24.0, 22.0, 5.0), act, &sol);
            let b = b.child(icon_px(ic, 12.5, pick(act, p.accent, p.muted)));
            left = left.child(tip(b, lbl.into()).on_click(cx.listener(move |v, _, w, cx| {
                v.show_format = false;
                v.set_or_append_kind(k, w, cx);
                if let Some(editor) = v.active_text() {
                    editor.focus_handle(cx).focus(w, cx);
                }
                cx.notify();
            })));
        }
        any(bar.justify_center().child(left))
    }

    fn render_editor(
        &self,
        p: &ResolvedNotePalette,
        i18n: I18n,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fs = self.document.font_size as f32;
        let lh = (fs * InlineImage::RULED_LINE_HEIGHT_RATIO as f32)
            .round()
            .max(18.0);
        let ec = EditCtx {
            p: *p,
            i18n,
            fs,
            lh,
            dpi: f64::from(w.scale_factor()),
            ruled: self.document.show_ruled_lines,
            multi: self.blocks.len() > 1,
            wash: solid_colors(*p).wash,
        };
        let mut col_el = scroll_list(
            "note-editor-blocks",
            &self.shell.scroll_handle,
            17.0,
            0.0,
            if ec.ruled { 0. } else { 4. },
        );
        col_el = col_el.pt(px(EDITOR_TOP_PAD)).pb(px(28.0));
        for block in &self.blocks {
            col_el = match block {
                NoteEditorBlock::Text(tb) => col_el.child(self.render_text(tb, &ec, cx)),
                NoteEditorBlock::Image(ib) => col_el.child(self.render_image(ib, &ec, cx)),
            };
        }
        let overlay = ec.ruled.then(|| {
            let (color, sh) = (p.ruled_line, self.shell.scroll_handle.clone());
            let c = canvas(
                |_, _, _| {},
                move |b: Bounds<gpui_kit::Pixels>, _, w, _| {
                    let mut y = f32::from(b.top())
                        + EDITOR_TOP_PAD
                        + 6.0
                        + f32::from(sh.offset().y).rem_euclid(lh);
                    if y < f32::from(b.top()) + 4.0 {
                        y += lh;
                    }
                    while y < f32::from(b.bottom()) {
                        w.paint_quad(fill(
                            Bounds::new(
                                point(b.left() + px(18.), px(y)),
                                size((b.size.width - px(36.)).max(px(0.)), px(0.65)),
                            ),
                            color,
                        ));
                        y += lh;
                    }
                },
            );
            any(c.absolute().inset_0().size_full())
        });
        scroll_shell(col_el, &self.shell.scroll_handle, overlay)
    }

    fn render_text(&self, tb: &TextBlockState, c: &EditCtx, cx: &mut Context<Self>) -> AnyElement {
        let (bid, weak) = (tb.id, cx.entity().downgrade());
        let (bfs, bw) = match tb.kind {
            TextBlockKind::Heading(1) => ((c.fs * 1.42).min(38.0), FontWeight::BOLD),
            TextBlockKind::Heading(2) => ((c.fs * 1.24).min(34.0), FontWeight::SEMIBOLD),
            TextBlockKind::Heading(_) => ((c.fs * 1.12).min(30.0), FontWeight::SEMIBOLD),
            _ => (c.fs, FontWeight::NORMAL),
        };
        let val = tb.textarea.read(cx).value();
        let n_lines = val.split('\n').count().max(1);
        let empty = c.multi && val.trim().is_empty() && self.focused_block_id == Some(bid);
        let gutter = matches!(
            tb.kind,
            TextBlockKind::BulletList | TextBlockKind::NumberedList
        )
        .then(|| {
            let ord = tb.kind == TextBlockKind::NumberedList;
            let m = col(0.0).flex_shrink_0().pt(px(2.0)).line_height(px(c.lh));
            let m = m.fg_sz(pick(ord, bfs * 0.92, bfs), c.p.accent);
            let mut m = if ord {
                m.min_w(px(22.0)).items_end().pr(px(4.0))
            } else {
                m.w_(16.0).items_center()
            };
            for n in 1..=n_lines {
                m = m.child(if ord { format!("{n}.") } else { "•".into() });
            }
            m
        });
        let ed = Textarea::new(&tb.textarea)
            .appearance(false)
            .bordered(false)
            .w_full();
        let ed = ed
            .txt(bfs, bw, c.p.text)
            .line_height(px(c.lh))
            .on_paste(move |clip, w, cx| {
                let mut ok = false;
                let _ = weak.update(cx, |v, cx| ok = v.paste_item(clip, w, cx));
                ok
            });
        let del = empty.then(|| {
            ibtn(
                fid("note-del-blk", bid),
                20.0,
                IconName::X,
                [c.p.muted, c.wash, c.p.muted],
            )
            .mt(px(3.0))
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.blocks.len() > 1 {
                    v.blocks.retain(|b| b.id() != bid);
                    if v.focused_block_id == Some(bid) {
                        v.focused_block_id = v.first_text().map(|t| t.id);
                    }
                    v.schedule_save(cx);
                }
            }))
        });
        let r = div()
            .id(fid("note-text", bid))
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(4.0));
        let mut text = col(3.0).grow().child(ed);
        if self.focused_block_id == Some(bid) && self.selected_image_id.is_none() {
            for (index, url) in web_links(&val).into_iter().enumerate() {
                let target = url.to_owned();
                let link = row(4.0)
                    .id(fid("note-link", format_args!("{bid}-{index}")))
                    .cursor_pointer()
                    .text_color(c.p.accent)
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&target)));
                text = text.child(
                    link.ch2(
                        icon_px(IconName::ExternalLink, 12.0, c.p.accent),
                        div()
                            .grow()
                            .truncate()
                            .fg_sz(11.5, c.p.accent)
                            .child(url.to_owned()),
                    ),
                );
            }
        }
        any(r.opt_child(gutter).child(text).opt_child(del))
    }

    fn render_image(
        &self,
        ib: &ImageBlockState,
        c: &EditCtx,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = ib.id;
        let dw = ib
            .inline
            .width_px
            .unwrap_or_else(|| ib.nat_w.clamp(IMG_MIN_W, 320))
            .clamp(IMG_MIN_W, IMG_MAX_W) as f32;
        let dh = (dw * (ib.nat_h.max(1) as f32 / ib.nat_w.max(1) as f32)).clamp(32.0, 900.0);
        let mb = InlineImage::compute_ruled_margin_bottom_dip(
            dh as f64,
            self.document.font_size,
            c.dpi,
            c.ruled,
        ) as f32;
        let cbg = pick(
            c.p.is_dark,
            rgba_u8(20, 24, 31, 0.88),
            rgba_u8(255, 255, 255, 0.92),
        );
        let cfg = d_hex(c.p.is_dark, 0xF3F4F6, 0x111827);
        let (red, rtip, cc) = (
            hex_rgb(0xDC2626),
            tr(c.i18n, "NoteResizeImage"),
            [cfg, c.wash, cfg],
        );
        let body = match &ib.render_image {
            Some(ri) => any(img(Arc::clone(ri))
                .wh(dw, dh)
                .max_w_full()
                .r(6.0)
                .object_fit(ObjectFit::Contain)),
            None => any(cbox(dw.min(240.0), 90.0, 6.0)
                .fill_bdr(c.p.surface, c.p.border)
                .gap(px(6.0))
                .fg_sz(11.5, c.p.muted)
                .ch2(
                    Icon::new(IconName::Image).size(px(16.0)),
                    ib.inline.alt.clone(),
                )),
        };
        let rbtn = |tag, ic, d, t| {
            tip(ibtn(fid(tag, id), 20.0, ic, cc), t)
                .on_click(cx.listener(move |v, _, _, cx| v.resize_img(id, d, cx)))
        };
        let b_del = tip(
            ibtn(
                fid("note-img-del", id),
                20.0,
                IconName::Trash,
                [red, red_a(0.14), red],
            ),
            tr(c.i18n, "NoteDeleteImage"),
        )
        .on_click(cx.listener(move |v, _, w, cx| {
            v.blocks.retain(|b| b.id() != id);
            if v.selected_image_id == Some(id) {
                v.selected_image_id = None;
            }
            v.ensure_non_empty(w, cx);
            v.schedule_save(cx);
        }));
        let b_after = ibtn(fid("note-img-after", id), 20.0, IconName::Pilcrow, cc).on_click(
            cx.listener(move |v, _, w, cx| {
                let pos = v
                    .blocks
                    .iter()
                    .position(|b| b.id() == id)
                    .map_or(v.blocks.len(), |i| i + 1);
                v.insert_text(pos, TextBlockKind::Paragraph, w, cx);
            }),
        );
        let wlbl = div()
            .px(px(4.0))
            .txt(10.5, FontWeight::MEDIUM, cfg)
            .child(format!("{} px", dw.round() as u32));
        let sep = div().wh(1.0, 12.0).bg(c.p.border.alpha(0.45));
        let bar = row(4.0)
            .pad_r(6.0, 3.0, 7.0)
            .fill_bdr(cbg, c.p.border.alpha(0.5));
        let bar = bar.ch2(
            rbtn("note-img-dec", IconName::Minus, -IMG_STEP_PX, rtip.clone()),
            wlbl,
        );
        let bar = bar
            .ch2(rbtn("note-img-inc", IconName::Plus, IMG_STEP_PX, rtip), sep)
            .ch2(b_del, b_after);
        let bdr = pick(
            self.selected_image_id == Some(id),
            c.p.accent,
            transparent_black(),
        );
        let frame = div()
            .relative()
            .max_w_full()
            .r(7.0)
            .border_2()
            .border_color(bdr)
            .overflow_hidden()
            .child(body);
        let wrap = col(5.0).id(fid("note-img", id)).w_full().items_start();
        let wrap = wrap
            .mt(px(InlineImage::IMAGE_VERTICAL_MARGIN_DIP as f32))
            .mb(px(mb));
        any(wrap
            .on_click(cx.listener(move |v, _, _, cx| {
                v.selected_image_id = Some(id);
                v.show_format = false;
                cx.notify();
            }))
            .child(frame)
            .opt_child((self.selected_image_id == Some(id)).then_some(bar)))
    }
}

impl PortableDocActions for NoteWindowView {
    const ID_PREFIX: &'static str = "note";
    const KIND: PortableDocKind = PortableDocKind::Note;
    const FEAT_ICON_ID: u64 = NOTE_ICON_RULED;
    const PIN_ICON_ID: u64 = NOTE_ICON_PIN;

    fn shell(&self) -> &PortableDocShell {
        &self.shell
    }
    fn shell_mut(&mut self) -> &mut PortableDocShell {
        &mut self.shell
    }
    fn doc_meta(&self) -> (NoteTheme, f64, bool) {
        (
            self.document.theme,
            self.document.font_size,
            self.document.show_ruled_lines,
        )
    }
    fn doc_meta_mut(&mut self) -> (&mut NoteTheme, &mut f64) {
        (&mut self.document.theme, &mut self.document.font_size)
    }

    fn on_extra_escape(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let changed = self.show_format || self.selected_image_id.is_some();
        self.show_format = false;
        self.selected_image_id = None;
        if changed {
            cx.notify();
        }
        changed
    }
    fn handle_format(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        match key {
            "b" => self.format_selection(Emphasis::Bold, w, cx),
            "i" => self.format_selection(Emphasis::Italic, w, cx),
            _ => false,
        }
    }

    fn handle_paste(&mut self, plain: bool, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(textarea) = self.blocks.iter().find_map(|block| match block {
            NoteEditorBlock::Text(t) if t.textarea.focus_handle(cx).is_focused(w) => {
                Some(t.textarea.clone())
            }
            _ => None,
        }) else {
            return false;
        };
        if !plain {
            return tuckpane_win32::clipboard_html::read_html_fragment()
                .is_some_and(|fragment| self.paste_web_text(&textarea, &fragment, w, cx));
        }
        if let Some(text) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|s| !s.is_empty())
        {
            textarea.update(cx, |input, cx| input.replace(text, w, cx));
            self.selected_image_id = None;
            self.schedule_save(cx);
        }
        true
    }

    fn on_content_change(&mut self, _: &mut Context<Self>) {
        self.body_dirty = true;
    }

    fn flush_save(&mut self, cx: &mut Context<Self>) -> bool {
        let i18n = self.shell.i18n(cx);
        if self.body_dirty {
            let segs: Vec<_> = self
                .blocks
                .iter()
                .map(|b| match b {
                    NoteEditorBlock::Text(t) => {
                        DocSegment::Text(t.kind, Formatted::from(t.textarea.read(cx)))
                    }
                    NoteEditorBlock::Image(i) => DocSegment::Image(i.inline.clone()),
                })
                .collect();
            let html = segments_to_note_doc(&segs).to_html();
            if html.len() > NOTE_MAX_HTML_LENGTH {
                return self
                    .shell
                    .record_save(Err(i18n.get("NoteTooLarge").to_string()), cx);
            }
            self.document.html = html;
            self.body_dirty = false;
        }
        let res = DocumentStore::save_note(&self.shell.path, &self.document).map_err(|e| {
            tracing::error!(path = %self.shell.path.display(), error = %e, "failed to save .tucknote");
            i18n.format("NoteSaveErrorFormat", &[&e.to_string()])
        });
        self.shell.record_save(res, cx)
    }

    fn toggle_feature_action(&mut self, cx: &mut Context<Self>) {
        self.document.show_ruled_lines = !self.document.show_ruled_lines;
        if motion::should_animate_cx(self.shell.controller.read(cx), cx) {
            self.shell
                .icon_motion
                .trigger_now(NOTE_ICON_RULED, SemanticIconKind::Nudge);
        }
        self.schedule_write(cx);
    }
}

impl Render for NoteWindowView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce = self.shell.step_note_anims(now, w, cx);
        if self.shell.needs_initial_focus {
            self.shell.needs_initial_focus = false;
            if let Some(f) = self.first_text() {
                f.textarea.focus_handle(cx).focus(w, cx);
            }
        }
        let (i18n, p) = (
            self.shell.i18n(cx),
            resolve_note_palette(self.document.theme),
        );
        let (tb, body) = (
            self.render_toolbar(&p, i18n, cx),
            self.render_editor(&p, i18n, w, cx),
        );
        self.render_doc_frame(now, reduce, body, Some(tb), cx)
    }
}

fn count_text(value: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    value
        .graphemes(true)
        .filter(|g| !g.trim().is_empty())
        .count()
}
mod format;
use format::{Emphasis, Formatted, note_doc_to_segments, segments_to_note_doc};

enum DocSegment {
    Text(TextBlockKind, Formatted),
    Image(InlineImage),
}

// Keep URLs as ordinary portable text. Only explicit clicks open web links.
fn web_links(text: &str) -> Vec<&str> {
    let mut links = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for token in text.split(|c: char| c.is_whitespace() || "<>\"“”「」。，、：；".contains(c))
    {
        let token = token
            .trim_start_matches(['(', '[', '{', '（', '\''])
            .trim_end_matches(['.', ',', ';', '!', '）', '\'', ']', '}']);
        let token = if !token.contains('(') {
            token.trim_end_matches(')')
        } else {
            token
        };
        let Some((scheme, rest)) = token.split_once("://") else {
            continue;
        };
        if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) {
            continue;
        }
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if !host.is_empty() && !host.contains(['\\', '@']) && seen.insert(token) {
            links.push(token);
        }
    }
    links
}

impl NoteWindowView {
    fn paste_web_text(
        &mut self,
        textarea: &Entity<TextareaState>,
        fragment: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, kind)) =
            self.blocks
                .iter()
                .enumerate()
                .find_map(|(i, block)| match block {
                    NoteEditorBlock::Text(t) if t.textarea == *textarea => Some((i, t.kind)),
                    _ => None,
                })
        else {
            return false;
        };
        let doc = NoteDoc::from_web_html(fragment);
        if doc.to_plain_text().trim().is_empty() || doc.blocks.len() > 512 {
            return false;
        }
        let mut blocks = note_doc_to_segments(&doc);
        if let [DocSegment::Text(TextBlockKind::Paragraph, text)] = blocks.as_slice() {
            textarea.update(cx, |input, cx| text.paste(input, w, cx));
        } else {
            let input = textarea.read(cx);
            let range = input.selected_range();
            let raw = Formatted::from(input);
            if range.start > 0 {
                blocks.insert(0, DocSegment::Text(kind, raw.slice(0..range.start)));
            }
            let cursor = blocks.len().saturating_sub(1);
            if range.end < raw.text.len() {
                blocks.push(DocSegment::Text(kind, raw.slice(range.end..raw.text.len())));
            }
            let mut inserted = Vec::with_capacity(blocks.len());
            for segment in blocks {
                let DocSegment::Text(kind, text) = segment else {
                    return false;
                };
                inserted.push(NoteEditorBlock::Text(
                    self.new_text_block(kind, text, None, w, cx),
                ));
            }
            if inserted.is_empty() {
                return false;
            }
            self.blocks.splice(index..=index, inserted);
            if let Some(NoteEditorBlock::Text(t)) = self.blocks.get(index + cursor) {
                self.focused_block_id = Some(t.id);
                t.textarea.update(cx, |input, cx| {
                    let end = input.value().len();
                    input.set_selected_range(end..end, cx);
                });
                t.textarea.focus_handle(cx).focus(w, cx);
            }
        }
        self.selected_image_id = None;
        self.schedule_save(cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_emphasis_roundtrips_utf8_and_crosses_list_items() {
        let html = "<div>记录<strong>开会<em>时间</em></strong></div><ul><li>先 <em>处理</em></li><li><strong>🍵</strong></li></ul>";
        let doc = NoteDoc::from_web_html(html);
        let saved = segments_to_note_doc(&note_doc_to_segments(&doc)).to_html();
        assert!(saved.contains("<strong>开会") && saved.contains("<em>时间</em>"));
        assert!(saved.contains("<li>先 <em>处理</em></li><li><strong>🍵</strong></li>"));
        let reopened = NoteDoc::from_html(&saved);
        assert_eq!(reopened.to_plain_text(), doc.to_plain_text());
        assert_eq!(
            segments_to_note_doc(&note_doc_to_segments(&reopened)).to_html(),
            saved
        );
    }
    #[test]
    fn note_doc_roundtrips_paragraphs_lists_headings_and_inline_images() {
        let html = "<h1>项目周报</h1><div>第一行内容</div><div><br></div><div>第二行内容</div><div><img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"截图\" style=\"width: 240px\"></div><ul><li>完成核心模块</li><li>补充单测</li></ul><ol><li>步骤一</li><li>步骤二</li></ol>";
        assert_eq!(
            segments_to_note_doc(&note_doc_to_segments(&NoteDoc::from_html(html))).to_html(),
            html
        );
    }

    #[test]
    fn note_links_keep_queries_and_skip_non_web_targets() {
        let links = web_links(
            "资料 https://example.org/a?q=1&b=2。\n(http://localhost:4040/) \
            https://example.org/a?q=1&b=2 file:///d:/a.txt javascript:alert(1) https://",
        );
        assert_eq!(
            links,
            ["https://example.org/a?q=1&b=2", "http://localhost:4040/"]
        );
    }
}
