//! Windows Desktop Shell `IFolderView2` selected-items and icon-layout reader.

use crate::desktop_layer::find_desktop_icon_view;
use crate::error::ComStaGuard;
use crate::shell_ops::shell_item_filesystem_path;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::PathBuf;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::core::Interface;

struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0.cast::<c_void>())) };
        }
    }
}

fn open_desktop_folder_view() -> Option<(ComStaGuard, IFolderView2)> {
    let com = ComStaGuard::init();
    let sw: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }.ok()?;
    let mut hwnd = 0i32;
    let disp = unsafe {
        sw.FindWindowSW(
            &VARIANT::from(CSIDL_DESKTOP as i32),
            &VARIANT::default(),
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        )
    }
    .ok()?;
    let sp = disp.cast::<IServiceProvider>().ok()?;
    let browser: IShellBrowser = unsafe { sp.QueryService(&SID_STopLevelBrowser) }.ok()?;
    let sv = unsafe { browser.QueryActiveShellView() }.ok()?;
    let fv2 = sv.cast::<IFolderView2>().ok()?;
    Some((com, fv2))
}

pub fn read_selected_desktop_paths() -> Vec<PathBuf> {
    let Some((_com, fv2)) = open_desktop_folder_view() else {
        return Vec::new();
    };
    let Ok(items): windows::core::Result<IShellItemArray> = (unsafe { fv2.GetSelection(false) })
    else {
        return Vec::new();
    };
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for i in 0..unsafe { items.GetCount() }.unwrap_or(0) {
        if let Ok(item) = unsafe { items.GetItemAt(i) }
            && let Some(path) = shell_item_filesystem_path(&item)
            && seen.insert(path.to_string_lossy().to_ascii_lowercase())
        {
            out.push(path);
        }
    }
    out
}

/// Reads current Windows desktop icon positions in physical screen coordinates `(x, y)`.
/// Returns an empty `Vec` if the desktop shell view is unavailable.
pub fn read_desktop_icon_layout() -> Vec<(i32, i32)> {
    let Some((_com, fv2)) = open_desktop_folder_view() else {
        return Vec::new();
    };
    let Ok(count) = (unsafe { fv2.ItemCount(SVGIO_ALLVIEW) }) else {
        return Vec::new();
    };
    if count <= 0 {
        return Vec::new();
    }
    let list_hwnd = find_desktop_icon_view(false)
        .ok()
        .map(|v| v.def_view.as_hwnd());
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let Ok(pidl_raw) = (unsafe { fv2.Item(idx) }) else {
            continue;
        };
        let pidl = PidlGuard(pidl_raw);
        if pidl.0.is_null() {
            continue;
        }
        let Ok(mut pt): windows::core::Result<POINT> = (unsafe { fv2.GetItemPosition(pidl.0) })
        else {
            continue;
        };
        if let Some(lv) = list_hwnd {
            let _ = unsafe { ClientToScreen(lv, &mut pt) };
        }
        out.push((pt.x, pt.y));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn read_selected_desktop_paths_never_panics() {
        let _ = super::read_selected_desktop_paths();
        let _ = super::read_desktop_icon_layout();
    }
}
