//! Windows desktop icon layer (`SHELLDLL_DefView`) attachment & `Win+D`-safe Z-order management.

use crate::error::{Result, Win32Error, wide_slice_to_string, win_ok};
use crate::window::RawHwnd;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};
const PROGMAN_SPAWN_WORKER_MSG: u32 = 0x052C;
const MAX_PEER_WALK_STEPS: usize = 256;
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DesktopIconView { pub def_view: RawHwnd, pub host_window: RawHwnd, pub process_id: u32 }
}
impl DesktopIconView {
    pub fn is_still_valid(self) -> bool {
        is_valid_desktop_icon_view(self.def_view, Some(self.process_id))
    }
}
pub fn find_desktop_icon_view(allow_worker_spawn: bool) -> Result<DesktopIconView> {
    if let Some(found) = scan_top_level_for_def_view() {
        return Ok(found);
    }
    if allow_worker_spawn
        && let Ok(progman) = unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }
        && !progman.is_invalid()
    {
        let mut res = 0usize;
        let _ = unsafe {
            SendMessageTimeoutW(
                progman,
                PROGMAN_SPAWN_WORKER_MSG,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                1000,
                Some(&mut res),
            )
        };
        if let Some(found) = scan_top_level_for_def_view() {
            return Ok(found);
        }
        if let Ok(dv) =
            unsafe { FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
            && let Some(info) = build_view_info(dv, progman)
        {
            return Ok(info);
        }
    }
    Err(Win32Error::DesktopViewNotFound)
}
pub fn is_valid_desktop_icon_view(hwnd: RawHwnd, expected_pid: Option<u32>) -> bool {
    let n = hwnd.as_hwnd();
    if !unsafe { IsWindow(Some(n)) }.as_bool() {
        return false;
    }
    let pid = window_process_id(n);
    if pid == 0
        || expected_pid.is_some_and(|e| e != pid)
        || !class_name_eq_ignore_case(n, "SHELLDLL_DefView")
    {
        return false;
    }
    unsafe { GetParent(n) }.is_ok_and(|p| {
        !p.is_invalid()
            && (class_name_eq_ignore_case(p, "Progman") || class_name_eq_ignore_case(p, "WorkerW"))
    })
}
pub fn attach_to_desktop_owner(hwnd: RawHwnd, def_view: RawHwnd) -> Result<Option<RawHwnd>> {
    if !is_valid_desktop_icon_view(def_view, None) {
        return Err(Win32Error::DesktopViewNotFound);
    }
    set_window_owner(hwnd, Some(def_view))
}
pub fn set_window_owner(hwnd: RawHwnd, owner: Option<RawHwnd>) -> Result<Option<RawHwnd>> {
    if !hwnd.is_valid() {
        return Err(Win32Error::InvalidWindowHandle("invalid target hwnd"));
    }
    Ok(RawHwnd::new(unsafe {
        SetWindowLongPtrW(hwnd.as_hwnd(), GWLP_HWNDPARENT, owner.map_or(0, |h| h.0))
    }))
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerBandAction {
    AlreadyInBand,
    InsertAfter(RawHwnd),
    InsertAtTop,
}
pub fn compute_desktop_peer_band_action(
    hwnd: RawHwnd,
    def_view: RawHwnd,
) -> Result<PeerBandAction> {
    if !hwnd.is_valid() {
        return Err(Win32Error::InvalidWindowHandle("invalid target hwnd"));
    }
    if !is_valid_desktop_icon_view(def_view, None) {
        return Err(Win32Error::DesktopViewNotFound);
    }
    let root = unsafe { GetAncestor(def_view.as_hwnd(), GA_ROOT) };
    if root.is_invalid() {
        return Err(Win32Error::DesktopViewNotFound);
    }
    let (mut cur, mut above) = (root, HWND::default());
    for _ in 0..MAX_PEER_WALK_STEPS {
        let Ok(prev) = (unsafe { GetWindow(cur, GW_HWNDPREV) }) else {
            above = HWND::default();
            break;
        };
        if prev.is_invalid() {
            above = HWND::default();
            break;
        }
        if prev == hwnd.as_hwnd() {
            return Ok(PeerBandAction::AlreadyInBand);
        }
        if unsafe { GetWindowLongPtrW(prev, GWLP_HWNDPARENT) } == def_view.0 {
            cur = prev;
            continue;
        }
        above = prev;
        break;
    }
    if above.is_invalid()
        || above == hwnd.as_hwnd()
        || above == HWND_BOTTOM
        || (unsafe { GetWindowLongPtrW(above, GWL_EXSTYLE) } & (WS_EX_TOPMOST.0 as isize)) != 0
    {
        return Ok(PeerBandAction::InsertAtTop);
    }
    Ok(RawHwnd::from_hwnd(above).map_or(PeerBandAction::InsertAtTop, PeerBandAction::InsertAfter))
}
pub fn place_in_desktop_peer_band(hwnd: RawHwnd, def_view: RawHwnd) -> Result<PeerBandAction> {
    let action = compute_desktop_peer_band_action(hwnd, def_view)?;
    let after = match action {
        PeerBandAction::AlreadyInBand => return Ok(action),
        PeerBandAction::InsertAfter(a) => a.as_hwnd(),
        PeerBandAction::InsertAtTop => HWND_TOP,
    };
    win_ok("SetWindowPos(desktop_peer_band)", unsafe {
        SetWindowPos(
            hwnd.as_hwnd(),
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    })?;
    Ok(action)
}
getters! {
    pub fn register_taskbar_created_message() -> Option<u32> = { let m = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }; (m != 0).then_some(m) };
    pub(crate) fn class_name_eq_ignore_case(hwnd: HWND, expected: &str) -> bool = get_window_class_name(hwnd).eq_ignore_ascii_case(expected);
}
fn scan_top_level_for_def_view() -> Option<DesktopIconView> {
    unsafe extern "system" fn cb(top: HWND, lp: LPARAM) -> BOOL {
        if (class_name_eq_ignore_case(top, "Progman") || class_name_eq_ignore_case(top, "WorkerW"))
            && let Ok(dv) =
                unsafe { FindWindowExW(Some(top), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
            && let Some(info) = build_view_info(dv, top)
        {
            unsafe { *(lp.0 as *mut Option<DesktopIconView>) = Some(info) };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found = None;
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize)) };
    found
}
fn build_view_info(dv: HWND, host: HWND) -> Option<DesktopIconView> {
    let pid = window_process_id(dv);
    if dv.is_invalid() || host.is_invalid() || pid == 0 {
        return None;
    }
    Some(DesktopIconView {
        def_view: RawHwnd::from_hwnd(dv)?,
        host_window: RawHwnd::from_hwnd(host)?,
        process_id: pid,
    })
}
pub(crate) fn window_process_id(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}
pub(crate) fn get_window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        wide_slice_to_string(&buf[..n as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_created_and_desktop_view_probe() {
        assert!(register_taskbar_created_message().unwrap() != 0);
        if let Ok(v) = find_desktop_icon_view(false) {
            assert!(v.is_still_valid() && v.process_id != 0);
        }
    }
}
