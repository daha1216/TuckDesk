//! Keep two-line captions legible in narrow desktop cells. Measure whole
//! graphemes and never split a file type, emoji sequence or combining mark.
use crate::widgets::split_filename_stem_and_ext;
use tuckpane_core::models::WidgetItemKind;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn width_em(g: &str) -> f32 {
    match g {
        "i" | "l" | "I" | "1" | "." | "," | ":" | ";" | "!" | "|" | "'" => 0.33,
        "f" | "j" | "r" | "t" | "-" | "_" | "/" | "\\" | "(" | ")" | "[" | "]" | " " => 0.46,
        "m" | "w" | "M" | "W" | "@" | "%" | "&" => 0.86,
        _ if g.as_bytes().first().is_some_and(u8::is_ascii_uppercase) => 0.68,
        _ => match g.width() {
            0 => 0.,
            1 => 0.57,
            _ => 1.,
        },
    }
}

pub(super) fn caption(name: &str, kind: WidgetItemKind, width: f32, font: f32) -> String {
    let budget = (width / font).clamp(1.8, 128.);
    let normalized;
    let text = if name.contains(['\n', '\r', '\t']) {
        normalized = name.replace(['\n', '\r', '\t'], " ");
        &normalized
    } else {
        name
    };
    let (stem, ext) = split_filename_stem_and_ext(text, kind);
    let ext = ext.unwrap_or("");
    let suffix = ext.graphemes(true).map(width_em).sum::<f32>();
    let mut first = 0.;
    let mut breaks = Vec::new();
    for (i, (byte, g)) in stem.grapheme_indices(true).enumerate() {
        let w = width_em(g);
        first += w;
        if first <= budget {
            breaks.push((byte + g.len(), first, i + 1));
        }
    }
    let total = first + suffix;
    if total <= budget {
        return text.to_owned();
    }
    // Prefer whitespace, separators and pairs of CJK characters over a
    // single orphan. Keep at least one stem grapheme beside the extension.
    let mut best = None;
    for &(at, left, count) in &breaks {
        let right = total - left;
        if at >= stem.len() || right > budget {
            continue;
        }
        let a = &text[..at];
        let b = &text[at..];
        let boundary = a.ends_with(char::is_whitespace) || b.starts_with(char::is_whitespace);
        let cjk = a.chars().next_back().is_some_and(|c| !c.is_ascii())
            && b.starts_with(|c: char| !c.is_ascii());
        let penalty = if boundary {
            -3.
        } else if cjk && count % 2 == 0 {
            0.
        } else if cjk {
            2.1
        } else if a.ends_with(['-', '_', '·']) {
            0.5
        } else {
            3.
        };
        let score = (left - right).abs() + penalty;
        if best.is_none_or(|(_, cost)| score <= cost) {
            best = Some((at, score));
        }
    }
    if let Some((at, _)) = best {
        return format!("{}\n{}", text[..at].trim_end(), text[at..].trim_start());
    }
    let Some(&(at, _, _)) = breaks.last() else {
        return "…".into();
    };
    let remainder = stem[at..].trim_start();
    if remainder.is_empty() && suffix <= budget {
        return format!("{}\n{}", stem.trim_end(), ext);
    }
    let (mut used, end) = if suffix + 1. <= budget {
        (suffix + 1., ext)
    } else {
        (1., "")
    };
    let mut cut = 0;
    for (i, g) in remainder.grapheme_indices(true) {
        used += width_em(g);
        if used > budget {
            break;
        }
        cut = i + g.len();
    }
    format!(
        "{}\n{}…{}",
        text[..at].trim_end(),
        remainder[..cut].trim_end(),
        end
    )
}
