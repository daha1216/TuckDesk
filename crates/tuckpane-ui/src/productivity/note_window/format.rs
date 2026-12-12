//! Formatting follows GPUI's UTF-8 byte ranges as text is edited.
use super::*;
use gpui_kit::component::input::TextDecoration;
use gpui_kit::{FontStyle, HighlightStyle};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum Emphasis {
    Bold,
    Italic,
}

impl Emphasis {
    fn contains(self, style: HighlightStyle) -> bool {
        match self {
            Self::Bold => style.font_weight.is_some(),
            Self::Italic => style.font_style.is_some(),
        }
    }

    pub(super) fn active(self, marks: &[TextDecoration], range: Range<usize>) -> bool {
        let mut until = range.start;
        for mark in marks {
            if mark.range.end <= until {
                continue;
            }
            if mark.range.start > until || !self.contains(mark.style) {
                return false;
            }
            until = mark.range.end;
            if until >= range.end {
                return true;
            }
        }
        false
    }

    fn toggle(self, marks: &[TextDecoration], range: Range<usize>) -> Vec<TextDecoration> {
        let enable = !self.active(marks, range.clone());
        let mut edges = vec![range.start, range.end];
        for mark in marks {
            edges.extend([mark.range.start, mark.range.end]);
        }
        edges.sort_unstable();
        edges.dedup();
        let mut out: Vec<TextDecoration> = Vec::new();
        let mut remaining = marks;
        for pair in edges.windows(2) {
            let span = pair[0]..pair[1];
            while remaining.first().is_some_and(|m| m.range.end <= span.start) {
                remaining = &remaining[1..];
            }
            let mut style = remaining
                .first()
                .filter(|m| m.range.contains(&span.start))
                .map(|m| m.style)
                .unwrap_or_default();
            if range.contains(&span.start) {
                match self {
                    Self::Bold => style.font_weight = enable.then_some(FontWeight::BOLD),
                    Self::Italic => style.font_style = enable.then_some(FontStyle::Italic),
                }
            }
            if style == HighlightStyle::default() {
                continue;
            }
            if let Some(prev) = out.last_mut()
                && prev.style == style
                && prev.range.end == span.start
            {
                prev.range.end = span.end;
            } else {
                out.push(TextDecoration::new(span, style));
            }
        }
        out
    }
}

impl NoteWindowView {
    pub(super) fn active_text(&self) -> Option<&Entity<TextareaState>> {
        if self.selected_image_id.is_some() {
            return None;
        }
        self.blocks.iter().find_map(|b| match b {
            NoteEditorBlock::Text(t) if Some(t.id) == self.focused_block_id => Some(&t.textarea),
            _ => None,
        })
    }

    pub(super) fn format_selection(
        &mut self,
        kind: Emphasis,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.active_text().cloned() else {
            return false;
        };
        let selection = editor.read(cx).selected_range();
        if selection.is_empty() {
            return false;
        }
        editor.update(cx, |input, cx| {
            let marks = kind.toggle(input.decorations(), selection);
            input.set_decorations(marks, cx);
        });
        editor.focus_handle(cx).focus(w, cx);
        self.schedule_save(cx);
        true
    }
}

#[derive(Default)]
pub(super) struct Formatted {
    pub text: String,
    pub marks: Vec<TextDecoration>,
}

impl From<&str> for Formatted {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            marks: Vec::new(),
        }
    }
}
impl From<&TextareaState> for Formatted {
    fn from(input: &TextareaState) -> Self {
        Self {
            text: input.value().to_string(),
            marks: input.decorations().to_vec(),
        }
    }
}

impl Formatted {
    pub(super) fn slice(&self, span: Range<usize>) -> Self {
        let text = self.text[span.clone()].to_owned();
        let first = self.marks.partition_point(|m| m.range.end <= span.start);
        let marks = self.marks[first..]
            .iter()
            .take_while(|m| m.range.start < span.end)
            .map(|m| {
                TextDecoration::new(
                    m.range.start.saturating_sub(span.start)
                        ..m.range.end.min(span.end) - span.start,
                    m.style,
                )
            })
            .collect();
        Self { text, marks }
    }

