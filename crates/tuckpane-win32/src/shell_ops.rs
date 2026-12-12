//! Windows Shell file operations: OLE clipboard (`CF_HDROP` + `Preferred DropEffect`),
//! `SHChangeNotify`, UAC-aware `IFileOperation` move/copy, and `IFileOpenDialog` pickers.

use crate::error::{
    CoTaskMemPwstr, ComStaGuard, HRESULT_ERROR_CANCELLED, OleStaGuard, Result, Win32Error, opt_pcw,
    pcw, run_ifile_op, run_on_sta_thread, same_path_icase, sh_item, to_wide_null, win_ok,
};
use crate::window::RawHwnd;
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::core::w;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardDropEffect {
    Copy,
    Move,
}
impl ClipboardDropEffect {
    pub const fn to_raw(self) -> u32 {
        match self {
            Self::Copy => DROPEFFECT_COPY.0,
            Self::Move => DROPEFFECT_MOVE.0,
        }
    }
    pub const fn from_raw(e: u32) -> Self {
        if (e & DROPEFFECT_MOVE.0) != 0 {
            Self::Move
        } else {
            Self::Copy
        }
    }
}
pub_structs! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ClipboardFiles { pub paths: Vec<PathBuf>, pub effect: ClipboardDropEffect }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ShellFileOpOptions { pub allow_undo: bool, pub allow_elevation_ui: bool, pub no_confirmation: bool }
}
pub fn set_clipboard_files(paths: &[PathBuf], effect: ClipboardDropEffect) -> Result<()> {
    if paths.is_empty() {
        return Err(Win32Error::InvalidArgument("empty clipboard paths".into()));
    }
    let owned = paths.to_vec();
    run_on_sta_thread("tuckpane-clip-set", move || {
        let _ole = OleStaGuard::init()?;
        let obj = create_shell_data_object(&owned)?;
        set_preferred_drop_effect(&obj, effect.to_raw())?;
        win_ok("OleSetClipboard", unsafe { OleSetClipboard(&obj) })?;
        win_ok("OleFlushClipboard", unsafe { OleFlushClipboard() })
    })
}
pub fn get_clipboard_files() -> Result<Option<ClipboardFiles>> {
    run_on_sta_thread("tuckpane-clip-get", || {
        let _ole = OleStaGuard::init()?;
        let Ok(obj) = (unsafe { OleGetClipboard() }) else {
            return Ok(None);
        };
        let paths = read_hdrop_paths(&obj);
        Ok((!paths.is_empty()).then(|| ClipboardFiles {
            paths,
            effect: ClipboardDropEffect::from_raw(read_preferred_drop_effect(&obj)),
        }))
    })
}
pub(crate) fn create_shell_data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    let (mut seen, mut uniq) = (HashSet::new(), Vec::with_capacity(paths.len()));
    for p in paths {
        if !p.as_os_str().is_empty() && seen.insert(p.to_string_lossy().to_ascii_lowercase()) {
            if !p.exists() {
                return Err(Win32Error::InvalidArgument(format!(
                    "missing: {}",
                    p.display()
                )));
            }
            uniq.push(p.clone());
        }
    }
    if uniq.is_empty() {
        return Err(Win32Error::InvalidArgument("no valid paths".into()));
    }
    if uniq.len() == 1 {
        let item = sh_item(&uniq[0])?;
        return win_ok("BindToHandler", unsafe {
            item.BindToHandler(None, &BHID_DataObject)
        });
    }
    let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(uniq.len());
    let res = (|| -> Result<IDataObject> {
        for p in &uniq {
            let (w, mut pidl) = (to_wide_null(p), std::ptr::null_mut());
            win_ok("SHParseDisplayName", unsafe {
                SHParseDisplayName(pcw(&w), None, &mut pidl, 0, None)
            })?;
            if pidl.is_null() {
                return Err(Win32Error::msg("clipboard", "null PIDL"));
            }
            pidls.push(pidl);
        }
        let cp: Vec<*const ITEMIDLIST> = pidls.iter().map(|&p| p as *const _).collect();
        let arr: IShellItemArray = win_ok("SHCreateShellItemArrayFromIDLists", unsafe {
            SHCreateShellItemArrayFromIDLists(&cp)
        })?;
        win_ok("BindToHandler", unsafe {
            arr.BindToHandler(None, &BHID_DataObject)
        })
    })();
    for p in pidls {
        unsafe { ILFree(Some(p as *const _)) };
    }
    res
}
fn hglobal_fmt(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}
fn with_hglobal<R>(obj: &IDataObject, cf: u16, f: impl FnOnce(HGLOBAL) -> R) -> Option<R> {
    let fmt = hglobal_fmt(cf);
    let mut med = unsafe { obj.QueryGetData(&fmt).and_then(|| obj.GetData(&fmt)) }.ok()?;
    let res = (med.tymed == TYMED_HGLOBAL.0 as u32)
        .then_some(unsafe { med.u.hGlobal })
        .filter(|h| !h.is_invalid())
        .map(f);
    unsafe { ReleaseStgMedium(&mut med) };
    res
}
pub(crate) fn data_object_has_hdrop(obj: &IDataObject) -> bool {
    unsafe { obj.QueryGetData(&hglobal_fmt(CF_HDROP.0)) }.is_ok()
}
pub(crate) fn read_hdrop_paths(obj: &IDataObject) -> Vec<PathBuf> {
    with_hglobal(obj, CF_HDROP.0, |hg| {
        let (hd, mut out, mut seen) = (HDROP(hg.0), Vec::new(), HashSet::new());
        for i in 0..unsafe { DragQueryFileW(hd, u32::MAX, None) } {
            let len = unsafe { DragQueryFileW(hd, i, None) };
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = unsafe { DragQueryFileW(hd, i, Some(&mut buf)) };
            if n > 0 {
                let s = String::from_utf16_lossy(&buf[..n as usize]);
                let t = s.trim();
                if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
                    out.push(PathBuf::from(t));
                }
            }
        }
        out
    })
    .unwrap_or_default()
}
fn preferred_drop_effect_cf() -> u16 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16 }
}
pub(crate) fn read_preferred_drop_effect(obj: &IDataObject) -> u32 {
    let cf = preferred_drop_effect_cf();
    if cf == 0 {
        return 0;
    }
    with_hglobal(obj, cf, |hg| {
        if unsafe { GlobalSize(hg) } < size_of::<u32>() {
            return 0;
        }
        let ptr = unsafe { GlobalLock(hg) };
        if ptr.is_null() {
            return 0;
        }
        let e = unsafe { std::ptr::read_unaligned(ptr as *const u32) };
        let _ = unsafe { GlobalUnlock(hg) };
        e
    })
    .unwrap_or(0)
}
pub(crate) fn set_preferred_drop_effect(obj: &IDataObject, effect: u32) -> Result<()> {
    let cf = preferred_drop_effect_cf();
    if cf == 0 {
        return Err(Win32Error::last_os_error("RegisterClipboardFormatW"));
    }
    let hg = win_ok("GlobalAlloc", unsafe {
        GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size_of::<u32>())
    })?;
    let ptr = unsafe { GlobalLock(hg) };
    if ptr.is_null() {
        let _ = unsafe { GlobalFree(Some(hg)) };
        return Err(Win32Error::last_os_error("GlobalLock"));
    }
    unsafe { std::ptr::write_unaligned(ptr as *mut u32, effect) };
    let _ = unsafe { GlobalUnlock(hg) };
    let med = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: hg },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    if let Err(e) = unsafe { obj.SetData(&hglobal_fmt(cf), &med, true) } {
        let _ = unsafe { GlobalFree(Some(hg)) };
        return Err(Win32Error::windows("IDataObject::SetData", e));
    }
    Ok(())
}
fn sh_notify(ev: SHCNE_ID, p1: &Path, p2: Option<&Path>) {
    let (w1, w2) = (to_wide_null(p1), p2.map(to_wide_null));
    unsafe {
        SHChangeNotify(
            ev,
            SHCNF_PATHW | SHCNF_FLUSH,
            Some(w1.as_ptr() as *const c_void),
            w2.as_ref().map(|v| v.as_ptr() as *const c_void),
        )
    };
}
pub fn notify_shell_moved(src: &Path, dst: &Path) {
    let par = |p: &Path| {
        std::path::absolute(p)
            .ok()
            .and_then(|a| a.parent().map(Path::to_path_buf))
    };
    let same = matches!((par(src), par(dst)), (Some(a), Some(b)) if same_path_icase(&a, &b));
    let dir = dst.is_dir();
    if same {
        sh_notify(
            if dir {
                SHCNE_RENAMEFOLDER
            } else {
                SHCNE_RENAMEITEM
            },
            src,
            Some(dst),
        );
    } else {
        sh_notify(if dir { SHCNE_RMDIR } else { SHCNE_DELETE }, src, None);
        sh_notify(if dir { SHCNE_MKDIR } else { SHCNE_CREATE }, dst, None);
    }
}
getters! {
    pub fn notify_shell_created(path: &Path) = sh_notify(if path.is_dir() { SHCNE_MKDIR } else { SHCNE_CREATE }, path, None);
    pub(crate) fn notify_shell_assoc_changed() = unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}
