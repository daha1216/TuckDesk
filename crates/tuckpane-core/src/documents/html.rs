//! Native rich-document block AST (`NoteDoc`) with bidirectional HTML parser/serializer.

use crate::fin_ge;
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct InlineImage { pub src: String, pub alt: String, pub width_px: Option<u32>, pub height_px: Option<u32> }
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct NoteDoc { pub blocks: Vec<NoteBlock> }
}
impl InlineImage {
    pub const MAX_DIMENSION_PX: u32 = 4096;
    pub const IMAGE_VERTICAL_MARGIN_DIP: f64 = 6.0;
    pub const RULED_LINE_HEIGHT_RATIO: f64 = 1.8;
    pub fn is_valid_data_url(src: &str) -> bool {
        let Some(rest) = strip_ci(src.trim(), "data:image/") else {
            return false;
        };
        let fmts = [
            "png;base64,",
            "jpeg;base64,",
            "jpg;base64,",
            "gif;base64,",
            "webp;base64,",
        ];
        let Some(data) = fmts.iter().find_map(|p| strip_ci(rest, p)) else {
            return false;
        };
        !data.is_empty()
            && data.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'+' | b'/' | b'=' | b' ' | b'\t' | b'\r' | b'\n')
            })
    }
    pub fn compute_ruled_margin_bottom_dip(h: f64, font: f64, dpi: f64, ruled: bool) -> f64 {
        if !ruled || !h.is_finite() || h <= 0.0 {
            return Self::IMAGE_VERTICAL_MARGIN_DIP;
        }
        let sc = fin_ge(dpi, 1.0, 1.0);
        let align = |v: f64| (v * sc).round() / sc;
        let lh = align(font.clamp(8.0, 48.0) * Self::RULED_LINE_HEIGHT_RATIO);
        let m = Self::IMAGE_VERTICAL_MARGIN_DIP;
        align((((m * 2.0 + h) / lh - 1e-6).ceil() * lh - m - h).max(m))
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteInline {
    Text(String),
    Styled {
        text: String,
        bold: bool,
        italic: bool,
    },
    LineBreak,
    Image(InlineImage),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteBlock {
    Paragraph(Vec<NoteInline>),
    Heading { level: u8, inlines: Vec<NoteInline> },
    BulletList(Vec<Vec<NoteInline>>),
    NumberedList(Vec<Vec<NoteInline>>),
}
impl NoteDoc {
    /// Import only semantic text and web links, never remote images or page CSS.
    pub fn from_web_html(html: &str) -> Self {
        let mut tokens = tokenize_html(html);
        let mut containers = Vec::new();
        let mut link = None;
        for index in 0..tokens.len() {
            match &tokens[index] {
                Tok::Start {
                    name, self_closing, ..
                } if name == "div" && !self_closing => {
                    if let Some((_, has_blocks)) = containers.last_mut() {
                        *has_blocks = true;
                    }
                    containers.push((index, false));
                }
                Tok::Start { name, .. }
                    if matches!(name.as_str(), "ul" | "ol" | "p" | "h1" | "h2") =>
                {
                    if let Some((_, has_blocks)) = containers.last_mut() {
                        *has_blocks = true;
                    }
                }
                Tok::End(name) if name == "div" => {
                    if let Some((open, true)) = containers.pop() {
                        tokens[open] = Tok::Text(String::new());
                        tokens[index] = Tok::Text(String::new());
                    }
                }
                Tok::Start { name, .. } if name == "img" => {
                    tokens[index] = Tok::Text(String::new())
                }
                Tok::Start { name, attrs, .. } if name == "a" => {
                    link = attrs
                        .iter()
                        .find(|(key, _)| key == "href")
                        .and_then(|(_, value)| {
                            let url = value.trim();
                            let (scheme, rest) = url.split_once("://")?;
                            ((scheme.eq_ignore_ascii_case("http")
                                || scheme.eq_ignore_ascii_case("https"))
                                && !rest.is_empty()
                                && !url.contains(char::is_whitespace))
                            .then(|| url.to_owned())
                        });
                }
                Tok::End(name) if name == "a" => {
                    if let Some(url) = link.take() {
                        let same = index
                            .checked_sub(1)
                            .is_some_and(|i| matches!(&tokens[i], Tok::Text(t) if t.trim() == url));
                        if !same {
                            tokens[index] = Tok::Text(format!(" ({url}) "));
                        }
                    }
                }
                _ => {}
            }
        }
        Parser {
            tokens: &tokens,
            pos: 0,
            emphasis: [0; 2],
        }
        .parse()
    }

    pub fn new(blocks: Vec<NoteBlock>) -> Self {
        Self { blocks }
    }
    getters! { pub fn is_empty(&self) -> bool = self.blocks.is_empty(); }
    pub fn from_html(html: &str) -> Self {
        Parser {
            tokens: &tokenize_html(html),
            pos: 0,
            emphasis: [0; 2],
        }
        .parse()
    }
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        for b in &self.blocks {
            match b {
                NoteBlock::Paragraph(ins) => {
                    out.push_str("<div>");
                    if ins.is_empty() {
                        out.push_str("<br>");
                    } else {
                        write_inlines(&mut out, ins);
                    }
                    out.push_str("</div>");
                }
                NoteBlock::Heading { level, inlines } => {
                    let l = (*level).clamp(1, 6);
                    out.push_str(&format!("<h{l}>"));
                    write_inlines(&mut out, inlines);
                    out.push_str(&format!("</h{l}>"));
                }
                NoteBlock::BulletList(items) | NoteBlock::NumberedList(items) => {
                    let tag = if matches!(b, NoteBlock::BulletList(_)) {
                        "ul"
                    } else {
                        "ol"
                    };
                    out.push_str(&format!("<{tag}>"));
                    for item in items {
                        out.push_str("<li>");
                        write_inlines(&mut out, item);
                        out.push_str("</li>");
                    }
                    out.push_str(&format!("</{tag}>"));
                }
            }
        }
        out
    }
    pub fn to_plain_text(&self) -> String {
        let txt = |ins: &[NoteInline]| {
            let mut s = String::new();
            for i in ins {
                match i {
                    NoteInline::Text(t) | NoteInline::Styled { text: t, .. } => s.push_str(t),
                    NoteInline::LineBreak => s.push('\n'),
                    NoteInline::Image(img) if !img.alt.is_empty() => {
                        s.push_str(&format!("[{}]", img.alt))
                    }
                    NoteInline::Image(_) => {}
                }
            }
            s
        };
        let mut lines = Vec::new();
        for b in &self.blocks {
            match b {
                NoteBlock::Paragraph(i) | NoteBlock::Heading { inlines: i, .. } => {
                    lines.push(txt(i))
                }
                NoteBlock::BulletList(items) => {
                    lines.extend(items.iter().map(|i| format!("- {}", txt(i))))
                }
                NoteBlock::NumberedList(items) => lines.extend(
                    items
                        .iter()
                        .enumerate()
                        .map(|(k, i)| format!("{}. {}", k + 1, txt(i))),
                ),
            }
        }
        lines.join("\n")
    }
}
fn write_inlines(out: &mut String, inlines: &[NoteInline]) {
    for inline in inlines {
        match inline {
            NoteInline::Text(t) => out.push_str(&escape_html(t)),
            NoteInline::Styled { text, bold, italic } => {
                if *bold {
                    out.push_str("<strong>");
                }
                if *italic {
                    out.push_str("<em>");
                }
                out.push_str(&escape_html(text));
                if *italic {
                    out.push_str("</em>");
                }
                if *bold {
                    out.push_str("</strong>");
                }
            }
            NoteInline::LineBreak => out.push_str("<br>"),
            NoteInline::Image(img) if InlineImage::is_valid_data_url(&img.src) => {
                out.push_str(&format!("<img src=\"{}\"", escape_html(&img.src)));
                if !img.alt.is_empty() {
                    out.push_str(&format!(" alt=\"{}\"", escape_html(&img.alt)));
                }
                let dim = |k, v: Option<u32>| {
                    v.filter(|&n| n > 0)
                        .map(|n| format!("{k}: {}px", n.min(InlineImage::MAX_DIMENSION_PX)))
                };
                let st: Vec<_> = [dim("width", img.width_px), dim("height", img.height_px)]
                    .into_iter()
                    .flatten()
                    .collect();
                if !st.is_empty() {
                    out.push_str(&format!(" style=\"{}\"", st.join("; ")));
                }
                out.push('>');
            }
            NoteInline::Image(_) => {}
        }
    }
}
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}
pub fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let (mut out, mut rest) = (String::with_capacity(s.len()), s);
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&i| i <= 12) {
            let e = &after[..semi];
            let num = |src: &str, r| {
                u32::from_str_radix(src, r)
                    .ok()
                    .filter(|&v| v != 0)
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            };
            let dec = match e {
                "amp" => Some("&".into()),
                "lt" => Some("<".into()),
                "gt" => Some(">".into()),
                "quot" => Some("\"".into()),
                "apos" => Some("'".into()),
                "nbsp" => Some("\u{00A0}".into()),
                _ if let Some(d) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) => {
                    num(d, 16)
                }
                _ if let Some(d) = e.strip_prefix('#') => num(d, 10),
                _ => None,
            };
            if let Some(d) = dec {
                out.push_str(&d);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}
