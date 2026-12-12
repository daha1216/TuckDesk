//! Background running-app & open-Explorer-folder discovery (`DockRunningService`)
//! with `(HWND, PID)` FNV-1a fast-hash short-circuiting to skip redundant `QueryFullProcessImageNameW` syscalls.

use crate::error::{ComStaGuard, OwnedHandle, Result, Win32Error, wide_slice_to_string};
use crate::shortcut::{expand_environment_strings, inspect_link};
use crate::window::RawHwnd;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::UNIX_EPOCH;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HWND, LPARAM, WIN32_ERROR, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{IShellWindows, IWebBrowser2, ShellWindows};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PWSTR};
#[derive(Clone, PartialEq, Eq)]
enum ItemId {
    Exe(String),
    Folder(String),
    Aumid(String),
    Unknown,
}
/// Fast 64-bit FNV-1a fingerprint over `(HWND, PID)` pairs to short-circuit unchanged window sets.
pub fn hash_window_pid_pairs(pairs: &[(isize, u32)]) -> u64 {
    pairs.iter().fold(
        0xcbf2_9ce4_8422_2325_u64 ^ (pairs.len() as u64),
        |mut h, &(hwnd, pid)| {
            h = (h ^ hwnd as u64).wrapping_mul(0x0100_0000_01b3);
            (h ^ u64::from(pid)).wrapping_mul(0x0100_0000_01b3)
        },
    )
}
fn enum_hwnd_pids(parent: Option<HWND>) -> Vec<(RawHwnd, u32)> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let (top, out) = unsafe { &mut *(lp.0 as *mut (bool, Vec<(RawHwnd, u32)>)) };
        if !*top || is_app_window(hwnd) {
            let mut pid = 0u32;
            let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != 0
                && let Some(raw) = RawHwnd::from_hwnd(hwnd)
            {
                out.push((raw, pid));
            }
        }
        BOOL(1)
    }
    let mut state = (parent.is_none(), Vec::with_capacity(64));
    let lp = LPARAM(&mut state as *mut _ as isize);
    if let Some(p) = parent {
        let _ = unsafe { EnumChildWindows(Some(p), Some(cb), lp) };
    } else {
        let _ = unsafe { EnumWindows(Some(cb), lp) };
    }
    state.1
}
pub_structs! {
    #[derive(Default)]
    struct WindowSampleCache { last_sig: u64, last_has_host: bool, exes: HashSet<String>, aumids: HashSet<String>, pid_cache: HashMap<u32, (Option<String>, Option<String>)> }
    pub struct DockRunningService { req_tx: Option<crossbeam_channel::Sender<SampleReq>>, epoch: Arc<AtomicU64>, running: Arc<AtomicBool>, worker: Option<JoinHandle<()>> }
}
impl WindowSampleCache {
    fn refresh(&mut self) {
        let pairs = enum_hwnd_pids(None);
        let raw: Vec<(isize, u32)> = pairs.iter().map(|&(h, p)| (h.0, p)).collect();
        let sig = hash_window_pid_pairs(&raw);
        if sig == self.last_sig
            && !self.last_has_host
            && (!self.exes.is_empty() || !self.aumids.is_empty())
        {
            return;
        }
        self.exes.clear();
        self.aumids.clear();
        let (mut active, mut has_host) = (HashSet::with_capacity(pairs.len()), false);
        let mut resolve = |pid: u32| {
            active.insert(pid);
            self.pid_cache
                .entry(pid)
                .or_insert_with(|| query_proc_id(pid))
                .clone()
        };
        for (hwnd, pid) in pairs {
            let (exe, aumid) = resolve(pid);
            let is_host = exe
                .as_deref()
                .is_some_and(|e| e.ends_with("\\applicationframehost.exe"));
            if let Some(e) = exe {
                self.exes.insert(e);
            }
            if let Some(a) = aumid {
                self.aumids.insert(a);
            }
            if is_host {
                has_host = true;
                for (_, cpid) in enum_hwnd_pids(Some(hwnd.as_hwnd())) {
                    if let (_, Some(ca)) = resolve(cpid) {
                        self.aumids.insert(ca);
                    }
                }
            }
        }
        self.pid_cache.retain(|pid, _| active.contains(pid));
        (self.last_sig, self.last_has_host) = (sig, has_host);
    }
}
fn capture_explorer_folders() -> HashSet<String> {
    let mut folders = HashSet::new();
    let Ok(sw) = (unsafe {
        CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_INPROC_SERVER)
    }) else {
        return folders;
    };
    for i in 0..unsafe { sw.Count() }.unwrap_or(0) {
        if let Ok(b) = unsafe { sw.Item(&VARIANT::from(i)) }.and_then(|d| d.cast::<IWebBrowser2>())
            && let Ok(sh) = unsafe { b.HWND() }
            && is_app_window(HWND(sh.0 as *mut c_void))
            && let Ok(url) = unsafe { b.LocationURL() }
            && let Some(p) = parse_file_url(&url.to_string())
        {
            folders.insert(norm_key(&p));
        }
    }
    folders
}
fn parse_file_url(url: &str) -> Option<PathBuf> {
    let t = url.trim();
    let rest = t
        .get(..7)?
        .eq_ignore_ascii_case("file://")
        .then(|| t.get(7..))??;
    if rest.is_empty() {
        return None;
    }
    let decode = |s: &str| {
        let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && let (Some(h), Some(l)) = (
                    (b[i + 1] as char).to_digit(16),
                    (b[i + 2] as char).to_digit(16),
                )
            {
                out.push(((h << 4) | l) as u8);
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).replace('/', "\\")
    };
    let raw = rest
        .strip_prefix('/')
        .map_or_else(|| format!("\\\\{}", decode(rest)), decode);
    (!raw.is_empty()).then(|| PathBuf::from(raw))
}
fn resolve_item(path: &Path, seen: &mut HashSet<String>) -> ItemId {
    if seen.len() >= 8 || !seen.insert(norm_key(path)) {
        return ItemId::Unknown;
    }
    if path.is_dir() {
        return ItemId::Folder(norm_key(path));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if ext.eq_ignore_ascii_case("exe") {
        return ItemId::Exe(norm_key(path));
    }
    if !ext.eq_ignore_ascii_case("lnk") {
        return ItemId::Unknown;
    }
    let Ok(info) = inspect_link(path) else {
        return ItemId::Unknown;
    };
    if !info.expanded_target_path.is_empty() {
        let p = PathBuf::from(expand_environment_strings(
            info.expanded_target_path.trim().trim_matches('"'),
        ));
        let tgt = if p.is_absolute() {
            p
        } else {
            path.parent().map_or(p.clone(), |d| d.join(&p))
        };
        let is_apps = tgt
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"))
            && info.app_user_model_id.as_deref().is_some_and(|id| {
                info.arguments
                    .trim()
                    .trim_matches('"')
                    .eq_ignore_ascii_case(&format!(r"shell:AppsFolder\{id}"))
            });
        if is_apps && let Some(id) = info.app_user_model_id {
            return ItemId::Aumid(id.to_ascii_lowercase());
        }
        let low = info.arguments.trim().to_ascii_lowercase();
        if !low.contains("--app=") && !low.contains("--app-id=") {
            let r = resolve_item(&tgt, seen);
            if r != ItemId::Unknown {
                return r;
            }
        }
    }
    info.app_user_model_id
        .map_or(ItemId::Unknown, |id| ItemId::Aumid(id.to_ascii_lowercase()))
}
fn is_app_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid()
        || !unsafe { IsWindowVisible(hwnd) }.as_bool()
        || (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & (WS_EX_TOOLWINDOW.0 as isize)) != 0
    {
        return false;
    }
    let mut cloaked = 0i32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut c_void,
            size_of::<i32>() as u32,
        )
    }
    .is_err()
        || cloaked == 0
}
fn query_proc_id(pid: u32) -> (Option<String>, Option<String>) {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return (None, None);
    };
    let g = OwnedHandle(h);
    let (mut buf, mut len) = (vec![0u16; 1024], 1024u32);
    let exe = (unsafe {
        QueryFullProcessImageNameW(
            g.0,
            PROCESS_NAME_FORMAT(0),
            PWSTR::from_raw(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok()
        && len > 0)
        .then(|| norm_key(Path::new(&wide_slice_to_string(&buf[..len as usize]))));
    let mut alen = 0u32;
    let aumid = if unsafe { GetApplicationUserModelId(g.0, &mut alen, None) }
        == ERROR_INSUFFICIENT_BUFFER
        && (2..32768).contains(&alen)
    {
        let mut abuf = vec![0u16; alen as usize];
        (unsafe {
            GetApplicationUserModelId(g.0, &mut alen, Some(PWSTR::from_raw(abuf.as_mut_ptr())))
        } == WIN32_ERROR(0))
        .then(|| wide_slice_to_string(&abuf).to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    } else {
        None
    };
    (exe, aumid)
}
fn norm_key(p: &Path) -> String {
    std::path::absolute(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}
fn is_safe_close_dir(norm_dir: &str) -> bool {
    if norm_dir.len() <= 3 || norm_dir.ends_with(':') {
        return false;
    }
    let sys_root = std::env::var("SystemRoot")
        .map(|s| norm_key(Path::new(&s)))
        .unwrap_or_else(|_| r"c:\windows".into());
    norm_dir != sys_root && !norm_dir.starts_with(&format!("{sys_root}\\"))
}
/// Gracefully sends `WM_CLOSE` to non-self top-level windows of processes whose executable
/// resides under `dir`, waiting briefly for each process to exit (never force-kills).
pub fn close_processes_in_dir(dir: &Path) -> usize {
    if dir.as_os_str().is_empty() {
        return 0;
    }
    let base = norm_key(dir);
    if !is_safe_close_dir(&base) {
        return 0;
    }
    let prefix = format!("{base}\\");
    let self_pid = std::process::id();
    unsafe extern "system" fn enum_all_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lp.0 as *mut Vec<(RawHwnd, u32)>) };
        let mut pid = 0u32;
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0
            && let Some(raw) = RawHwnd::from_hwnd(hwnd)
        {
            out.push((raw, pid));
        }
        BOOL(1)
    }
    let mut all_windows: Vec<(RawHwnd, u32)> = Vec::with_capacity(128);
    let _ = unsafe {
        EnumWindows(
            Some(enum_all_cb),
            LPARAM(&mut all_windows as *mut _ as isize),
        )
    };
    let mut by_pid: HashMap<u32, Vec<RawHwnd>> = HashMap::new();
    for (hwnd, pid) in all_windows {
        if pid != self_pid {
            by_pid.entry(pid).or_default().push(hwnd);
        }
    }
    let mut matched_pids = Vec::new();
    for (pid, hwnds) in by_pid {
        let (exe, _) = query_proc_id(pid);
        if exe.as_deref().is_some_and(|e| e.starts_with(&prefix)) {
            for h in hwnds {
                let _ = unsafe { PostMessageW(Some(h.as_hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            matched_pids.push(pid);
        }
    }
    for pid in &matched_pids {
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, *pid) } {
            let guard = OwnedHandle(handle);
            let _ = unsafe { WaitForSingleObject(guard.0, 500) };
        }
    }
    matched_pids.len()
}
type SampleReq = (Vec<PathBuf>, async_channel::Sender<HashMap<PathBuf, bool>>);
impl DockRunningService {
    pub fn start() -> Result<Self> {
        let (req_tx, req_rx) = crossbeam_channel::bounded::<(
            Vec<PathBuf>,
            async_channel::Sender<HashMap<PathBuf, bool>>,
        )>(8);
        let (epoch, running) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(true)));
        let (ec, rc) = (Arc::clone(&epoch), Arc::clone(&running));
        let worker = thread::Builder::new()
            .name("tuckpane-dock-running-sta".into())
            .spawn(move || {
                let _com = ComStaGuard::init();
                let (mut cur_ep, mut ids, mut wc) = (
                    0u64,
                    HashMap::<String, (u128, u64, ItemId)>::new(),
                    WindowSampleCache::default(),
                );
                while let Ok((paths, reply_tx)) = req_rx.recv() {
                    if !rc.load(Ordering::Acquire) {
                        let _ = reply_tx.try_send(HashMap::new());
                        continue;
                    }
                    let ep = ec.load(Ordering::Acquire);
                    if cur_ep != ep {
                        ids.clear();
                        wc = WindowSampleCache::default();
                        cur_ep = ep;
                    }
                    wc.refresh();
                    let folders = capture_explorer_folders();
                    let (mut res, mut live) = (
                        HashMap::with_capacity(paths.len()),
                        HashSet::with_capacity(paths.len()),
                    );
                    for path in paths {
                        let key = norm_key(&path);
                        live.insert(key.clone());
                        let id = if path.is_dir() {
                            ItemId::Folder(key)
                        } else if let Ok(m) = std::fs::metadata(&path) {
                            let mt = m
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map_or(0, |d| d.as_nanos());
                            let ln = m.len();
                            if let Some((om, ol, oi)) = ids.get(&key)
                                && *om == mt
                                && *ol == ln
                            {
                                oi.clone()
                            } else {
                                let i = resolve_item(&path, &mut HashSet::new());
                                if i != ItemId::Unknown {
                                    ids.insert(key, (mt, ln, i.clone()));
                                } else {
                                    ids.remove(&key);
                                }
                                i
                            }
                        } else {
                            ids.remove(&key);
                            ItemId::Unknown
                        };
                        let hit = match &id {
                            ItemId::Exe(e) => wc.exes.contains(e),
                            ItemId::Folder(f) => folders.contains(f),
                            ItemId::Aumid(a) => wc.aumids.contains(a),
                            ItemId::Unknown => false,
                        };
                        res.insert(path, hit);
                    }
                    ids.retain(|k, _| live.contains(k));
                    let _ = reply_tx.try_send(res);
                }
                rc.store(false, Ordering::Release);
            })
            .map_err(Win32Error::Io)?;
        Ok(Self {
            req_tx: Some(req_tx),
            epoch,
            running,
            worker: Some(worker),
        })
    }
    getters! {
        pub fn invalidate(&self) = { self.epoch.fetch_add(1, Ordering::AcqRel); };
        pub fn is_running(&self) -> bool = self.running.load(Ordering::Acquire);
    }
    pub fn sample_async(
        &self,
        paths: Vec<PathBuf>,
    ) -> async_channel::Receiver<HashMap<PathBuf, bool>> {
        let (tx, rx) = async_channel::bounded(1);
        if self
            .req_tx
            .as_ref()
            .is_none_or(|q| q.try_send((paths, tx.clone())).is_err())
        {
            let _ = tx.try_send(HashMap::new());
        }
        rx
    }
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        self.req_tx.take();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
impl Drop for DockRunningService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_hash_and_service_lifecycle() {
        assert_eq!(
            parse_file_url("file:///C:/My%20Docs/%E6%B5%8B%E8%AF%95"),
            Some(PathBuf::from(r"C:\My Docs\测试"))
        );
        assert_eq!(
            parse_file_url("file://srv/Dir"),
            Some(PathBuf::from(r"\\srv\Dir"))
        );
        assert!(
            parse_file_url("测试").is_none()
                && hash_window_pid_pairs(&[(1, 42)]) != hash_window_pid_pairs(&[(1, 43)])
        );
        let mut svc = DockRunningService::start().unwrap();
        let (cur, miss) = (
            std::env::current_exe().unwrap(),
            PathBuf::from(r"C:\__Missing__\ghost.exe"),
        );
        let map = svc
            .sample_async(vec![cur.clone(), miss.clone()])
            .recv_blocking()
            .unwrap();
        assert!(map.get(&miss) == Some(&false) && map.contains_key(&cur));
        svc.invalidate();
        svc.stop();
        assert!(!svc.is_running());
        assert_eq!(close_processes_in_dir(Path::new(r"C:\")), 0);
        assert_eq!(close_processes_in_dir(Path::new(r"C:\Windows")), 0);
        assert_eq!(
            close_processes_in_dir(Path::new(r"C:\__NonExistent_TuckPane_Dir__")),
            0
        );
    }
}