impl Default for ShellFileOpOptions {
    fn default() -> Self {
        Self {
            allow_undo: true,
            allow_elevation_ui: true,
            no_confirmation: true,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellFileOpOutcome {
    Completed,
    CancelledByUser,
}
getters! {
    pub fn shell_move_item(s: &Path, d: &Path, n: Option<&str>, o: ShellFileOpOptions) -> Result<ShellFileOpOutcome> = shell_transfer(s, d, n, o, false);
    pub fn shell_copy_item(s: &Path, d: &Path, n: Option<&str>, o: ShellFileOpOptions) -> Result<ShellFileOpOutcome> = shell_transfer(s, d, n, o, true);
}
fn shell_transfer(
    src: &Path,
    dst: &Path,
    name: Option<&str>,
    o: ShellFileOpOptions,
    copy: bool,
) -> Result<ShellFileOpOutcome> {
    if !src.exists() {
        return Err(Win32Error::InvalidArgument(format!(
            "missing source: {}",
            src.display()
        )));
    }
    std::fs::create_dir_all(dst)?;
    let (so, do_, no) = (
        src.to_path_buf(),
        dst.to_path_buf(),
        name.map(str::to_string),
    );
    run_on_sta_thread("tuckpane-ifileop-sta", move || {
        let mut fl = FOFX_NOCOPYHOOKS
            | FOF_NOERRORUI
            | if o.allow_elevation_ui {
                FOFX_SHOWELEVATIONPROMPT
            } else {
                FOF_SILENT
            };
        if o.allow_undo {
            fl |= FOF_ALLOWUNDO | FOFX_ADDUNDORECORD;
        }
        if o.no_confirmation {
            fl |= FOF_NOCONFIRMATION;
        }
        let ok = run_ifile_op(fl, |op| {
            let (si, di, nw) = (
                sh_item(&so)?,
                sh_item(&do_)?,
                no.as_deref().map(to_wide_null),
            );
            if copy {
                win_ok("CopyItem", unsafe {
                    op.CopyItem(&si, &di, opt_pcw(nw.as_ref()), None)
                })
            } else {
                win_ok("MoveItem", unsafe {
                    op.MoveItem(&si, &di, opt_pcw(nw.as_ref()), None)
                })
            }
        })?;
        Ok(if ok {
            ShellFileOpOutcome::Completed
        } else {
            ShellFileOpOutcome::CancelledByUser
        })
    })
}
pub_structs! {
    #[derive(Debug, Clone, Default)]
    pub struct FilePickerOptions { pub title: Option<String>, pub ok_button_label: Option<String> }
}
getters! {
    pub fn pick_single_file(o: Option<RawHwnd>, opts: &FilePickerOptions) -> Result<Option<PathBuf>> = pick_dialog(o, opts, false, false).map(|mut v| v.pop());
    pub fn pick_single_folder(o: Option<RawHwnd>, opts: &FilePickerOptions) -> Result<Option<PathBuf>> = pick_dialog(o, opts, true, false).map(|mut v| v.pop());
    pub fn pick_multiple_files(o: Option<RawHwnd>, opts: &FilePickerOptions) -> Result<Vec<PathBuf>> = pick_dialog(o, opts, false, true);
}
fn pick_dialog(
    owner: Option<RawHwnd>,
    opts: &FilePickerOptions,
    folders: bool,
    multi: bool,
) -> Result<Vec<PathBuf>> {
    let opts = opts.clone();
    run_on_sta_thread("tuckpane-file-picker", move || {
        let _com = ComStaGuard::init();
        let dlg: IFileOpenDialog = win_ok("FileOpenDialog", unsafe {
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        })?;
        let cur = win_ok("GetOptions", unsafe { dlg.GetOptions() })?;
        let mut next = (cur & !(FOS_ALLOWMULTISELECT | FOS_PICKFOLDERS | FOS_FILEMUSTEXIST))
            | FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST
            | FOS_NODEREFERENCELINKS
            | if folders {
                FOS_PICKFOLDERS
            } else {
                FOS_FILEMUSTEXIST
            };
        if multi {
            next |= FOS_ALLOWMULTISELECT;
        }
        win_ok("SetOptions", unsafe { dlg.SetOptions(next) })?;
        if let Some(t) = &opts.title {
            let w = to_wide_null(t);
            win_ok("SetTitle", unsafe { dlg.SetTitle(pcw(&w)) })?;
        }
        if let Some(l) = &opts.ok_button_label {
            let w = to_wide_null(l);
            win_ok("SetOkButtonLabel", unsafe { dlg.SetOkButtonLabel(pcw(&w)) })?;
        }
        let ow = owner
            .filter(|h| h.is_valid())
            .map(RawHwnd::as_hwnd)
            .unwrap_or_default();
        match unsafe { dlg.Show(Some(ow)) } {
            Ok(()) => {}
            Err(e) if e.code().0 == HRESULT_ERROR_CANCELLED => return Ok(Vec::new()),
            Err(e) => return Err(Win32Error::windows("IFileOpenDialog::Show", e)),
        }
        if multi {
            let items = win_ok("GetResults", unsafe { dlg.GetResults() })?;
            let n = win_ok("GetCount", unsafe { items.GetCount() })?;
            Ok((0..n)
                .filter_map(|i| {
                    unsafe { items.GetItemAt(i) }
                        .ok()
                        .and_then(|it| shell_item_filesystem_path(&it))
                })
                .collect())
        } else {
            Ok(
                shell_item_filesystem_path(&win_ok("GetResult", unsafe { dlg.GetResult() })?)
                    .into_iter()
                    .collect(),
            )
        }
    })
}
pub(crate) fn shell_item_filesystem_path(item: &IShellItem) -> Option<PathBuf> {
    let s =
        CoTaskMemPwstr(unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?).to_string_lossy();
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::test_temp_dir;

    #[test]
    fn shell_ops_data_object_and_ifile_operation() {
        let root = test_temp_dir("shellops");
        let (src, dst) = (root.join("src"), root.join("dst"));
        let _ = (std::fs::create_dir_all(&src), std::fs::create_dir_all(&dst));
        let (f1, f2) = (src.join("a.txt"), src.join("b.txt"));
        std::fs::write(&f1, b"hello").unwrap();
        std::fs::write(&f2, b"b").unwrap();
        let list = vec![f1.clone(), f2];
        let (paths, eff) = run_on_sta_thread("test-do", move || {
            let _ole = OleStaGuard::init()?;
            let obj = create_shell_data_object(&list)?;
            assert!(data_object_has_hdrop(&obj));
            set_preferred_drop_effect(&obj, ClipboardDropEffect::Move.to_raw())?;
            Ok((read_hdrop_paths(&obj), read_preferred_drop_effect(&obj)))
        })
        .unwrap();
        assert_eq!(
            (paths.len(), ClipboardDropEffect::from_raw(eff)),
            (2, ClipboardDropEffect::Move)
        );
        let opts = ShellFileOpOptions {
            allow_undo: false,
            allow_elevation_ui: false,
            no_confirmation: true,
        };
        assert_eq!(
            shell_copy_item(&f1, &dst, Some("c.txt"), opts).unwrap(),
            ShellFileOpOutcome::Completed
        );
        assert_eq!(
            shell_move_item(&f1, &dst, Some("m.txt"), opts).unwrap(),
            ShellFileOpOutcome::Completed
        );
        assert!(!f1.exists() && dst.join("c.txt").exists() && dst.join("m.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
