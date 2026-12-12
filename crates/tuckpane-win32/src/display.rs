//! Physical-pixel multi-monitor enumeration and mixed-DPI safe geometry.

use crate::error::{Result, Win32Error, wide_slice_to_string, win_ok};
use crate::window::RawHwnd;
use std::mem::size_of;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, MONITORINFOF_PRIMARY};
use windows::core::BOOL;
pub const BASELINE_DPI: u32 = 96;
pub_structs! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
    pub struct PhysicalPoint { pub x: i32, pub y: i32 }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
    pub struct PhysicalRect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
    #[derive(Debug, Clone, PartialEq)]
    pub struct DisplayInfo { pub hmonitor: isize, pub device_name: String, pub monitor_rect: PhysicalRect, pub work_area: PhysicalRect, pub dpi_x: u32, pub dpi_y: u32, pub is_primary: bool }
}
impl PhysicalPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}
impl From<POINT> for PhysicalPoint {
    fn from(p: POINT) -> Self {
        Self { x: p.x, y: p.y }
    }
}
impl From<PhysicalPoint> for POINT {
    fn from(p: PhysicalPoint) -> Self {
        Self { x: p.x, y: p.y }
    }
}
impl PhysicalRect {
    getters! {
        pub const fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self = Self { left, top, right, bottom };
        pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self = Self { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) };
        pub const fn width(&self) -> i32 = { let w = self.right.saturating_sub(self.left); if w > 0 { w } else { 0 } };
        pub const fn height(&self) -> i32 = { let h = self.bottom.saturating_sub(self.top); if h > 0 { h } else { 0 } };
        pub const fn is_empty(&self) -> bool = self.right <= self.left || self.bottom <= self.top;
        pub const fn center(&self) -> PhysicalPoint = PhysicalPoint { x: self.left.saturating_add(self.width() / 2), y: self.top.saturating_add(self.height() / 2) };
        pub const fn contains_point(&self, p: PhysicalPoint) -> bool = p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom;
        pub const fn area(&self) -> i64 = (self.width() as i64) * (self.height() as i64);
    }
    pub fn intersect(&self, o: PhysicalRect) -> Option<PhysicalRect> {
        let (l, t, r, b) = (
            self.left.max(o.left),
            self.top.max(o.top),
            self.right.min(o.right),
            self.bottom.min(o.bottom),
        );
        (r > l && b > t).then_some(Self::from_ltrb(l, t, r, b))
    }
    pub fn clamp_inside(&self, b: PhysicalRect) -> PhysicalRect {
        if b.is_empty() {
            return *self;
        }
        let (w, h) = (self.width().min(b.width()), self.height().min(b.height()));
        let (ml, mt) = (
            b.right.saturating_sub(w).max(b.left),
            b.bottom.saturating_sub(h).max(b.top),
        );
        Self::from_xywh(self.left.clamp(b.left, ml), self.top.clamp(b.top, mt), w, h)
    }
}
impl From<RECT> for PhysicalRect {
    fn from(r: RECT) -> Self {
        Self::from_ltrb(r.left, r.top, r.right, r.bottom)
    }
}
impl From<PhysicalRect> for RECT {
    fn from(r: PhysicalRect) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}
impl DisplayInfo {
    pub fn scale_factor(&self) -> f64 {
        f64::from(self.dpi_x.max(BASELINE_DPI)) / f64::from(BASELINE_DPI)
    }
}
pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
    unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        if let Ok(info) = query_monitor_info(hm) {
            unsafe { &mut *(lp.0 as *mut Vec<DisplayInfo>) }.push(info);
        }
        BOOL(1)
    }
    let mut ds: Vec<DisplayInfo> = Vec::new();
    let ok =
        unsafe { EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut ds as *mut _ as isize)) };
    if !ok.as_bool() && ds.is_empty() {
        return Err(Win32Error::last_os_error("EnumDisplayMonitors"));
    }
    ds.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.monitor_rect.left.cmp(&b.monitor_rect.left))
            .then_with(|| a.monitor_rect.top.cmp(&b.monitor_rect.top))
            .then_with(|| a.device_name.cmp(&b.device_name))
    });
    Ok(ds)
}
fn mon_info(hm: HMONITOR, api: &'static str) -> Result<DisplayInfo> {
    if hm.is_invalid() {
        Err(Win32Error::last_os_error(api))
    } else {
        query_monitor_info(hm)
    }
}
pub fn primary_display() -> Result<DisplayInfo> {
    mon_info(
        unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) },
        "MonitorFromPoint",
    )
}
pub fn cursor_position() -> Result<PhysicalPoint> {
    let mut pt = POINT::default();
    win_ok("GetCursorPos", unsafe { GetCursorPos(&mut pt) })?;
    Ok(pt.into())
}
pub fn display_from_point(pt: PhysicalPoint) -> Result<DisplayInfo> {
    mon_info(
        unsafe { MonitorFromPoint(pt.into(), MONITOR_DEFAULTTONEAREST) },
        "MonitorFromPoint",
    )
}
pub fn display_from_window(hwnd: RawHwnd) -> Result<DisplayInfo> {
    if !hwnd.is_valid() {
        return Err(Win32Error::InvalidWindowHandle("invalid HWND"));
    }
    mon_info(
        unsafe { MonitorFromWindow(hwnd.as_hwnd(), MONITOR_DEFAULTTONEAREST) },
        "MonitorFromWindow",
    )
}
pub fn best_display_for_rect(rect: PhysicalRect, displays: &[DisplayInfo]) -> Option<&DisplayInfo> {
    if let Some((best, area)) = displays
        .iter()
        .map(|d| (d, rect.intersect(d.work_area).map_or(0, |r| r.area())))
        .max_by_key(|&(_, a)| a)
        && area > 0
    {
        return Some(best);
    }
    let c = rect.center();
    displays.iter().min_by_key(|d| {
        let dc = d.work_area.center();
        let (dx, dy) = (
            i64::from(c.x) - i64::from(dc.x),
            i64::from(c.y) - i64::from(dc.y),
        );
        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
    })
}
fn query_monitor_info(hm: HMONITOR) -> Result<DisplayInfo> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(hm, &mut info.monitorInfo as *mut _) }.as_bool() {
        return Err(Win32Error::last_os_error("GetMonitorInfoW"));
    }
    let (mut dx, mut dy) = (BASELINE_DPI, BASELINE_DPI);
    if unsafe { GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_err() {
        (dx, dy) = (BASELINE_DPI, BASELINE_DPI);
    }
    Ok(DisplayInfo {
        hmonitor: hm.0 as isize,
        device_name: wide_slice_to_string(&info.szDevice),
        monitor_rect: info.monitorInfo.rcMonitor.into(),
        work_area: info.monitorInfo.rcWork.into(),
        dpi_x: dx,
        dpi_y: dy,
        is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_monitor_enumeration_smoke() {
        assert!(!enumerate_displays().unwrap().is_empty());
        let p = primary_display().unwrap();
        assert!(p.is_primary && !p.monitor_rect.is_empty());
        assert!(
            !display_from_point(p.work_area.center())
                .unwrap()
                .work_area
                .is_empty()
        );
        assert!(matches!(
            display_from_window(RawHwnd(0)),
            Err(Win32Error::InvalidWindowHandle(_))
        ));
    }
}
