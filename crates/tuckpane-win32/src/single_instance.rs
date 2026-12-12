//! Single-instance named mutex/event IPC, `WM_COPYDATA` CLI forwarding, CLI parser, and env hygiene.

use crate::error::{HiddenWindow, OwnedHandle, Result, Win32Error, pcw, to_wide_null, win_ok};
use crate::window::RawHwnd;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::{OsString, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, warn};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
pub const TEST_ROOT_ENV_VAR: &str = "TUCKPANE_TEST_ROOT";
const PRIMARY_MUTEX: &str = "Local\\TuckPane-019d2f2d-0bfb-7ff0-98f5-d93093bb0b5d";
const LEGACY_MUTEX: &str = "Local\\GlassFolder-019d2f2d-0bfb-7ff0-98f5-d93093bb0b5d";
const IPC_CLASS: &str = "TuckPaneSingleInstanceIpc";
const IPC_TITLE: &str = "TuckPane-IPC-019d2f2d-0bfb-7ff0-98f5-d93093bb0b5d";
pub const COPYDATA_MAGIC: usize = 0x5450_434C;
const MAX_PAYLOAD: usize = 64 * 1024;
const COPYDATA_TIMEOUT_MS: u32 = 3000;
const WM_APP_SHUTDOWN: u32 = WM_APP + 1;
const SCRUBBED_ENV: &[&str] = &[
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ELECTRON_ENABLE_LOGGING",
    "ELECTRON_ENABLE_STACK_DUMPING",
    "ELECTRON_DEFAULT_ERROR_MODE",
    "NODE_OPTIONS",
];
pub fn scrub_launch_environment() -> usize {
    SCRUBBED_ENV
        .iter()
        .filter(|&&k| {
            let hit = std::env::var_os(k).is_some();
            if hit {
                unsafe { std::env::remove_var(k) };
            }
            hit
        })
        .count()
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SingleInstanceNames {
        pub primary_mutex: String, pub legacy_mutex: String, pub activate_event: String,
        pub activate_ack_event: String, pub ipc_window_class: String,
        pub ipc_window_title: String, pub isolation_suffix: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ForwardedLaunch { pub args: Vec<String>, pub launch_action: PrimaryLaunchAction }
    pub struct SingleInstanceGuard {
        ipc: Option<(u32, RawHwnd, JoinHandle<()>)>, names: SingleInstanceNames,
        activate: OwnedHandle, ack: OwnedHandle, is_primary: bool, recovered: bool,
        rx: async_channel::Receiver<ForwardedLaunch>,
    }
}
impl SingleInstanceNames {
    pub fn from_env() -> Self {
        let r = std::env::var_os(TEST_ROOT_ENV_VAR)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self::for_test_root(r.as_deref())
    }
    pub fn for_test_root(root: Option<&Path>) -> Self {
        let suffix = root.filter(|p| !p.as_os_str().is_empty()).map(|p| {
            let norm = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
            hex::encode_upper(&Sha256::digest(norm.to_string_lossy().as_bytes())[..6])
        });
        let s = |b: &str, sep: &str| {
            suffix
                .as_ref()
                .map_or_else(|| b.into(), |x| format!("{b}{sep}{x}"))
        };
        let primary_mutex = s(PRIMARY_MUTEX, "-");
        Self {
            activate_event: format!("{primary_mutex}-activate"),
            activate_ack_event: format!("{primary_mutex}-activate-ack"),
            primary_mutex,
            legacy_mutex: s(LEGACY_MUTEX, "-"),
            ipc_window_class: s(IPC_CLASS, "_"),
            ipc_window_title: s(IPC_TITLE, "-"),
            isolation_suffix: suffix,
        }
    }
}
/// Safely reads an arbitrarily aligned `COPYDATASTRUCT` prefix from `raw_cds` via
/// `std::ptr::read_unaligned` and decodes its payload slice.
///
/// # Safety
/// If `raw_cds.len() >= size_of::<COPYDATASTRUCT>()` and the embedded `COPYDATASTRUCT`
/// has matching magic, non-zero `cbData <= 64 KiB`, and non-null `lpData`, then `lpData`
/// must point to at least `cbData` readable bytes.
pub unsafe fn decode_copydata_unaligned_bytes(raw_cds: &[u8]) -> Result<Vec<String>> {
    if raw_cds.len() < std::mem::size_of::<COPYDATASTRUCT>() {
        return Err(Win32Error::InvalidArgument(
            "truncated COPYDATASTRUCT".into(),
        ));
    }
    let cds = unsafe { std::ptr::read_unaligned(raw_cds.as_ptr().cast::<COPYDATASTRUCT>()) };
    unsafe { decode_copydata_struct(cds) }
}
unsafe fn decode_copydata_struct(cds: COPYDATASTRUCT) -> Result<Vec<String>> {
    let len = cds.cbData as usize;
    if cds.dwData != COPYDATA_MAGIC || len == 0 || len > MAX_PAYLOAD || cds.lpData.is_null() {
        return Err(Win32Error::InvalidArgument("invalid WM_COPYDATA".into()));
    }
    decode_copydata_payload(cds.dwData, unsafe {
        std::slice::from_raw_parts(cds.lpData as *const u8, len)
    })
}
pub fn encode_copydata_payload(args: &[String]) -> Result<Vec<u8>> {
    let enc = serde_json::to_vec(args)
        .map_err(|e| Win32Error::InvalidArgument(format!("encode: {e}")))?;
    if enc.len() > MAX_PAYLOAD {
        return Err(Win32Error::InvalidArgument(
            "WM_COPYDATA exceeds 64 KiB".into(),
        ));
    }
    Ok(enc)
}
pub fn decode_copydata_payload(dw_data: usize, payload: &[u8]) -> Result<Vec<String>> {
    if dw_data != COPYDATA_MAGIC || payload.is_empty() || payload.len() > MAX_PAYLOAD {
        return Err(Win32Error::InvalidArgument("invalid WM_COPYDATA".into()));
    }
    let text = std::str::from_utf8(payload)
        .map_err(|e| Win32Error::InvalidArgument(format!("utf8: {e}")))?;
    serde_json::from_str(text).map_err(|e| Win32Error::InvalidArgument(format!("json: {e}")))
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardResult {
    ForwardedCopyData,
    SignaledFallbackEvent,
    NotDelivered,
}
impl ForwardedLaunch {
    pub fn parse_request(&self) -> LaunchRequest {
        parse_cli_args(&self.args)
    }
}
unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some((tid, hwnd, join)) = self.ipc.take() {
            HiddenWindow::stop_thread(tid, hwnd.as_hwnd(), WM_APP_SHUTDOWN, Some(join));
        }
    }
}
impl SingleInstanceGuard {
    pub fn acquire_from_env() -> Result<Self> {
        Self::acquire(SingleInstanceNames::from_env())
    }
    pub fn acquire_for_test_root(r: Option<&Path>) -> Result<Self> {
        Self::acquire(SingleInstanceNames::for_test_root(r))
    }
    pub fn acquire(names: SingleInstanceNames) -> Result<Self> {
        let (activate, ack) = (
            named_event(&names.activate_event)?,
            named_event(&names.activate_ack_event)?,
        );
        let ((tx, rx), (itx, irx)) = (
            async_channel::bounded(32),
            mpsc::sync_channel::<Result<Option<(u32, RawHwnd, bool)>>>(1),
        );
        let tn = names.clone();
        let join = thread::Builder::new()
            .name("tuckpane-single-instance-ipc".into())
            .spawn(move || run_ipc_thread(tn, tx, itx))
            .map_err(Win32Error::Io)?;
        match irx.recv() {
            Ok(Ok(Some((tid, hwnd, recovered)))) => Ok(Self {
                ipc: Some((tid, hwnd, join)),
                names,
                activate,
                ack,
                is_primary: true,
                recovered,
                rx,
            }),
            Ok(Ok(None)) => {
                let _ = join.join();
                Ok(Self {
                    ipc: None,
                    names,
                    activate,
                    ack,
                    is_primary: false,
                    recovered: false,
                    rx,
                })
            }
            res => {
                let _ = join.join();
                Err(res
                    .ok()
                    .and_then(Result::err)
                    .unwrap_or_else(|| Win32Error::InvalidArgument("IPC thread ended".into())))
            }
        }
    }
    getters! {
        pub fn is_primary(&self) -> bool = self.is_primary;
        pub fn recovered_abandoned(&self) -> bool = self.recovered;
        pub fn names(&self) -> &SingleInstanceNames = &self.names;
        pub fn forwarded_launches(&self) -> async_channel::Receiver<ForwardedLaunch> = self.rx.clone();
    }
    pub fn forward_cli_args<I, S>(&self, args: I, timeout: Duration) -> Result<ForwardResult>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let raw: Vec<String> = args
            .into_iter()
            .map(|s| s.into().to_string_lossy().into_owned())
            .collect();
        let payload = encode_copydata_payload(&raw)?;
        let dl = Instant::now() + timeout.min(Duration::from_millis(200));
        let target = loop {
            if let Some(h) = find_ipc_window(&self.names) {
                break Some(h);
            }
            if Instant::now() >= dl {
                break None;
            }
            thread::sleep(Duration::from_millis(20));
        };
        if let Some(hwnd) = target {
            let mut pid = 0u32;
            let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != 0
                && let Err(e) = unsafe { AllowSetForegroundWindow(pid) }
            {
                debug!(pid, error = %e, "AllowSetForegroundWindow declined");
            }
            let cds = COPYDATASTRUCT {
                dwData: COPYDATA_MAGIC,
                cbData: payload.len() as u32,
                lpData: payload.as_ptr() as *mut c_void,
            };
            let ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
            let mut res = 0usize;
            let sent = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_COPYDATA,
                    WPARAM(0),
                    LPARAM(&cds as *const _ as isize),
                    SMTO_ABORTIFHUNG,
                    ms,
                    Some(&mut res),
                )
            };
            if sent.0 != 0 && res != 0 {
                return Ok(ForwardResult::ForwardedCopyData);
            }
            warn!(
                sent = sent.0,
                res, "WM_COPYDATA rejected; falling back to event"
            );
        }
        Ok(if self.signal_existing(timeout)? {
            ForwardResult::SignaledFallbackEvent
        } else {
            ForwardResult::NotDelivered
        })
    }
    pub fn forward_env_args(&self) -> Result<ForwardResult> {
        self.forward_cli_args(
            std::env::args_os().skip(1),
            Duration::from_millis(u64::from(COPYDATA_TIMEOUT_MS)),
        )
    }
    fn signal_existing(&self, timeout: Duration) -> Result<bool> {
        let w = to_wide_null(&self.names.activate_event);
        let acc = SYNCHRONIZATION_ACCESS_RIGHTS(EVENT_MODIFY_STATE.0 | 0x0010_0000);
        let Ok(h) = (unsafe { OpenEventW(acc, false, pcw(&w)) }) else {
            return Ok(false);
        };
        let g = OwnedHandle(h);
        let _ = unsafe { ResetEvent(self.ack.0) };
        win_ok("SetEvent", unsafe { SetEvent(g.0) })?;
        Ok(unsafe {
            WaitForSingleObject(self.ack.0, timeout.as_millis().min(u32::MAX as u128) as u32)
        } == WAIT_OBJECT_0)
    }
    pub fn wait_for_activation(&self, timeout: Duration) -> Result<bool> {
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        if unsafe { WaitForSingleObject(self.activate.0, ms) } == WAIT_OBJECT_0 {
            let _ = unsafe { ResetEvent(self.activate.0) };
            let _ = unsafe { SetEvent(self.ack.0) };
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
struct HeldMutex(OwnedHandle);
impl Drop for HeldMutex {
    fn drop(&mut self) {
        if !self.0.0.is_invalid() {
            let _ = unsafe { ReleaseMutex(self.0.0) };
        }
    }
}
fn try_mutex(name: &str) -> Result<Option<(HeldMutex, bool)>> {
    let w = to_wide_null(name);
    let h = OwnedHandle(win_ok("CreateMutexW", unsafe {
        CreateMutexW(None, false, pcw(&w))
    })?);
    match unsafe { WaitForSingleObject(h.0, 0) } {
        WAIT_OBJECT_0 => Ok(Some((HeldMutex(h), false))),
        WAIT_ABANDONED => {
            warn!(mutex = %name, "recovered abandoned mutex");
            Ok(Some((HeldMutex(h), true)))
        }
        WAIT_TIMEOUT => Ok(None),
        _ => Err(Win32Error::last_os_error("WaitForSingleObject")),
    }
}
fn run_ipc_thread(
    names: SingleInstanceNames,
    tx: async_channel::Sender<ForwardedLaunch>,
    itx: mpsc::SyncSender<Result<Option<(u32, RawHwnd, bool)>>>,
) {
    type IpcInit = (HeldMutex, Option<HeldMutex>, HiddenWindow, u32, bool);
    let init = (|| -> Result<Option<IpcInit>> {
        let Some((p, pa)) = try_mutex(&names.primary_mutex)? else {
            return Ok(None);
        };
        let (l, la) = match try_mutex(&names.legacy_mutex) {
            Ok(Some((h, a))) => (Some(h), a),
            Ok(None) => return Ok(None),
            Err(_) => (None, false),
        };
        let mut msg = MSG::default();
        let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
        let tid = unsafe { GetCurrentThreadId() };
        let win = HiddenWindow::create(
            &names.ipc_window_class,
            &names.ipc_window_title,
            WINDOW_EX_STYLE(0),
            WINDOW_STYLE(0),
            Some(HWND_MESSAGE),
            Some(ipc_wnd_proc),
        )?;
        Ok(Some((p, l, win, tid, pa || la)))
    })();
    let (_p, _l, win, tid, rec) = match init {
        Ok(Some(v)) => v,
        Ok(None) => {
            let _ = itx.send(Ok(None));
            return;
        }
        Err(e) => {
            let _ = itx.send(Err(e));
            return;
        }
    };
    let state = Box::new(tx);
    unsafe {
        SetWindowLongPtrW(
            win.hwnd,
            GWLP_USERDATA,
            (&*state as *const async_channel::Sender<ForwardedLaunch>) as isize,
        )
    };
    let _ = itx.send(Ok(Some((tid, RawHwnd(win.hwnd.0 as isize), rec))));
    HiddenWindow::pump_messages(None);
}
unsafe extern "system" fn ipc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_APP_SHUTDOWN => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_COPYDATA => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }
                as *const async_channel::Sender<ForwardedLaunch>;
            if ptr.is_null() || lparam.0 == 0 {
                return LRESULT(0);
            }
            let cds = unsafe { std::ptr::read_unaligned(lparam.0 as *const COPYDATASTRUCT) };
            let Ok(args) = (unsafe { decode_copydata_struct(cds) }) else {
                return LRESULT(0);
            };
            let launch_action = parse_cli_args(&args).primary_action();
            LRESULT(isize::from(
                unsafe { &*ptr }
                    .try_send(ForwardedLaunch {
                        args,
                        launch_action,
                    })
                    .is_ok(),
            ))
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }))
    .unwrap_or(LRESULT(0))
}
fn find_ipc_window(n: &SingleInstanceNames) -> Option<HWND> {
    let (cw, tw) = (
        to_wide_null(&n.ipc_window_class),
        to_wide_null(&n.ipc_window_title),
    );
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, pcw(&cw), pcw(&tw)) }
        .ok()
        .filter(|h| !h.is_invalid())
}
fn named_event(name: &str) -> Result<OwnedHandle> {
    let w = to_wide_null(name);
    win_ok("CreateEventW", unsafe {
        CreateEventW(None, true, false, pcw(&w))
    })
    .map(OwnedHandle)
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrimaryLaunchAction {
    SmokeCheck,
    CreateOrganizerIn(PathBuf),
    CreateNoteIn(PathBuf),
    CreateTodoIn(PathBuf),
    Collect(Vec<PathBuf>),
    OpenNoteFiles(Vec<PathBuf>),
    CreateOrganizer,
    CreateNote,
    CreateTodo,
    OrganizeDesktop,
    Search,
    Peek,
    StartupSilent,
    OpenConsole,
}
pub_structs! {
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct LaunchRequest {
        pub is_startup: bool, pub smoke_check: bool, pub create_organizer: bool,
        pub create_organizer_in: Option<PathBuf>, pub create_note_in: Option<PathBuf>,
        pub create_todo_in: Option<PathBuf>, pub create_note: bool, pub create_todo: bool,
        pub organize_desktop: bool, pub collect_files: Vec<PathBuf>,
        pub search: bool, pub peek: bool, pub note_files: Vec<PathBuf>,
    }
}
impl LaunchRequest {
    pub fn primary_action(&self) -> PrimaryLaunchAction {
        use PrimaryLaunchAction as A;
        if self.smoke_check {
            A::SmokeCheck
        } else if let Some(d) = &self.create_organizer_in {
            A::CreateOrganizerIn(d.clone())
        } else if let Some(d) = &self.create_note_in {
            A::CreateNoteIn(d.clone())
        } else if let Some(d) = &self.create_todo_in {
            A::CreateTodoIn(d.clone())
        } else if !self.collect_files.is_empty() {
            A::Collect(self.collect_files.clone())
        } else if !self.note_files.is_empty() {
            A::OpenNoteFiles(self.note_files.clone())
        } else if self.create_organizer {
            A::CreateOrganizer
        } else if self.create_note {
            A::CreateNote
        } else if self.create_todo {
            A::CreateTodo
        } else if self.organize_desktop {
            A::OrganizeDesktop
        } else if self.search {
            A::Search
        } else if self.peek {
            A::Peek
        } else if self.is_startup {
            A::StartupSilent
        } else {
            A::OpenConsole
        }
    }
}
pub fn parse_cli_args<I, S>(args: I) -> LaunchRequest
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let raw: Vec<String> = args
        .into_iter()
        .map(|s| s.into().to_string_lossy().into_owned())
        .collect();
    let (mut req, mut seen, mut i) = (LaunchRequest::default(), HashSet::new(), 0);
    let mut collected = HashSet::new();
    while i < raw.len() {
        let arg = raw[i].trim();
        let low = arg.to_ascii_lowercase();
        let take_path = |slot: &mut Option<PathBuf>, val: Option<&str>| {
            if let Some(v) = val {
                *slot = clean_shell_path_arg(v).or_else(|| slot.take());
            }
        };
        match low.as_str() {
            "--startup" => req.is_startup = true,
            "--smoke-check" => req.smoke_check = true,
            "--create-organizer" => req.create_organizer = true,
            "--create-note" => req.create_note = true,
            "--create-todo" => req.create_todo = true,
            "--organize-desktop" => req.organize_desktop = true,
            "--collect" => {
                while let Some(value) = raw.get(i + 1).filter(|v| !v.starts_with("--")) {
                    i += 1;
                    if let Some(path) = clean_shell_path_arg(value)
                        && path.is_absolute()
                        && collected.insert(path.to_string_lossy().to_lowercase())
                    {
                        req.collect_files.push(path);
                    }
                }
            }
            "--search" => req.search = true,
            "--peek" => req.peek = true,
            _ if matches!(
                low.split('=').next(),
                Some("--create-organizer-in" | "--create-note-in" | "--create-todo-in")
            ) =>
            {
                let (flag, value) = match arg.split_once('=') {
                    Some((flag, value)) => (flag, Some(value)),
                    None => {
                        let value = raw
                            .get(i + 1)
                            .filter(|s| !s.starts_with("--"))
                            .map(String::as_str);
                        i += usize::from(value.is_some());
                        (arg, value)
                    }
                };
                let slot = if flag.eq_ignore_ascii_case("--create-note-in") {
                    &mut req.create_note_in
                } else if flag.eq_ignore_ascii_case("--create-todo-in") {
                    &mut req.create_todo_in
                } else {
                    &mut req.create_organizer_in
                };
                take_path(slot, value);
            }
            _ if !arg.starts_with('-')
                && (low.trim_matches('"').ends_with(".tucknote")
                    || low.trim_matches('"').ends_with(".tucktodo")) =>
            {
                if let Some(c) = clean_shell_path_arg(arg)
                    && seen.insert(c.to_string_lossy().to_lowercase())
                {
                    req.note_files.push(c);
                }
            }
            _ => {}
        }
        i += 1;
    }
    req
}
pub fn clean_shell_path_arg(raw: &str) -> Option<PathBuf> {
    let mut s = raw.trim().to_string();
    if s.is_empty() || s == "\"" {
        return None;
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        s = inner.to_string();
    } else if s.ends_with('"') && !s.starts_with('"') {
        s.pop();
        s.push('\\');
    }
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn live_ipc_fallback_and_abandoned_mutex() {
        let (r1, r2, r3) = (
            test_temp_dir("si1"),
            test_temp_dir("si2"),
            test_temp_dir("si3"),
        );
        let p = SingleInstanceGuard::acquire_for_test_root(Some(&r1)).unwrap();
        let s = SingleInstanceGuard::acquire_for_test_root(Some(&r1)).unwrap();
        assert!(p.is_primary() && !s.is_primary());
        let fwd = s
            .forward_cli_args(
                ["--create-organizer-in", r"C:\目录"],
                Duration::from_secs(2),
            )
            .unwrap();
        let got = p
            .forwarded_launches()
            .recv_blocking()
            .unwrap()
            .parse_request()
            .create_organizer_in;
        assert!(fwd == ForwardResult::ForwardedCopyData && got == Some(PathBuf::from(r"C:\目录")));
        drop((s, p));
        let fb = SingleInstanceGuard::acquire_for_test_root(Some(&r2)).unwrap();
        let ev = fb.names().activate_event.clone();
        let w = thread::spawn(move || (fb.wait_for_activation(Duration::from_secs(2)), fb));
        thread::sleep(Duration::from_millis(30));
        let ew = to_wide_null(&ev);
        let h = OwnedHandle(
            unsafe {
                OpenEventW(
                    SYNCHRONIZATION_ACCESS_RIGHTS(EVENT_MODIFY_STATE.0 | 0x0010_0000),
                    false,
                    pcw(&ew),
                )
            }
            .unwrap(),
        );
        unsafe { SetEvent(h.0) }.unwrap();
        assert!(w.join().unwrap().0.unwrap());
        let mn = SingleInstanceNames::for_test_root(Some(&r3)).primary_mutex;
        thread::spawn(move || {
            let mw = to_wide_null(&mn);
            let m = unsafe { CreateMutexW(None, true, pcw(&mw)) }.unwrap();
            let _ = unsafe { WaitForSingleObject(m, 0) };
            let _ = m;
        })
        .join()
        .unwrap();
        let rec = SingleInstanceGuard::acquire_for_test_root(Some(&r3)).unwrap();
        assert!(rec.is_primary() && rec.recovered_abandoned());
        for d in [r1, r2, r3] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