enum Tok {
    Text(String),
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    End(String),
}

fn tokenize_html(input: &str) -> Vec<Tok> {
    let (mut toks, b, mut i, mut ts) = (Vec::new(), input.as_bytes(), 0, 0);
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if i > ts {
            toks.push(Tok::Text(decode_html_entities(&input[ts..i])));
        }
        if input[i..].starts_with("<!--") {
            i = input[i + 4..].find("-->").map_or(b.len(), |e| i + e + 7);
            ts = i;
            continue;
        }
        let (mut quote, mut j) = (None, i + 1);
        let end = loop {
            if j >= b.len() {
                break None;
            }
            match (quote, b[j]) {
                (Some(q), c) if c == q => quote = None,
                (None, q @ (b'"' | b'\'')) => quote = Some(q),
                (None, b'>') => break Some(j),
                _ => {}
            }
            j += 1;
        };
        let Some(end) = end else {
            toks.push(Tok::Text("<".into()));
            i += 1;
            ts = i;
            continue;
        };
        let raw = input[i + 1..end].trim();
        if let Some(c) = raw.strip_prefix('/') {
            let n = c
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !n.is_empty() {
                toks.push(Tok::End(n));
            }
        } else if !raw.starts_with(['!', '?'])
            && let Some(t) = parse_start_tag(raw)
        {
            toks.push(t);
        }
        i = end + 1;
        ts = i;
    }
    if ts < b.len() {
        toks.push(Tok::Text(decode_html_entities(&input[ts..])));
    }
    toks
}
fn parse_start_tag(raw: &str) -> Option<Tok> {
    let mut t = raw.trim();
    let self_closing = t.ends_with('/');
    if self_closing {
        t = t[..t.len() - 1].trim_end();
    }
    let cut = t
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(t.len());
    let name = t[..cut].to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let (mut attrs, mut rest) = (Vec::new(), t[cut..].trim_start());
    while !rest.is_empty() {
        let eq = rest
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let an = rest[..eq].to_ascii_lowercase();
        rest = rest[eq..].trim_start();
        if let Some(after) = rest.strip_prefix('=') {
            rest = after.trim_start();
            let (val, used) = match rest.as_bytes().first().copied() {
                Some(q @ (b'"' | b'\'')) => {
                    let inn = &rest[1..];
                    inn.find(q as char)
                        .map_or((inn, inn.len() + 1), |e| (&inn[..e], e + 2))
                }
                _ => {
                    let e = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    (&rest[..e], e)
                }
            };
            if !an.is_empty() {
                attrs.push((an, decode_html_entities(val)));
            }
            rest = rest[used.min(rest.len())..].trim_start();
        } else if !an.is_empty() {
            attrs.push((an, String::new()));
        }
    }
    Some(Tok::Start {
        name,
        attrs,
        self_closing,
    })
}
struct Parser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    emphasis: [usize; 2],
}
impl<'a> Parser<'a> {
    fn parse(&mut self) -> NoteDoc {
        let (mut blocks, mut loose) = (Vec::new(), Vec::new());
        let flush = |b: &mut Vec<NoteBlock>, l: &mut Vec<NoteInline>| {
            if !l.is_empty() {
                b.push(NoteBlock::Paragraph(std::mem::take(l)));
            }
        };
        while self.pos < self.tokens.len() {
            match &self.tokens[self.pos] {
                Tok::Start {
                    name, self_closing, ..
                } if name == "div" || name == "p" => {
                    flush(&mut blocks, &mut loose);
                    let mut ins = self.block_inlines(&name.clone(), *self_closing);
                    if ins.len() == 1 && matches!(ins[0], NoteInline::LineBreak) {
                        ins.clear();
                    }
                    blocks.push(NoteBlock::Paragraph(ins));
                }
                Tok::Start {
                    name, self_closing, ..
                } if matches!(name.as_bytes(), [b'h', b'1'..=b'6']) => {
                    flush(&mut blocks, &mut loose);
                    let (level, tag, sc) = (name.as_bytes()[1] - b'0', name.clone(), *self_closing);
                    blocks.push(NoteBlock::Heading {
                        level,
                        inlines: self.block_inlines(&tag, sc),
                    });
                }
                Tok::Start {
                    name, self_closing, ..
                } if name == "ul" || name == "ol" => {
                    flush(&mut blocks, &mut loose);
                    let (ordered, tag, sc, mut items) =
                        (name == "ol", name.clone(), *self_closing, Vec::new());
                    self.pos += 1;
                    while !sc && self.pos < self.tokens.len() {
                        match &self.tokens[self.pos] {
                            Tok::End(n) if n == &tag => {
                                self.pos += 1;
                                break;
                            }
                            Tok::Start {
                                name: n,
                                self_closing: li_sc,
                                ..
                            } if n == "li" => {
                                let sc = *li_sc;
                                items.push(self.block_inlines("li", sc));
                            }
                            _ => self.pos += 1,
                        }
                    }
                    blocks.push(if ordered {
                        NoteBlock::NumberedList(items)
                    } else {
                        NoteBlock::BulletList(items)
                    });
                }
                _ => self.step_inline(&mut loose),
            }
        }
        flush(&mut blocks, &mut loose);
        NoteDoc { blocks }
    }
    fn block_inlines(&mut self, tag: &str, self_closing: bool) -> Vec<NoteInline> {
        self.pos += 1;
        if self_closing {
            Vec::new()
        } else {
            self.collect_inlines(tag)
        }
    }
    fn step_inline(&mut self, out: &mut Vec<NoteInline>) {
        match &self.tokens[self.pos] {
            Tok::Start {
                name,
                self_closing: false,
                ..
            }
            | Tok::End(name)
                if matches!(name.as_str(), "b" | "strong" | "em" | "i") =>
            {
                let depth = &mut self.emphasis[usize::from(matches!(name.as_str(), "em" | "i"))];
                if matches!(&self.tokens[self.pos], Tok::End(_)) {
                    *depth = depth.saturating_sub(1);
                } else {
                    *depth += 1;
                }
                self.pos += 1;
            }
            Tok::Start {
                name, self_closing, ..
            } if name == "script" || name == "style" => {
                let (tag, sc) = (name.clone(), *self_closing);
                self.pos += 1;
                if !sc {
                    while self.pos < self.tokens.len() {
                        let done = matches!(&self.tokens[self.pos], Tok::End(e) if e == &tag);
                        self.pos += 1;
                        if done {
                            break;
                        }
                    }
                }
            }
            Tok::Start { name, .. } if name == "br" => {
                out.push(NoteInline::LineBreak);
                self.pos += 1;
            }
            Tok::Start { name, attrs, .. } if name == "img" => {
                if let Some(img) = parse_img(attrs) {
                    out.push(NoteInline::Image(img));
                }
                self.pos += 1;
            }
            Tok::Text(t) if !t.is_empty() => {
                if self.emphasis != [0; 2] {
                    out.push(NoteInline::Styled {
                        text: t.clone(),
                        bold: self.emphasis[0] > 0,
                        italic: self.emphasis[1] > 0,
                    });
                } else if let Some(NoteInline::Text(prev)) = out.last_mut() {
                    prev.push_str(t);
                } else {
                    out.push(NoteInline::Text(t.clone()));
                }
                self.pos += 1;
            }
            _ => self.pos += 1,
        }
    }
    fn collect_inlines(&mut self, stop: &str) -> Vec<NoteInline> {
        let (mut ins, mut depth, mut pending_break) = (Vec::new(), 0usize, false);
        let is_blk = |n: &str| {
            matches!(n, "div" | "p" | "li") || matches!(n.as_bytes(), [b'h', b'1'..=b'6'])
        };
        while self.pos < self.tokens.len() {
            match &self.tokens[self.pos] {
                Tok::Start {
                    name, self_closing, ..
                } if name == stop && !self_closing => {
                    depth += 1;
                    self.pos += 1;
                }
                Tok::End(n) if n == stop => {
                    self.pos += 1;
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    if !ins.is_empty() {
                        pending_break = true;
                    }
                }
                Tok::End(n) if is_blk(n) => {
                    self.pos += 1;
                    if !ins.is_empty() {
                        pending_break = true;
                    }
                }
                _ => {
                    let before = ins.len();
                    let was_text = matches!(ins.last(), Some(NoteInline::Text(_)));
                    let prev_len = match ins.last() {
                        Some(NoteInline::Text(s)) => s.len(),
                        _ => 0,
                    };
                    if pending_break
                        && matches!(
                            &self.tokens[self.pos],
                            Tok::Text(t) if !t.is_empty()
                        )
                        || (pending_break
                            && matches!(&self.tokens[self.pos], Tok::Start { name, .. } if name == "img"))
                    {
                        if !matches!(ins.last(), Some(NoteInline::LineBreak)) {
                            ins.push(NoteInline::LineBreak);
                        }
                        pending_break = false;
                    }
                    self.step_inline(&mut ins);
                    if before < ins.len()
                        || (was_text
                            && matches!(ins.last(), Some(NoteInline::Text(s)) if s.len() > prev_len))
                    {
                        pending_break = false;
                    }
                }
            }
        }
        ins
    }
}
fn parse_img(attrs: &[(String, String)]) -> Option<InlineImage> {
    let get = |k: &str| {
        attrs
            .iter()
            .find(|(ak, _)| ak == k)
            .map(|(_, v)| v.as_str())
    };
    let src = get("src")?.trim().to_string();
    if !InlineImage::is_valid_data_url(&src) {
        return None;
    }
    let style = get("style").unwrap_or("");
    let px = |raw: &str| {
        let t = raw.trim();
        let f = t
            .strip_suffix("px")
            .or_else(|| t.strip_suffix("PX"))
            .unwrap_or(t)
            .trim()
            .parse::<f64>()
            .ok()?;
        (f.is_finite() && f > 0.0).then_some((f.round() as u32).min(InlineImage::MAX_DIMENSION_PX))
    };
    let dim = |prop: &str| {
        style
            .split(';')
            .find_map(|d| {
                d.split_once(':')
                    .and_then(|(k, v)| k.trim().eq_ignore_ascii_case(prop).then(|| px(v)).flatten())
            })
            .or_else(|| get(prop).and_then(px))
    };
    Some(InlineImage {
        src,
        alt: get("alt").unwrap_or("").into(),
        width_px: dim("width"),
        height_px: dim("height"),
    })
}
fn strip_ci<'a>(s: &'a str, p: &str) -> Option<&'a str> {
    s.get(..p.len())
        .filter(|h| h.eq_ignore_ascii_case(p))
        .and_then(|_| s.get(p.len()..))
}

#[cfg(test)]
mod web_tests {
    use super::*;
    #[test]
    fn web_paste_preserves_list_structure_and_safe_targets_without_page_styles() {
        let page = r#"<div><style>.x{}</style><p class="x">介绍 <a href="https://example.org/a?x=1&amp;b=2">文档</a></p><ul><li>任务</li><li><a href="javascript:test">下一步</a></li></ul><script>alert(1)</script></div>"#;
        let html = NoteDoc::from_web_html(page).to_html();
        assert!(html.contains("https://example.org/a?x=1&amp;b=2"));
        assert!(html.contains("<ul><li>任务</li><li>下一步</li></ul>"));
        assert!(!html.contains("javascript") && !html.contains("style") && !html.contains("alert"));
    }
}
