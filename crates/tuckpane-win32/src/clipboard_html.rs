//! Explicit paste only. Read Windows CF_HTML as UTF-8 with byte offsets.

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_core::w;

fn fragment(bytes: &[u8]) -> Option<&str> {
    let data = bytes.split(|&b| b == 0).next()?;
    let html = std::str::from_utf8(data).ok()?;
    let offset = |name: &str| {
        html.lines()
            .take(12)
            .find_map(|line| line.strip_prefix(name)?.trim().parse::<usize>().ok())
    };
    if let (Some(start), Some(end)) = (offset("StartFragment:"), offset("EndFragment:")) {
        return html.get(start..end).filter(|s| !s.trim().is_empty());
    }
    let (_, rest) = html.split_once("<!--StartFragment-->")?;
    let (text, _) = rest.split_once("<!--EndFragment-->")?;
    (!text.trim().is_empty()).then_some(text)
}

/// If the owner is busy or the payload is invalid/too large, use normal paste.
pub fn read_html_fragment() -> Option<String> {
    struct Clipboard;
    impl Drop for Clipboard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    struct Locked(HGLOBAL);
    impl Drop for Locked {
        fn drop(&mut self) {
            unsafe {
                let _ = GlobalUnlock(self.0);
            }
        }
    }
    // SAFETY: the clipboard is held while reading and the memory is locked for
    // the lifetime of the slice. Only an owned string leaves this scope.
    unsafe {
        let format = RegisterClipboardFormatW(w!("HTML Format"));
        if format == 0 {
            return None;
        }
        IsClipboardFormatAvailable(format).ok()?;
        OpenClipboard(None).ok()?;
        let _clipboard = Clipboard;
        let mem = HGLOBAL(GetClipboardData(format).ok()?.0);
        let size = GlobalSize(mem);
        if !(1..=2 * 1024 * 1024).contains(&size) {
            return None;
        }
        let ptr = GlobalLock(mem).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let _guard = Locked(mem);
        fragment(std::slice::from_raw_parts(ptr, size)).map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragment_offsets_are_bytes_and_invalid_ranges_do_not_truncate_utf8() {
        let prefix = "StartFragment:00000000\r\nEndFragment:00000000\r\n<p>中文";
        let text = "你好🦀";
        let data = format!(
            "StartFragment:{:08}\r\nEndFragment:{:08}\r\n<p>中文{text}</p>",
            prefix.len(),
            prefix.len() + text.len()
        );
        assert_eq!(fragment(data.as_bytes()), Some(text));
        let invalid = data.replacen(
            &format!("{:08}", prefix.len()),
            &format!("{:08}", prefix.len() + 1),
            1,
        );
        assert_eq!(fragment(invalid.as_bytes()), None);
        let markers = b"StartFragment:-1\r\n<!--StartFragment-->content<!--EndFragment-->";
        assert_eq!(fragment(markers), Some("content"));
    }
}
