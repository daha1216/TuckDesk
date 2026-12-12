//! Dedicated invisible top-level Win32 window monitoring shell broadcasts
//! (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE`, `WM_POWERBROADCAST`).

use crate::desktop_layer::register_taskbar_created_message;
use crate::error::{HiddenWindow, Result, Win32Error, wide_slice_to_string};
use crate::window::RawHwnd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use tracing::debug;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;
const WM_APP_SHUTDOWN: u32 = WM_APP + 1;
const MAX_SETTING_AREA_UTF16: usize = 512;
pub const DEFAULT_SHELL_EVENT_CHANNEL_CAPACITY: usize = 64;
static MONITOR_CLASS_SEQ: AtomicU64 = AtomicU64::new(0);
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellBroadcastEvent {
    TaskbarCreated,
    DisplayChanged,
    SettingChanged { action: u32, area: Option<String> },
    PowerResume,
}
impl ShellBroadcastEvent {
    pub fn is_theme_or_color_change(&self) -> bool {
        matches!(self, Self::SettingChanged { area: Some(a), .. } if a.eq_ignore_ascii_case("ImmersiveColorSet") || a.eq_ignore_ascii_case("WindowsThemeElement"))
    }
    pub fn is_wallpaper_change(&self) -> bool {
        match self {
            Self::DisplayChanged => true,
            Self::SettingChanged { action, area } => {
                *action == SPI_SETDESKWALLPAPER.0
                    || area.as_deref().is_some_and(|a| {
                        ["Desktop", "WindowsThemeElement", "ImmersiveColorSet"]
                            .iter()
                            .any(|k| a.eq_ignore_ascii_case(k))
                    })
            }
            _ => false,
        }
    }
}
pub_structs! {
    #[derive(Debug)]
    pub struct ShellBroadcastMonitor { thread_id: u32, hwnd: RawHwnd, running: Arc<AtomicBool>, join_handle: Option<JoinHandle<()>>, events_rx: async_channel::Receiver<ShellBroadcastEvent> }
    struct MonitorState { tx: async_channel::Sender<ShellBroadcastEvent>, taskbar_msg: Option<u32> }
}
impl ShellBroadcastMonitor {
    getters! {
        pub fn start_default() -> Result<Self> = Self::start(DEFAULT_SHELL_EVENT_CHANNEL_CAPACITY);
        pub fn events(&self) -> async_channel::Receiver<ShellBroadcastEvent> = self.events_rx.clone();
        pub fn hwnd(&self) -> RawHwnd = self.hwnd;
        pub fn is_running(&self) -> bool = self.running.load(Ordering::Acquire);
    }
    pub fn start(cap: usize) -> Result<Self> {
        let (tx, rx) = async_channel::bounded(cap.max(16));
        let running = Arc::new(AtomicBool::new(true));
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(u32, RawHwnd)>>(1);
        let run_c = Arc::clone(&running);
        let handle = thread::Builder::new()
            .name("tuckpane-shell-broadcast".into())
            .spawn(move || run_monitor_thread(tx, run_c, init_tx))
            .map_err(Win32Error::Io)?;
        match init_rx.recv() {
            Ok(Ok((thread_id, hwnd))) => Ok(Self {
                thread_id,
                hwnd,
                running,
                join_handle: Some(handle),
                events_rx: rx,
            }),
            res => {
                running.store(false, Ordering::Release);
                let _ = handle.join();
                Err(res.ok().and_then(Result::err).unwrap_or_else(|| {
                    Win32Error::InvalidArgument("broadcast thread terminated".into())
                }))
            }
        }
    }
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        HiddenWindow::stop_thread(
            self.thread_id,
            self.hwnd.as_hwnd(),
            WM_APP_SHUTDOWN,
            self.join_handle.take(),
        );
    }
}
impl Drop for ShellBroadcastMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}
fn run_monitor_thread(
    tx: async_channel::Sender<ShellBroadcastEvent>,
    running: Arc<AtomicBool>,
    init_tx: mpsc::SyncSender<Result<(u32, RawHwnd)>>,
) {
    let mut msg = MSG::default();
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    let tid = unsafe { GetCurrentThreadId() };
    let cls = format!(
        "TuckPaneShellBroadcast_{}_{}",
        std::process::id(),
        MONITOR_CLASS_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let win = match HiddenWindow::create(
        &cls,
        "TuckPaneShellBroadcastMonitor",
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        None,
        Some(wnd_proc),
    ) {
        Ok(w) => w,
        Err(e) => {
            running.store(false, Ordering::Release);
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    let state = Box::new(MonitorState {
        tx,
        taskbar_msg: register_taskbar_created_message(),
    });
    unsafe {
        SetWindowLongPtrW(
            win.hwnd,
            GWLP_USERDATA,
            (&*state as *const MonitorState) as isize,
        )
    };
    let _ = init_tx.send(Ok((tid, RawHwnd(win.hwnd.0 as isize))));
    HiddenWindow::pump_messages(Some(&running));
    running.store(false, Ordering::Release);
}
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if msg == WM_APP_SHUTDOWN {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const MonitorState;
        if !ptr.is_null() {
            let st = unsafe { &*ptr };
            let ev = if st.taskbar_msg.is_some_and(|m| m != 0 && msg == m) {
                Some(ShellBroadcastEvent::TaskbarCreated)
            } else {
                match msg {
                    WM_DISPLAYCHANGE => Some(ShellBroadcastEvent::DisplayChanged),
                    WM_SETTINGCHANGE => Some(ShellBroadcastEvent::SettingChanged {
                        action: wparam.0 as u32,
                        area: read_setting_area(lparam),
                    }),
                    WM_POWERBROADCAST
                        if matches!(
                            wparam.0 as u32,
                            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
                        ) =>
                    {
                        Some(ShellBroadcastEvent::PowerResume)
                    }
                    _ => None,
                }
            };
            if let Some(ev) = ev {
                debug!(?ev, "received Win32 shell broadcast event");
                let _ = st.tx.try_send(ev);
                if msg == WM_POWERBROADCAST {
                    return LRESULT(1);
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }))
    .unwrap_or(LRESULT(0))
}
fn read_setting_area(lparam: LPARAM) -> Option<String> {
    if lparam.0 == 0 {
        return None;
    }
    let ptr = lparam.0 as *const u16;
    let mut len = 0;
    while len < MAX_SETTING_AREA_UTF16 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let s = wide_slice_to_string(unsafe { std::slice::from_raw_parts(ptr, len) });
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::to_wide_null;

    #[test]
    fn shell_broadcast_monitor_receives_events_and_stops_cleanly() {
        let mut m = ShellBroadcastMonitor::start_default().unwrap();
        let (hwnd, rx, tb, aw) = (
            m.hwnd(),
            m.events(),
            register_taskbar_created_message().unwrap(),
            to_wide_null("ImmersiveColorSet"),
        );
        let send = |msg, w, l| unsafe {
            let _ = SendMessageW(hwnd.as_hwnd(), msg, Some(WPARAM(w)), Some(LPARAM(l)));
        };
        send(tb, 0, 0);
        send(WM_DISPLAYCHANGE, 32, 0);
        send(WM_SETTINGCHANGE, 0, aw.as_ptr() as isize);
        send(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND as usize, 0);
        assert!(
            rx.recv_blocking().unwrap() == ShellBroadcastEvent::TaskbarCreated
                && rx.recv_blocking().unwrap() == ShellBroadcastEvent::DisplayChanged
                && rx.recv_blocking().unwrap().is_theme_or_color_change()
                && rx.recv_blocking().unwrap() == ShellBroadcastEvent::PowerResume
        );
        m.stop();
        assert!(!m.is_running() && !hwnd.is_valid());
    }
}
