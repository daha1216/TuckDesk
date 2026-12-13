//! Error types, RAII COM/OLE/GDI/HANDLE guards, UTF-16 helpers, and shared Win32 plumbing.

use std::ffi::{OsStr, OsString, c_void};
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use thiserror::Error;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR};
pub(crate) const HRESULT_ERROR_CANCELLED: i32 = 0x8007_04C7_u32 as i32;
pub(crate) const HRESULT_COPYENGINE_USER_CANCELLED: i32 = 0x8027_0000_u32 as i32;
#[derive(Debug, Error)]
pub enum Win32Error {
    #[error("Win32 `{api}` failed: {source}")]
    Windows {
        api: &'static str,
        #[source]
        source: windows::core::Error,
    },
    #[error("Win32 error {code} in `{api}`")]
    ErrorCode { api: &'static str, code: u32 },
    #[error("invalid window handle: {0}")]
    InvalidWindowHandle(&'static str),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("desktop shell view (SHELLDLL_DefView) not found")]
    DesktopViewNotFound,
    #[error("context menu owner could not be verified or belongs to another copy")]
    ContextMenuOwnership,
    #[error("hotkey conflict: {0}")]
    HotkeyConflict(String),
    #[error("{0}: {1}")]
    Msg(&'static str, String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
pub type Result<T> = std::result::Result<T, Win32Error>;
impl Win32Error {
    getters! {
        pub fn windows(api: &'static str, source: windows::core::Error) -> Self = Self::Windows { api, source };
        pub fn last_os_error(api: &'static str) -> Self = Self::Windows { api, source: windows::core::Error::from_thread() };
    }
    pub(crate) fn msg(kind: &'static str, m: impl Into<String>) -> Self {
        Self::Msg(kind, m.into())
    }
}
pub(crate) fn win_ok<T>(api: &'static str, r: windows::core::Result<T>) -> Result<T> {
    r.map_err(|e| Win32Error::windows(api, e))
}
getters! {
    pub(crate) fn pcw(w: &[u16]) -> PCWSTR = PCWSTR::from_raw(w.as_ptr());
    pub(crate) fn opt_pcw(w: Option<&Vec<u16>>) -> PCWSTR = w.map_or(PCWSTR::null(), |v| pcw(v));
    pub(crate) fn same_path_icase(a: &Path, b: &Path) -> bool = a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']));
    pub(crate) fn is_user_cancelled_hr(hr: i32) -> bool = matches!(hr, HRESULT_ERROR_CANCELLED | HRESULT_COPYENGINE_USER_CANCELLED);
    pub(crate) fn wide_slice_to_string(buf: &[u16]) -> String = OsString::from_wide(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]).to_string_lossy().into_owned();
}
macro_rules! raii_guard {
    ($name:ident($ty:ty), |$s:ident| $body:expr) => {
        pub(crate) struct $name(pub(crate) $ty);
        impl Drop for $name {
            fn drop(&mut self) {
                let $s = self;
                $body
            }
        }
    };
}
raii_guard!(ComStaGuard(bool), |s| if s.0 {
    unsafe { CoUninitialize() };
});
raii_guard!(OleStaGuard(bool), |s| if s.0 {
    unsafe { OleUninitialize() };
});
raii_guard!(OwnedHandle(HANDLE), |s| if !s.0.is_invalid() {
    let _ = unsafe { CloseHandle(s.0) };
});
raii_guard!(CoTaskMemPwstr(PWSTR), |s| if !s.0.is_null() {
    unsafe { CoTaskMemFree(Some(s.0.0 as *const c_void)) };
});
raii_guard!(ScreenDcGuard(HDC), |s| if !s.0.is_invalid() {
    let _ = unsafe { ReleaseDC(None, s.0) };
});
raii_guard!(MemDcGuard(HDC), |s| if !s.0.is_invalid() {
    let _ = unsafe { DeleteDC(s.0) };
});
raii_guard!(OwnedBitmap(HBITMAP), |s| if !s.0.is_invalid() {
    let _ = unsafe { DeleteObject(HGDIOBJ(s.0.0)) };
});
impl ComStaGuard {
    pub(crate) fn init() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}
impl OleStaGuard {
    pub(crate) fn init() -> Result<Self> {
        win_ok("OleInitialize", unsafe { OleInitialize(None) }).map(|()| Self(true))
    }
}
impl CoTaskMemPwstr {
    pub(crate) fn to_string_lossy(&self) -> String {
        if self.0.is_null() {
            String::new()
        } else {
            unsafe { self.0.to_string() }.unwrap_or_default()
        }
    }
}
impl ScreenDcGuard {
    pub(crate) fn acquire() -> Result<Self> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            Err(Win32Error::last_os_error("GetDC"))
        } else {
            Ok(Self(dc))
        }
    }
}
pub(crate) fn top_down_bmi32(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}
pub_structs! {
    pub(crate) struct DibSurface {
        pub(crate) screen_dc: ScreenDcGuard, mem_dc_guard: MemDcGuard, pub(crate) mem_dc: HDC,
        dib: OwnedBitmap, prev_obj: HGDIOBJ, bits: *mut u8, byte_len: usize,
    }
    pub(crate) struct HiddenWindow { pub(crate) hwnd: HWND, class_wide: Vec<u16>, hinst: Option<HINSTANCE> }
}
impl DibSurface {
    pub(crate) fn new(w: i32, h: i32) -> Result<Self> {
        if w <= 0 || h <= 0 {
            return Err(Win32Error::InvalidArgument("DIB dims <= 0".into()));
        }
        let byte_len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| Win32Error::InvalidArgument("DIB overflow".into()))?;
        let screen_dc = ScreenDcGuard::acquire()?;
        let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc.0)) };
        if mem_dc.is_invalid() {
            return Err(Win32Error::last_os_error("CreateCompatibleDC"));
        }
        let mem_dc_guard = MemDcGuard(mem_dc);
        let mut bits = std::ptr::null_mut();
        let dib = OwnedBitmap(win_ok("CreateDIBSection", unsafe {
            CreateDIBSection(
                Some(mem_dc),
                &top_down_bmi32(w, h),
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
        })?);
        if dib.0.is_invalid() || bits.is_null() {
            return Err(Win32Error::InvalidArgument("CreateDIBSection null".into()));
        }
        let prev_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(dib.0.0)) };
        Ok(Self {
            screen_dc,
            mem_dc_guard,
            mem_dc,
            dib,
            prev_obj,
            bits: bits as *mut u8,
            byte_len,
        })
    }
    getters! {
        pub(crate) fn as_slice(&self) -> &[u8] = unsafe { std::slice::from_raw_parts(self.bits, self.byte_len) };
    }
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.byte_len) }
    }
}
impl Drop for DibSurface {
    fn drop(&mut self) {
        let _ = unsafe { SelectObject(self.mem_dc_guard.0, self.prev_obj) };
        let _ = self.dib.0;
    }
}
pub(crate) fn sh_item(path: &Path) -> Result<IShellItem> {
    let w = to_wide_null(path);
    win_ok("SHCreateItemFromParsingName", unsafe {
        SHCreateItemFromParsingName(pcw(&w), None)
    })
}
pub(crate) fn run_ifile_op(
    flags: FILEOPERATION_FLAGS,
    add: impl FnOnce(&IFileOperation) -> Result<()>,
) -> Result<bool> {
    let _com = ComStaGuard::init();
    let op: IFileOperation = win_ok("FileOperation", unsafe {
        CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
    })?;
    win_ok("SetOperationFlags", unsafe { op.SetOperationFlags(flags) })?;
    add(&op)?;
    let res = unsafe { op.PerformOperations() };
    if unsafe { op.GetAnyOperationsAborted() }.is_ok_and(|b| b.as_bool()) {
        return Ok(false);
    }
    match res {
        Ok(()) => Ok(true),
        Err(e) if is_user_cancelled_hr(e.code().0) => Ok(false),
        Err(e) => Err(Win32Error::windows("PerformOperations", e)),
    }
}
impl HiddenWindow {
    pub(crate) fn create(
        class: &str,
        title: &str,
        ex: WINDOW_EX_STYLE,
        style: WINDOW_STYLE,
        parent: Option<HWND>,
        wnd_proc: WNDPROC,
    ) -> Result<Self> {
        let hinst: Option<HINSTANCE> = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
        let (cw, tw) = (to_wide_null(class), to_wide_null(title));
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: wnd_proc,
            hInstance: hinst.unwrap_or_default(),
            lpszClassName: pcw(&cw),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0
            && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
        {
            return Err(Win32Error::last_os_error("RegisterClassExW"));
        }
        let hwnd = win_ok("CreateWindowExW", unsafe {
            CreateWindowExW(
                ex,
                pcw(&cw),
                pcw(&tw),
                style,
                0,
                0,
                0,
                0,
                parent,
                None,
                hinst,
                None,
            )
        })
        .and_then(|h| {
            (!h.is_invalid())
                .then_some(h)
                .ok_or(Win32Error::InvalidWindowHandle("CreateWindowExW null"))
        });
        match hwnd {
            Ok(hwnd) => Ok(Self {
                hwnd,
                class_wide: cw,
                hinst,
            }),
            Err(e) => {
                let _ = unsafe { UnregisterClassW(pcw(&cw), hinst) };
                Err(e)
            }
        }
    }
    pub(crate) fn stop_thread(
        tid: u32,
        hwnd: HWND,
        shutdown_msg: u32,
        join: Option<JoinHandle<()>>,
    ) {
        if unsafe { PostMessageW(Some(hwnd), shutdown_msg, WPARAM(0), LPARAM(0)) }.is_err()
            && tid != 0
        {
            let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(h) = join {
            let _ = h.join();
        }
    }
    pub(crate) fn pump_messages(running: Option<&AtomicBool>) {
        let mut msg = MSG::default();
        while running.is_none_or(|r| r.load(Ordering::Acquire))
            && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0
        {
            let _ = unsafe { TranslateMessage(&msg) };
            unsafe { DispatchMessageW(&msg) };
        }
    }
}
impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
        let _ = unsafe { DestroyWindow(self.hwnd) };
        let _ = unsafe { UnregisterClassW(pcw(&self.class_wide), self.hinst) };
    }
}
pub(crate) struct ChannelBridge<E: Send + 'static> {
    stop_tx: Option<crossbeam_channel::Sender<()>>,
    running: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    rx: async_channel::Receiver<E>,
}
impl<E: Send + 'static> ChannelBridge<E> {
    pub(crate) fn start<F>(name: &str, cap: usize, pump: F) -> Result<Self>
    where
        F: FnOnce(crossbeam_channel::Receiver<()>, async_channel::Sender<E>, Arc<AtomicBool>)
            + Send
            + 'static,
    {
        let ((tx, rx), (stx, srx), running) = (
            async_channel::bounded(cap.max(16)),
            crossbeam_channel::bounded(1),
            Arc::new(AtomicBool::new(true)),
        );
        let rc = Arc::clone(&running);
        let h = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                pump(srx, tx, Arc::clone(&rc));
                rc.store(false, Ordering::Release);
            })
            .map_err(Win32Error::Io)?;
        Ok(Self {
            stop_tx: Some(stx),
            running,
            join: Some(h),
            rx,
        })
    }
    getters! {
        pub(crate) fn events(&self) -> async_channel::Receiver<E> = self.rx.clone();
        pub(crate) fn is_running(&self) -> bool = self.running.load(Ordering::Acquire);
    }
    pub(crate) fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.try_send(());
        }
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}
impl<E: Send + 'static> Drop for ChannelBridge<E> {
    fn drop(&mut self) {
        self.stop();
    }
}
pub(crate) fn run_on_sta_thread<T: Send + 'static, F: FnOnce() -> Result<T> + Send + 'static>(
    name: &str,
    f: F,
) -> Result<T> {
    thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map_err(Win32Error::Io)?
        .join()
        .map_err(|_| Win32Error::InvalidArgument(format!("STA `{name}` panicked")))?
}
pub(crate) fn to_wide_null(v: impl AsRef<OsStr>) -> Vec<u16> {
    v.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}
pub(crate) fn to_wide_double_null(v: impl AsRef<OsStr>) -> Vec<u16> {
    v.as_ref().encode_wide().chain([0u16, 0u16]).collect()
}

#[cfg(test)]
pub(crate) fn test_temp_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "tp-w32-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::create_dir_all(&d);
    d
}
