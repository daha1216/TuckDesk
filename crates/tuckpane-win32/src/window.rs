//! Win32 window geometry, DWM attributes, placement clamping, capture, and backdrop delegation.

use crate::display::{
    DisplayInfo, PhysicalRect, best_display_for_rect, enumerate_displays, primary_display,
};
use crate::error::{DibSurface, Result, Win32Error, win_ok};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::sync::OnceLock;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{BitBlt, CAPTUREBLT, SRCCOPY};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MENU, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{s, w};
pub const WINDOWS_11_22H2_BUILD: u32 = 22621;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RawHwnd(pub isize);
impl RawHwnd {
    getters! {
        pub const fn new(raw: isize) -> Option<Self> = if raw == 0 { None } else { Some(Self(raw)) };
        pub fn from_hwnd(hwnd: HWND) -> Option<Self> = (!hwnd.is_invalid()).then_some(Self(hwnd.0 as isize));
        pub const fn as_hwnd(self) -> HWND = HWND(self.0 as *mut c_void);
        pub fn is_valid(self) -> bool = self.0 != 0 && unsafe { IsWindow(Some(self.as_hwnd())) }.as_bool();
    }
}
pub fn hwnd_from_window_handle<W: HasWindowHandle>(w: &W) -> Result<RawHwnd> {
    match w
        .window_handle()
        .map_err(|_| Win32Error::InvalidWindowHandle("no handle"))?
        .as_raw()
    {
        RawWindowHandle::Win32(h) => Ok(RawHwnd(h.hwnd.get())),
        _ => Err(Win32Error::InvalidWindowHandle("not Win32 HWND")),
    }
}
fn valid(h: RawHwnd) -> Result<()> {
    if h.is_valid() {
        Ok(())
    } else {
        Err(Win32Error::InvalidWindowHandle("invalid HWND"))
    }
}
fn dwm_set<T>(h: RawHwnd, attr: DWMWINDOWATTRIBUTE, v: &T) -> Result<()> {
    valid(h)?;
    win_ok("DwmSetWindowAttribute", unsafe {
        DwmSetWindowAttribute(
            h.as_hwnd(),
            attr,
            v as *const T as *const c_void,
            size_of::<T>() as u32,
        )
    })
}
fn swp(
    h: RawHwnd,
    after: Option<HWND>,
    [x, y, w, hi]: [i32; 4],
    flags: SET_WINDOW_POS_FLAGS,
) -> Result<()> {
    valid(h)?;
    win_ok("SetWindowPos", unsafe {
        SetWindowPos(h.as_hwnd(), after, x, y, w, hi, flags)
    })
}
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SavedWindowPlacement { pub normal_rect: PhysicalRect, pub maximized: bool }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct ExStylePatch { pub tool_window: Option<bool>, pub no_activate: Option<bool>, pub click_through: Option<bool>, pub app_window: Option<bool> }
}
pub fn get_window_placement(h: RawHwnd) -> Result<SavedWindowPlacement> {
    valid(h)?;
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    win_ok("GetWindowPlacement", unsafe {
        GetWindowPlacement(h.as_hwnd(), &mut wp)
    })?;
    let (dx, dy) = ws_offset(h);
    let sc = wp.showCmd;
    let min = sc == SW_SHOWMINIMIZED.0 as u32 || sc == SW_MINIMIZE.0 as u32;
    Ok(SavedWindowPlacement {
        normal_rect: shift_rect(PhysicalRect::from(wp.rcNormalPosition), dx, dy),
        maximized: sc == SW_SHOWMAXIMIZED.0 as u32
            || (min && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0),
    })
}
pub fn clamp_window_placement_to_displays(
    p: SavedWindowPlacement,
    ds: &[DisplayInfo],
) -> SavedWindowPlacement {
    let Some(w) = best_display_for_rect(p.normal_rect, ds)
        .map(|d| d.work_area)
        .filter(|r| !r.is_empty())
    else {
        return p;
    };
    let normal_rect = if p.normal_rect.is_empty() {
        let (rw, rh) = (w.width().clamp(1, 960), w.height().clamp(1, 680));
        PhysicalRect::from_xywh(
            w.left + (w.width() - rw) / 2,
            w.top + (w.height() - rh) / 2,
            rw,
            rh,
        )
    } else {
        p.normal_rect.clamp_inside(w)
    };
    SavedWindowPlacement {
        normal_rect,
        maximized: p.maximized,
    }
}
pub fn set_window_placement(h: RawHwnd, p: SavedWindowPlacement) -> Result<()> {
    valid(h)?;
    let ds = enumerate_displays()
        .or_else(|_| primary_display().map(|d| vec![d]))
        .unwrap_or_default();
    let cl = clamp_window_placement_to_displays(p, &ds);
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetWindowPlacement(h.as_hwnd(), &mut wp) };
    let (dx, dy) = ws_offset(h);
    wp.length = size_of::<WINDOWPLACEMENT>() as u32;
    wp.flags = WINDOWPLACEMENT_FLAGS(0);
    wp.rcNormalPosition = shift_rect(cl.normal_rect, -dx, -dy).into();
    wp.showCmd = if cl.maximized {
        SW_SHOWMAXIMIZED.0
    } else {
        SW_SHOWNORMAL.0
    } as u32;
    win_ok("SetWindowPlacement", unsafe {
        SetWindowPlacement(h.as_hwnd(), &wp)
    })
}
fn ws_offset(h: RawHwnd) -> (i32, i32) {
    if (unsafe { GetWindowLongPtrW(h.as_hwnd(), GWL_EXSTYLE) } & (WS_EX_TOOLWINDOW.0 as isize)) != 0
    {
        return (0, 0);
    }
    primary_display().map_or((0, 0), |p| {
        (
            p.work_area.left.saturating_sub(p.monitor_rect.left),
            p.work_area.top.saturating_sub(p.monitor_rect.top),
        )
    })
}
const fn shift_rect(r: PhysicalRect, dx: i32, dy: i32) -> PhysicalRect {
    PhysicalRect::from_ltrb(
        r.left.saturating_add(dx),
        r.top.saturating_add(dy),
        r.right.saturating_add(dx),
        r.bottom.saturating_add(dy),
    )
}
pub fn windows_build_number() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        #[repr(C)]
        struct Info {
            size: u32,
            maj: u32,
            min: u32,
            build: u32,
            plat: u32,
            csd: [u16; 128],
        }
        let Ok(nt) = (unsafe { GetModuleHandleW(w!("ntdll.dll")) }) else {
            return 0;
        };
        let Some(addr) = (unsafe { GetProcAddress(nt, s!("RtlGetVersion")) }) else {
            return 0;
        };
        let f: unsafe extern "system" fn(*mut Info) -> i32 = unsafe { std::mem::transmute(addr) };
        let mut info = Info {
            size: size_of::<Info>() as u32,
            maj: 0,
            min: 0,
            build: 0,
            plat: 0,
            csd: [0; 128],
        };
        if unsafe { f(&mut info) } == 0 {
            info.build
        } else {
            0
        }
    })
}
getters! {
    pub fn supports_system_backdrop() -> bool = windows_build_number() >= WINDOWS_11_22H2_BUILD;
    pub fn set_window_position(h: RawHwnd, x: i32, y: i32) -> Result<()> = swp(h, None, [x, y, 0, 0], SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    pub fn is_alt_modifier_down() -> bool = ((unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) } as u16) & 0x8000) != 0;
    pub fn set_cloaked(h: RawHwnd, v: bool) -> Result<()> = dwm_set(h, DWMWA_CLOAK, &i32::from(v));
    pub fn set_transitions_disabled(h: RawHwnd, v: bool) -> Result<()> = dwm_set(h, DWMWA_TRANSITIONS_FORCEDISABLED, &i32::from(v));
    pub fn set_border_color_none(h: RawHwnd) -> Result<()> = dwm_set(h, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    pub fn set_immersive_dark_mode(h: RawHwnd, v: bool) -> Result<()> = dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(v));
    pub fn dwm_flush() -> Result<()> = win_ok("DwmFlush", unsafe { DwmFlush() });
}
/// The caller supplies physical bounds in the target monitor's scale. Windows
/// may deliver a nested WM_DPICHANGED whose suggested rect scales them again.
/// On that one boundary, reconcile against the requested physical rect once.
pub fn set_window_bounds(h: RawHwnd, r: PhysicalRect) -> Result<()> {
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    let dpi = || unsafe { GetDpiForWindow(h.as_hwnd()) };
    let before = dpi();
    let apply = || {
        swp(
            h,
            None,
            [r.left, r.top, r.width(), r.height()],
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
        )
    };
    apply()?;
    if before != dpi() && get_window_bounds(h).is_ok_and(|current| current != r) {
        apply()?;
    }
    Ok(())
}
pub fn get_window_bounds(h: RawHwnd) -> Result<PhysicalRect> {
    valid(h)?;
    let mut r = RECT::default();
    win_ok("GetWindowRect", unsafe {
        GetWindowRect(h.as_hwnd(), &mut r)
    })?;
    Ok(r.into())
}
pub fn is_primary_mouse_button_down() -> bool {
    let vk = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    ((unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16) & 0x8000) != 0
}
pub fn apply_tool_window_style(h: RawHwnd, no_act: bool) -> Result<()> {
    valid(h)?;
    let n = h.as_hwnd();
    let cur = unsafe { GetWindowLongPtrW(n, GWL_STYLE) };
    let rm = (WS_CAPTION.0 | WS_THICKFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0)
        as isize;
    let next = (cur & !rm) | (WS_POPUP.0 as isize);
    if next != cur {
        unsafe { SetWindowLongPtrW(n, GWL_STYLE, next) };
    }
    apply_ex_style_patch(
        h,
        ExStylePatch {
            tool_window: Some(true),
            no_activate: Some(no_act),
            click_through: None,
            app_window: Some(false),
        },
    )
}
pub fn apply_ex_style_patch(h: RawHwnd, p: ExStylePatch) -> Result<()> {
    valid(h)?;
    let n = h.as_hwnd();
    let cur = unsafe { GetWindowLongPtrW(n, GWL_EXSTYLE) };
    let next = compute_ex_style(cur, p);
    if next != cur {
        unsafe { SetWindowLongPtrW(n, GWL_EXSTYLE, next) };
    }
    swp(
        h,
        None,
        [0; 4],
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    )
}
pub(crate) fn compute_ex_style(mut cur: isize, p: ExStylePatch) -> isize {
    for (fl, on) in [
        (WS_EX_TOOLWINDOW.0, p.tool_window),
        (WS_EX_NOACTIVATE.0, p.no_activate),
        (WS_EX_TRANSPARENT.0, p.click_through),
        (WS_EX_APPWINDOW.0, p.app_window),
    ] {
        if let Some(v) = on {
            if v {
                cur |= fl as isize;
            } else {
                cur &= !(fl as isize);
            }
        }
    }
    cur
}
pub fn is_topmost(h: RawHwnd) -> bool {
    h.is_valid()
        && (unsafe { GetWindowLongPtrW(h.as_hwnd(), GWL_EXSTYLE) } & (WS_EX_TOPMOST.0 as isize))
            != 0
}
pub fn set_topmost(h: RawHwnd, top: bool) -> Result<()> {
    swp(
        h,
        Some(if top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
        [0; 4],
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    )
}
fn show_cmd(h: RawHwnd, c: SHOW_WINDOW_CMD) {
    if h.is_valid() {
        let _ = unsafe { ShowWindow(h.as_hwnd(), c) };
    }
}
getters! {
    pub fn show_window_no_activate(h: RawHwnd) = show_cmd(h, SW_SHOWNOACTIVATE);
    pub fn show_window_normal(h: RawHwnd) = show_cmd(h, SW_SHOWNORMAL);
    pub fn hide_window(h: RawHwnd) = show_cmd(h, SW_HIDE);
    pub fn is_window_visible(h: RawHwnd) -> bool = h.is_valid() && unsafe { IsWindowVisible(h.as_hwnd()) }.as_bool();
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemBackdrop {
    Auto,
    None,
    Mica,
    Acrylic,
    MicaAlt,
}
pub fn set_system_backdrop(h: RawHwnd, b: SystemBackdrop) -> Result<()> {
    let v = match b {
        SystemBackdrop::Auto => DWMSBT_AUTO,
        SystemBackdrop::None => DWMSBT_NONE,
        SystemBackdrop::Mica => DWMSBT_MAINWINDOW,
        SystemBackdrop::Acrylic => DWMSBT_TRANSIENTWINDOW,
        SystemBackdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
    };
    dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, &v)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerPreference {
    Default,
    DoNotRound,
    Round,
    RoundSmall,
}
pub fn set_corner_preference(h: RawHwnd, p: CornerPreference) -> Result<()> {
    let v = match p {
        CornerPreference::Default => DWMWCP_DEFAULT,
        CornerPreference::DoNotRound => DWMWCP_DONOTROUND,
        CornerPreference::Round => DWMWCP_ROUND,
        CornerPreference::RoundSmall => DWMWCP_ROUNDSMALL,
    };
    dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, &v)
}
fn normalize_dib_bgra(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; raw.len()];
    for (s, d) in raw
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
    {
        let (b, g, r, a) = (s[0], s[1], s[2], s[3]);
        *d = match a {
            0 if (r | g | b) == 0 => [0, 0, 0, 0],
            0 | 255 => [b, g, r, 255],
            _ => {
                let af = u32::from(a);
                let u = |c: u8| ((u32::from(c) * 255 + af / 2) / af).min(255) as u8;
                [u(b), u(g), u(r), a]
            }
        };
    }
    out
}
pub fn capture_window_bgra(h: RawHwnd) -> Result<(u32, u32, Vec<u8>)> {
    valid(h)?;
    let r = get_window_bounds(h)?;
    let (w, hi) = (r.width(), r.height());
    if w <= 0 || hi <= 0 {
        return Err(Win32Error::InvalidArgument("zero-sized window".into()));
    }
    let s = DibSurface::new(w, hi)?;
    if !unsafe { PrintWindow(h.as_hwnd(), s.mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool() } {
        win_ok("BitBlt", unsafe {
            BitBlt(
                s.mem_dc,
                0,
                0,
                w,
                hi,
                Some(s.screen_dc.0),
                r.left,
                r.top,
                SRCCOPY | CAPTUREBLT,
            )
        })?;
    }
    Ok((w as u32, hi as u32, normalize_dib_bgra(s.as_slice())))
}
pub fn capture_window_png(h: RawHwnd, out: &Path) -> Result<()> {
    let (w, hi, mut px) = capture_window_bgra(h)?;
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    if let Some(par) = out.parent() {
        std::fs::create_dir_all(par)?;
    }
    image::RgbaImage::from_raw(w, hi, px)
        .ok_or_else(|| Win32Error::InvalidArgument("bad RGBA".into()))?
        .save(out)
        .map_err(|e| Win32Error::InvalidArgument(format!("save PNG: {e}")))
}
pub fn blur_bgra_acrylic_backdrop(
    w: u32,
    h: u32,
    bgra: &[u8],
    dark: bool,
    s: f32,
) -> (u32, u32, Vec<u8>) {
    crate::wallpaper::blur_and_tint_bgra_fast(w, h, bgra, dark, s)
}
pub fn trim_process_heap_safely() {
    use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
    if let Ok(heap) = unsafe { GetProcessHeap() }
        && !heap.is_invalid()
    {
        let _ = unsafe { HeapCompact(heap, HEAP_FLAGS(0)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_placement_build_heap_and_dib_smoke() {
        trim_process_heap_safely();
        let ex = compute_ex_style(
            (WS_EX_APPWINDOW.0 | WS_EX_TOPMOST.0) as isize,
            ExStylePatch {
                tool_window: Some(true),
                no_activate: Some(true),
                click_through: Some(true),
                app_window: Some(false),
            },
        );
        assert!(
            ex & (WS_EX_TOOLWINDOW.0 as isize) != 0
                && ex & (WS_EX_APPWINDOW.0 as isize) == 0
                && ex & (WS_EX_TOPMOST.0 as isize) != 0
        );
        let null = RawHwnd(0);
        assert!(
            !null.is_valid()
                && !is_topmost(null)
                && apply_tool_window_style(null, true).is_err()
                && capture_window_bgra(null).is_err()
        );
        assert!(
            windows_build_number() >= 10240
                && supports_system_backdrop() == (windows_build_number() >= WINDOWS_11_22H2_BUILD)
        );
        let mon = crate::shell_events::ShellBroadcastMonitor::start_default().unwrap();
        assert!(!get_window_placement(mon.hwnd()).unwrap().maximized);
        let dib = normalize_dib_bgra(&[0, 0, 0, 0, 10, 20, 30, 0, 64, 32, 16, 128]);
        assert!(dib[0..8] == [0, 0, 0, 0, 10, 20, 30, 255] && (i32::from(dib[8]) - 128).abs() <= 1);
        assert_eq!(
            blur_bgra_acrylic_backdrop(0, 10, &[], false, 1.0),
            (0, 0, Vec::new())
        );
    }
}