    fn append(&mut self, inline: &NoteInline, line_break: char) {
        match inline {
            NoteInline::Text(t) => self.text.push_str(t),
            NoteInline::Styled { text, bold, italic } => {
                let start = self.text.len();
                self.text.push_str(text);
                self.marks.push(TextDecoration::new(
                    start..self.text.len(),
                    HighlightStyle {
                        font_weight: bold.then_some(FontWeight::BOLD),
                        font_style: italic.then_some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            NoteInline::LineBreak => self.text.push(line_break),
            NoteInline::Image(_) => {}
        }
    }

    pub(super) fn paste(
        &self,
        input: &mut TextareaState,
        w: &mut Window,
        cx: &mut Context<TextareaState>,
    ) {
        let at = input.selected_range().start;
        input.replace(self.text.clone(), w, cx);
        if self.marks.is_empty() {
            return;
        }
        let mut next = Self::from(&*input);
        let end = at + self.text.len();
        if next.text.get(at..end) != Some(self.text.as_str()) {
            return;
        }
        let mut marks = next.slice(0..at).marks;
        marks.extend(
            self.marks
                .iter()
                .map(|m| TextDecoration::new(at + m.range.start..at + m.range.end, m.style)),
        );
        for mut m in next.marks.drain(..).filter(|m| m.range.end > end) {
            m.range.start = m.range.start.max(end);
            marks.push(m);
        }
        input.set_decorations(marks, cx);
    }

    fn lines(&self) -> Vec<Vec<NoteInline>> {
        let mut start = 0;
        self.text
            .split('\n')
            .map(|text| {
                let line = self.slice(start..start + text.len());
                start += text.len() + 1;
                let mut out = Vec::new();
                let mut pos = 0;
                for m in line.marks {
                    let from = pos.max(m.range.start);
                    if from >= m.range.end {
                        continue;
                    }
                    if pos < from {
                        out.push(NoteInline::Text(text[pos..from].into()));
                    }
                    out.push(NoteInline::Styled {
                        text: text[from..m.range.end].into(),
                        bold: m.style.font_weight.is_some(),
                        italic: m.style.font_style.is_some(),
                    });
                    pos = m.range.end;
                }
                if pos < text.len() {
                    out.push(NoteInline::Text(text[pos..].into()));
                }
                out
            })
            .collect()
    }
}

pub(super) fn note_doc_to_segments(doc: &NoteDoc) -> Vec<DocSegment> {
    let mut out = Vec::new();
    let mut paragraphs = None;
    let flush = |p: &mut Option<Formatted>, out: &mut Vec<DocSegment>| {
        if let Some(text) = p.take() {
            out.push(DocSegment::Text(TextBlockKind::Paragraph, text));
        }
    };
    for block in &doc.blocks {
        if let NoteBlock::Paragraph(ins) = block {
            if !matches!(ins.first(), Some(NoteInline::Image(_))) {
                if let Some(prev) = paragraphs.as_mut() {
                    Formatted::append(prev, &NoteInline::LineBreak, '\n');
                } else {
                    paragraphs = Some(Formatted::default());
                }
            }
            for inline in ins {
                if let NoteInline::Image(im) = inline {
                    flush(&mut paragraphs, &mut out);
                    out.push(DocSegment::Image(im.clone()));
                } else {
                    paragraphs
                        .get_or_insert_with(Formatted::default)
                        .append(inline, '\n');
                }
            }
            continue;
        }
        flush(&mut paragraphs, &mut out);
        let (kind, items, br) = match block {
            NoteBlock::Paragraph(_) => unreachable!(),
            NoteBlock::Heading { level, inlines } => (
                TextBlockKind::Heading((*level).clamp(1, 6)),
                std::slice::from_ref(inlines),
                '\n',
            ),
            NoteBlock::BulletList(items) => (TextBlockKind::BulletList, items.as_slice(), ' '),
            NoteBlock::NumberedList(items) => (TextBlockKind::NumberedList, items.as_slice(), ' '),
        };
        let mut text = Formatted::default();
        let mut images = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                text.text.push('\n');
            }
            for inline in item {
                if let NoteInline::Image(im) = inline {
                    images.push(DocSegment::Image(im.clone()));
                } else {
                    text.append(inline, br);
                }
            }
        }
        out.push(DocSegment::Text(kind, text));
        out.extend(images);
    }
    flush(&mut paragraphs, &mut out);
    out
}

pub(super) fn segments_to_note_doc(segments: &[DocSegment]) -> NoteDoc {
    let mut blocks = Vec::new();
    for s in segments {
        match s {
            DocSegment::Image(im) => {
                blocks.push(NoteBlock::Paragraph(vec![NoteInline::Image(im.clone())]))
            }
            DocSegment::Text(TextBlockKind::Paragraph, t) => {
                if !t.text.is_empty() || segments.len() > 1 {
                    blocks.extend(t.lines().into_iter().map(NoteBlock::Paragraph));
                }
            }
            DocSegment::Text(TextBlockKind::Heading(level), t) => {
                let mut inlines = Vec::new();
                for (i, line) in t.lines().into_iter().enumerate() {
                    if i > 0 {
                        inlines.push(NoteInline::LineBreak);
                    }
                    inlines.extend(line);
                }
                blocks.push(NoteBlock::Heading {
                    level: *level,
                    inlines,
                });
            }
            DocSegment::Text(TextBlockKind::BulletList, t) => {
                blocks.push(NoteBlock::BulletList(t.lines()))
            }
            DocSegment::Text(TextBlockKind::NumberedList, t) => {
                blocks.push(NoteBlock::NumberedList(t.lines()))
            }
        }
    }
    NoteDoc::new(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn removing_bold_from_a_subrange_preserves_italic_and_surrounding_text() {
        let marks = Emphasis::Bold.toggle(&[], 0..15);
        let marks = Emphasis::Italic.toggle(&marks, 3..9);
        let marks = Emphasis::Bold.toggle(&marks, 6..12);
        assert!(Emphasis::Bold.active(&marks, 0..6));
        assert!(Emphasis::Italic.active(&marks, 3..9));
        assert!(!Emphasis::Bold.active(&marks, 6..12));
        assert!(Emphasis::Bold.active(&marks, 12..15));
    }
}
