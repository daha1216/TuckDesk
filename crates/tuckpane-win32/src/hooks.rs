//! Dedicated native-thread `WH_MOUSE_LL` desktop marquee & click hook.

use crate::desktop_layer::{class_name_eq_ignore_case, find_desktop_icon_view, window_process_id};
use crate::display::{PhysicalPoint, PhysicalRect};
use crate::error::{Result, Win32Error};
use crate::window::RawHwnd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::*;
const MARQUEE_DRAG_THRESHOLD_PX: i32 = 6;
const MARQUEE_UPDATE_THROTTLE: Duration = Duration::from_millis(16);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseHookEvent {
    MarqueeUpdated { rect: PhysicalRect },
    MarqueeCompleted { rect: PhysicalRect },
    DesktopEmptyClick { point: PhysicalPoint },
    OutsideMouseDown { point: PhysicalPoint },
}
pub_structs! {
    struct HookState { tx: async_channel::Sender<MouseHookEvent>, cached_def_view: Mutex<Option<RawHwnd>>, tracking: Mutex<TrackingState> }
    #[derive(Debug, Default)]
    struct TrackingState { active: bool, start: PhysicalPoint, dragging: bool, last_emit: Option<Instant> }
    pub struct DesktopMouseHook { thread_id: Arc<AtomicU32>, running: Arc<AtomicBool>, join_handle: Option<JoinHandle<()>>, events_rx: async_channel::Receiver<MouseHookEvent> }
}
static ACTIVE_HOOK_STATE: OnceLock<Mutex<Option<Arc<HookState>>>> = OnceLock::new();
static TRACKING_ACTIVE: AtomicBool = AtomicBool::new(false);
fn state_slot() -> &'static Mutex<Option<Arc<HookState>>> {
    ACTIVE_HOOK_STATE.get_or_init(|| Mutex::new(None))
}
fn clear_state() {
    TRACKING_ACTIVE.store(false, Ordering::Release);
    if let Ok(mut g) = state_slot().lock() {
        *g = None;
    }
}
fn start_tracking(st: &HookState, pt: PhysicalPoint) {
    if let Ok(mut t) = st.tracking.try_lock() {
        *t = TrackingState {
            active: true,
            start: pt,
            dragging: false,
            last_emit: None,
        };
        TRACKING_ACTIVE.store(true, Ordering::Release);
    }
}
impl DesktopMouseHook {
    pub fn start(cap: usize) -> Result<Self> {
        let (tx, rx) = async_channel::bounded(cap.max(16));
        let state = Arc::new(HookState {
            tx,
            cached_def_view: Mutex::new(None),
            tracking: Mutex::new(TrackingState::default()),
        });
        {
            let mut slot = state_slot()
                .lock()
                .map_err(|_| Win32Error::InvalidArgument("hook mutex poisoned".into()))?;
            if slot.is_some() {
                return Err(Win32Error::InvalidArgument(
                    "DesktopMouseHook already running".into(),
                ));
            }
            *slot = Some(state);
        }
        let (tid, running) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(true)));
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<u32>>(1);
        let (tc, rc) = (Arc::clone(&tid), Arc::clone(&running));
        let handle = thread::Builder::new()
            .name("tuckpane-mouse-ll-hook".into())
            .spawn(move || run_hook_thread(tc, rc, init_tx))
            .map_err(|e| {
                clear_state();
                Win32Error::Io(e)
            })?;
        match init_rx.recv() {
            Ok(Ok(_)) => Ok(Self {
                thread_id: tid,
                running,
                join_handle: Some(handle),
                events_rx: rx,
            }),
            res => {
                clear_state();
                let _ = handle.join();
                Err(res
                    .ok()
                    .and_then(Result::err)
                    .unwrap_or_else(|| Win32Error::InvalidArgument("mouse hook terminated".into())))
            }
        }
    }
    getters! {
        pub fn events(&self) -> async_channel::Receiver<MouseHookEvent> = self.events_rx.clone();
        pub fn is_running(&self) -> bool = self.running.load(Ordering::Acquire);
    }
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        TRACKING_ACTIVE.store(false, Ordering::Release);
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
        clear_state();
    }
}
impl Drop for DesktopMouseHook {
    fn drop(&mut self) {
        self.stop();
    }
}
fn run_hook_thread(
    tid_out: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::SyncSender<Result<u32>>,
) {
    let mut msg = MSG::default();
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    let tid = unsafe { GetCurrentThreadId() };
    tid_out.store(tid, Ordering::Release);
    let module = unsafe { GetModuleHandleW(None) }.ok();
    let Ok(hook) = (unsafe {
        SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(low_level_mouse_proc),
            module.map(Into::into),
            0,
        )
    }) else {
        running.store(false, Ordering::Release);
        let _ = init_tx.send(Err(Win32Error::last_os_error("SetWindowsHookExW")));
        return;
    };
    let _ = init_tx.send(Ok(tid));
    while running.load(Ordering::Acquire) && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    running.store(false, Ordering::Release);
    clear_state();
}
unsafe extern "system" fn low_level_mouse_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let message = wparam.0 as u32;
        if message == WM_MOUSEMOVE && !TRACKING_ACTIVE.load(Ordering::Relaxed) {
            return unsafe { CallNextHookEx(None, code, wparam, lparam) };
        }
        if matches!(
            message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP
        ) {
            let info = unsafe { std::ptr::read_unaligned(lparam.0 as *const MSLLHOOKSTRUCT) };
            handle_mouse_message(message, PhysicalPoint::from(info.pt));
        }
    }
    unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) }
}
fn handle_mouse_message(message: u32, pt: PhysicalPoint) {
    if message == WM_LBUTTONUP {
        TRACKING_ACTIVE.store(false, Ordering::Release);
    }
    let Some(st) = state_slot()
        .try_lock()
        .ok()
        .and_then(|s| s.as_ref().cloned())
    else {
        return;
    };
    match message {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let hwnd = unsafe { WindowFromPoint(POINT::from(pt)) };
            if is_current_process_window(hwnd) {
                return;
            }
            let _ = st
                .tx
                .try_send(MouseHookEvent::OutsideMouseDown { point: pt });
            if message == WM_LBUTTONDOWN && is_desktop_point_for_hwnd(hwnd, &st) {
                start_tracking(&st, pt);
            }
        }
        WM_MOUSEMOVE => {
            let Ok(mut t) = st.tracking.try_lock() else {
                return;
            };
            if !t.active {
                return;
            }
            if !t.dragging {
                if (pt.x - t.start.x).abs() < MARQUEE_DRAG_THRESHOLD_PX
                    && (pt.y - t.start.y).abs() < MARQUEE_DRAG_THRESHOLD_PX
                {
                    return;
                }
                t.dragging = true;
            }
            let now = Instant::now();
            if t.last_emit
                .is_some_and(|p| now.duration_since(p) < MARQUEE_UPDATE_THROTTLE)
            {
                return;
            }
            t.last_emit = Some(now);
            let rect = normalized_rect(t.start, pt);
            drop(t);
            let _ = st.tx.try_send(MouseHookEvent::MarqueeUpdated { rect });
        }
        WM_LBUTTONUP => {
            let ev = {
                let Ok(mut t) = st.tracking.try_lock() else {
                    return;
                };
                if !t.active {
                    return;
                }
                let (start, dragging) = (t.start, t.dragging);
                *t = TrackingState::default();
                if dragging {
                    MouseHookEvent::MarqueeCompleted {
                        rect: normalized_rect(start, pt),
                    }
                } else {
                    MouseHookEvent::DesktopEmptyClick { point: pt }
                }
            };
            let _ = st.tx.try_send(ev);
        }
        _ => {}
    }
}
fn is_current_process_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let pid = window_process_id(hwnd);
    pid != 0 && pid == unsafe { GetCurrentProcessId() }
}
pub const fn classify_desktop_point(
    hit_pid: u32,
    current_pid: u32,
    same_as_def_view: bool,
    ga_parent_is_def_view: bool,
    ga_root_matches_def_view: bool,
    listview_child_of_def_view: bool,
) -> bool {
    if hit_pid != 0 && hit_pid == current_pid {
        return false;
    }
    same_as_def_view
        || ga_parent_is_def_view
        || ga_root_matches_def_view
        || listview_child_of_def_view
}
pub fn is_point_outside_rects(pt: PhysicalPoint, rects: &[PhysicalRect]) -> bool {
    !rects.iter().any(|r| !r.is_empty() && r.contains_point(pt))
}
fn is_desktop_point_for_hwnd(hwnd: HWND, st: &HookState) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let hit_pid = window_process_id(hwnd);
    let current_pid = unsafe { GetCurrentProcessId() };
    if hit_pid != 0 && hit_pid == current_pid {
        return false;
    }
    let cached = st.cached_def_view.try_lock().ok().and_then(|g| *g);
    let dv = match cached {
        Some(v) if unsafe { IsWindow(Some(v.as_hwnd())) }.as_bool() => Some(v),
        _ => {
            let found = find_desktop_icon_view(false).ok().map(|v| v.def_view);
            if let Ok(mut g) = st.cached_def_view.try_lock() {
                *g = found;
            }
            found
        }
    };
    // Use GA_PARENT (true child-parent only), NEVER GetParent() which returns GW_OWNER
    // for top-level WS_POPUP windows attached to SHELLDLL_DefView.
    let ga_parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
    let (same, par_dv, root_dv) = if let Some(dv) = dv {
        let dh = dv.as_hwnd();
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let dh_root = unsafe { GetAncestor(dh, GA_ROOT) };
        (
            hwnd == dh,
            !ga_parent.is_invalid() && ga_parent == dh,
            !root.is_invalid() && root == dh_root,
        )
    } else {
        (false, false, false)
    };
    let lv = class_name_eq_ignore_case(hwnd, "SysListView32")
        && !ga_parent.is_invalid()
        && class_name_eq_ignore_case(ga_parent, "SHELLDLL_DefView");
    classify_desktop_point(hit_pid, current_pid, same, par_dv, root_dv, lv)
}
pub(crate) fn normalized_rect(a: PhysicalPoint, b: PhysicalPoint) -> PhysicalRect {
    PhysicalRect::from_ltrb(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn normalized_rect_and_mouse_hook_lifecycle() {
        assert_eq!(
            normalized_rect(PhysicalPoint::new(500, 400), PhysicalPoint::new(120, 90)),
            PhysicalRect::from_ltrb(120, 90, 500, 400)
        );
        let mut hook = DesktopMouseHook::start(32).unwrap();
        assert!(hook.is_running() && !TRACKING_ACTIVE.load(Ordering::Relaxed));
        let st = state_slot().lock().unwrap().as_ref().cloned();
        if let Some(st) = st {
            start_tracking(&st, PhysicalPoint::new(10, 10));
            assert!(TRACKING_ACTIVE.load(Ordering::Relaxed));
            handle_mouse_message(WM_LBUTTONUP, PhysicalPoint::new(10, 10));
            assert!(!TRACKING_ACTIVE.load(Ordering::Relaxed));
            start_tracking(&st, PhysicalPoint::new(20, 20));
            assert!(TRACKING_ACTIVE.load(Ordering::Relaxed));
        }
        hook.stop();
        assert!(!hook.is_running() && !TRACKING_ACTIVE.load(Ordering::Relaxed));
    }

    #[test]
    fn owned_popup_or_own_process_window_never_classified_as_desktop() {
        // Own-process window (e.g. TuckPane WS_POPUP owned by SHELLDLL_DefView) must ALWAYS be false.
        assert!(!classify_desktop_point(
            9536, 9536, false, false, false, false
        ));
        assert!(!classify_desktop_point(9536, 9536, false, true, true, true));
        // Another process's top-level popup owned by SHELLDLL_DefView (GA_PARENT != dv, GA_ROOT != Progman).
        assert!(!classify_desktop_point(
            4321, 9536, false, false, false, false
        ));
        // Real Explorer SysListView32 FolderView child of SHELLDLL_DefView.
        assert!(classify_desktop_point(1200, 9536, false, true, true, true));
        assert!(classify_desktop_point(1200, 9536, true, false, true, false));
    }

    proptest! {
        #[test]
        fn prop_own_pid_is_never_desktop(
            pid in 1u32..u32::MAX,
            same in any::<bool>(),
            par_dv in any::<bool>(),
            root_dv in any::<bool>(),
            lv in any::<bool>(),
        ) {
            prop_assert!(!classify_desktop_point(pid, pid, same, par_dv, root_dv, lv));
        }

        #[test]
        fn prop_physical_rect_hit_test_high_dpi_multi_monitor(
            left in -3840i32..3840i32,
            top in -2160i32..2160i32,
            w in 120i32..1600i32,
            h in 120i32..1200i32,
            fx in 0u32..1000u32,
            fy in 0u32..1000u32,
        ) {
            let rect = PhysicalRect::from_xywh(left, top, w, h);
            let ix = left + ((i64::from(w) * i64::from(fx)) / 1000) as i32;
            let iy = top + ((i64::from(h) * i64::from(fy)) / 1000) as i32;
            prop_assert!(!is_point_outside_rects(PhysicalPoint::new(ix, iy), &[rect]));
            prop_assert!(is_point_outside_rects(PhysicalPoint::new(rect.left - 1, iy), &[rect]));
            prop_assert!(is_point_outside_rects(PhysicalPoint::new(rect.right, iy), &[rect]));
            prop_assert!(is_point_outside_rects(PhysicalPoint::new(ix, rect.top - 1), &[rect]));
            prop_assert!(is_point_outside_rects(PhysicalPoint::new(ix, rect.bottom), &[rect]));
        }
    }
}
