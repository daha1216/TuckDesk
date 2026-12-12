//! Debounced Windows overlapped `ReadDirectoryChangesW` watcher for organizers & Desktop reconciliation.

use crate::error::{OwnedHandle, Result, Win32Error, pcw, to_wide_null, win_ok};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows::core::PCWSTR;
pub const DEFAULT_DESKTOP_RECONCILER_DEBOUNCE: Duration = Duration::from_millis(1800);
const READ_BUFFER_BYTES: usize = 64 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChangeKind {
    Added,
    Removed,
    Modified,
    RenamedOld,
    RenamedNew,
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct WatchChangeEvent { pub path: PathBuf, pub kind: FileChangeKind }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DebouncedWatchBatch { pub scope_id: String, pub root: PathBuf, pub changes: Vec<WatchChangeEvent>, pub overflowed: bool }
    #[derive(Debug, Clone)]
    pub struct DirectoryWatcherConfig { pub scope_id: String, pub root: PathBuf, pub recursive: bool, pub debounce: Duration, pub channel_capacity: usize }
    pub struct DirectoryWatcher { stop_ev: Arc<SendHandle>, running: Arc<AtomicBool>, thread: Option<JoinHandle<()>>, rx: async_channel::Receiver<DebouncedWatchBatch> }
}
impl DirectoryWatcherConfig {
    pub fn for_organizer(scope_id: impl Into<String>, root: PathBuf) -> Self {
        Self {
            scope_id: scope_id.into(),
            root,
            recursive: false,
            debounce: Duration::from_millis(200),
            channel_capacity: 64,
        }
    }
}
struct SendHandle(OwnedHandle);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}
impl DirectoryWatcher {
    pub fn start(cfg: DirectoryWatcherConfig) -> Result<Self> {
        let (tx, rx) = async_channel::bounded(cfg.channel_capacity.max(16));
        Self::start_with(cfg, tx, rx)
    }
    fn start_with(
        cfg: DirectoryWatcherConfig,
        tx: async_channel::Sender<DebouncedWatchBatch>,
        rx: async_channel::Receiver<DebouncedWatchBatch>,
    ) -> Result<Self> {
        if !cfg.root.is_dir() {
            return Err(Win32Error::msg(
                "watcher",
                format!("missing dir: {}", cfg.root.display()),
            ));
        }
        let w = to_wide_null(&cfg.root);
        let dir = SendHandle(OwnedHandle(win_ok("CreateFileW", unsafe {
            CreateFileW(
                pcw(&w),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        })?));
        let mk_ev = || {
            win_ok("CreateEventW", unsafe {
                CreateEventW(None, true, false, PCWSTR::null())
            })
            .map(|h| SendHandle(OwnedHandle(h)))
        };
        let (io_ev, stop_ev, running) = (
            mk_ev()?,
            Arc::new(mk_ev()?),
            Arc::new(AtomicBool::new(true)),
        );
        let (st, rt, (rtx, rrx)) = (
            Arc::clone(&stop_ev),
            Arc::clone(&running),
            std::sync::mpsc::sync_channel::<bool>(1),
        );
        let h = thread::Builder::new()
            .name(format!("tuckpane-watch-{}", cfg.scope_id))
            .spawn(move || watcher_loop(cfg, dir, io_ev, st, rt, tx, rtx))
            .map_err(Win32Error::Io)?;
        if matches!(rrx.recv(), Ok(true)) {
            Ok(Self {
                stop_ev,
                running,
                thread: Some(h),
                rx,
            })
        } else {
            let _ = unsafe { SetEvent(stop_ev.0.0) };
            let _ = h.join();
            Err(Win32Error::msg(
                "watcher",
                "initial ReadDirectoryChangesW failed",
            ))
        }
    }
    getters! {
        pub fn events(&self) -> async_channel::Receiver<DebouncedWatchBatch> = self.rx.clone();
        pub fn is_running(&self) -> bool = self.running.load(Ordering::Acquire);
    }
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = unsafe { SetEvent(self.stop_ev.0.0) };
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}
impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}
pub struct DesktopReconcilerWatcher {
    watchers: Vec<DirectoryWatcher>,
    rx: async_channel::Receiver<DebouncedWatchBatch>,
}
impl DesktopReconcilerWatcher {
    pub fn for_roots(
        roots: Vec<(String, PathBuf)>,
        debounce: Duration,
        cap: usize,
    ) -> Result<Self> {
        let (tx, rx) = async_channel::bounded(cap.max(16));
        let mut watchers = Vec::with_capacity(roots.len());
        for (scope_id, root) in roots {
            let cfg = DirectoryWatcherConfig {
                scope_id,
                root,
                recursive: false,
                debounce,
                channel_capacity: cap,
            };
            watchers.push(DirectoryWatcher::start_with(cfg, tx.clone(), rx.clone())?);
        }
        Ok(Self { watchers, rx })
    }
    pub fn events(&self) -> async_channel::Receiver<DebouncedWatchBatch> {
        self.rx.clone()
    }
    pub fn stop(&mut self) {
        for w in &mut self.watchers {
            w.stop();
        }
    }
}
fn watcher_loop(
    cfg: DirectoryWatcherConfig,
    dir: SendHandle,
    io_ev: SendHandle,
    stop_ev: Arc<SendHandle>,
    running: Arc<AtomicBool>,
    tx: async_channel::Sender<DebouncedWatchBatch>,
    ready_tx: std::sync::mpsc::SyncSender<bool>,
) {
    let mut buf = vec![0u32; READ_BUFFER_BYTES / 4];
    let flt = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_SIZE;
    let (mut pend, mut ovf, mut dl) = (
        HashMap::<String, WatchChangeEvent>::new(),
        false,
        None::<Instant>,
    );
    let mut ov = OVERLAPPED {
        hEvent: io_ev.0.0,
        ..Default::default()
    };
    let mut armed = issue_read(dir.0.0, &mut buf, cfg.recursive, flt, &mut ov);
    let _ = ready_tx.send(armed);
    let hs = [io_ev.0.0, stop_ev.0.0];
    let flush = |p: &mut HashMap<String, WatchChangeEvent>, o: &mut bool| {
        if p.is_empty() && !*o {
            return;
        }
        let mut changes: Vec<_> = p.drain().map(|(_, v)| v).collect();
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        let _ = tx.try_send(DebouncedWatchBatch {
            scope_id: cfg.scope_id.clone(),
            root: cfg.root.clone(),
            changes,
            overflowed: std::mem::take(o),
        });
    };
    while running.load(Ordering::Acquire) && armed {
        let wait_ms = match dl {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    flush(&mut pend, &mut ovf);
                    dl = None;
                    continue;
                }
                d.saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, u32::MAX as u128) as u32
            }
            None => u32::MAX,
        };
        match unsafe { WaitForMultipleObjects(&hs, false, wait_ms) } {
            WAIT_OBJECT_0 => {
                let mut n = 0u32;
                let got = unsafe { GetOverlappedResult(dir.0.0, &ov, &mut n, false) };
                let _ = unsafe { ResetEvent(io_ev.0.0) };
                match got {
                    Ok(()) => {
                        if n == 0 {
                            ovf = true;
                        } else {
                            let bs = unsafe {
                                std::slice::from_raw_parts(
                                    buf.as_ptr() as *const u8,
                                    (n as usize).min(buf.len() * 4),
                                )
                            };
                            for ev in parse_notify_buffer(&cfg.root, bs) {
                                pend.insert(ev.path.to_string_lossy().to_ascii_lowercase(), ev);
                            }
                        }
                        dl = Some(Instant::now() + cfg.debounce);
                    }
                    Err(_) if unsafe { GetLastError() } == ERROR_NOTIFY_ENUM_DIR => {
                        ovf = true;
                        dl = Some(Instant::now() + cfg.debounce);
                    }
                    Err(_) => break,
                }
                ov = OVERLAPPED {
                    hEvent: io_ev.0.0,
                    ..Default::default()
                };
                armed = issue_read(dir.0.0, &mut buf, cfg.recursive, flt, &mut ov);
            }
            WAIT_TIMEOUT => {
                flush(&mut pend, &mut ovf);
                dl = None;
            }
            _ => break,
        }
    }
    if armed {
        let _ = unsafe { CancelIoEx(dir.0.0, Some(&ov)) };
        let mut d = 0u32;
        let _ = unsafe { GetOverlappedResult(dir.0.0, &ov, &mut d, true) };
    }
    running.store(false, Ordering::Release);
}
fn issue_read(
    dir: HANDLE,
    buf: &mut [u32],
    rec: bool,
    flt: FILE_NOTIFY_CHANGE,
    ov: &mut OVERLAPPED,
) -> bool {
    unsafe {
        ReadDirectoryChangesW(
            dir,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 4) as u32,
            rec,
            flt,
            None,
            Some(ov),
            None,
        )
    }
    .is_ok()
        || unsafe { GetLastError() } == ERROR_IO_PENDING
}
pub(crate) fn parse_notify_buffer(root: &Path, bytes: &[u8]) -> Vec<WatchChangeEvent> {
    let (mut evs, mut off) = (Vec::new(), 0usize);
    while let Some(h) = bytes.get(off..off + 12) {
        let next = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let act = FILE_ACTION(u32::from_le_bytes([h[4], h[5], h[6], h[7]]));
        let nlen = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;
        let Some(ns) = (off + 12)
            .checked_add(nlen)
            .and_then(|e| bytes.get(off + 12..e))
        else {
            break;
        };
        let rel = String::from_utf16_lossy(
            &ns.as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect::<Vec<_>>(),
        );
        let kind = match act {
            FILE_ACTION_ADDED => Some(FileChangeKind::Added),
            FILE_ACTION_REMOVED => Some(FileChangeKind::Removed),
            FILE_ACTION_MODIFIED => Some(FileChangeKind::Modified),
            FILE_ACTION_RENAMED_OLD_NAME => Some(FileChangeKind::RenamedOld),
            FILE_ACTION_RENAMED_NEW_NAME => Some(FileChangeKind::RenamedNew),
            _ => None,
        };
        if let Some(kind) = kind
            && !rel.is_empty()
        {
            evs.push(WatchChangeEvent {
                path: root.join(rel),
                kind,
            });
        }
        let Some(no) = (next != 0)
            .then(|| off.checked_add(next as usize))
            .flatten()
        else {
            break;
        };
        off = no;
    }
    evs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn notify_parser_and_desktop_reconciler() {
        let u16b: Vec<u8> = "新建.txt"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut raw = vec![0xAA];
        for v in [0u32, FILE_ACTION_ADDED.0, u16b.len() as u32] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&u16b);
        let root = Path::new(r"C:\Org");
        assert_eq!(parse_notify_buffer(root, &raw[1..]).len(), 1);
        assert!(parse_notify_buffer(root, &raw[1..13]).is_empty());
        let (u, p) = (test_temp_dir("wu"), test_temp_dir("wp"));
        let mut rec = DesktopReconcilerWatcher::for_roots(
            vec![("u".into(), u.clone()), ("p".into(), p.clone())],
            Duration::from_millis(80),
            32,
        )
        .unwrap();
        let _ = (
            std::fs::write(u.join("u.lnk"), b"u"),
            std::fs::write(p.join("p.lnk"), b"p"),
        );
        let (rx, dl, mut su, mut sp) = (
            rec.events(),
            Instant::now() + Duration::from_secs(3),
            false,
            false,
        );
        while Instant::now() < dl && !(su && sp) {
            if let Ok(b) = rx.try_recv() {
                su |= b.scope_id == "u";
                sp |= b.scope_id == "p";
            } else {
                thread::sleep(Duration::from_millis(20));
            }
        }
        assert!(su && sp);
        rec.stop();
        let _ = (std::fs::remove_dir_all(&u), std::fs::remove_dir_all(&p));
    }
}
