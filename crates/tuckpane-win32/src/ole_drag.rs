//! Windows OLE `IDropTarget` and `TransitionBridgeOverlay` (`BitBlt` snapshot bridge).

use crate::display::{PhysicalPoint, PhysicalRect};
mod source;
use crate::error::{DibSurface, OleStaGuard, Result, Win32Error, pcw, to_wide_null, win_ok};
use crate::shell_ops::{data_object_has_hdrop, read_hdrop_paths};
use crate::window::{RawHwnd, set_transitions_disabled};
pub use source::queue_file_drag;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{DRAGDROP_E_ALREADYREGISTERED, HWND, POINT, POINTL, SIZE};
use windows::Win32::Graphics::Gdi::{AC_SRC_OVER, BLENDFUNCTION, BitBlt, CAPTUREBLT, SRCCOPY};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{
    BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Ref, implement, w};
const MK_ALT: u32 = 0x0020;
const E_ACCESSDENIED_HR: i32 = 0x8007_0005_u32 as i32;
const BRIDGE_SWP: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DropEffect {
    #[default]
    None,
    Copy,
    Move,
    Link,
}
impl DropEffect {
    const fn to_ole(self) -> DROPEFFECT {
        match self {
            Self::None => DROPEFFECT_NONE,
            Self::Copy => DROPEFFECT_COPY,
            Self::Move => DROPEFFECT_MOVE,
            Self::Link => DROPEFFECT_LINK,
        }
    }
}
pub fn negotiate_drop_effect(
    allowed: DROPEFFECT,
    keys: MODIFIERKEYS_FLAGS,
    def: DropEffect,
) -> DropEffect {
    let (hc, hm, hl) = (
        (allowed.0 & DROPEFFECT_COPY.0) != 0,
        (allowed.0 & DROPEFFECT_MOVE.0) != 0,
        (allowed.0 & DROPEFFECT_LINK.0) != 0,
    );
    // A reference-only target must never advertise MOVE. Some drag sources
    // delete their original when they receive that result, even with Shift held.
    if def == DropEffect::Link {
        return if hl {
            DropEffect::Link
        } else if hc {
            DropEffect::Copy
        } else {
            DropEffect::None
        };
    }
    let (c, s, a) = (
        (keys.0 & MK_CONTROL.0) != 0,
        (keys.0 & MK_SHIFT.0) != 0,
        (keys.0 & MK_ALT) != 0,
    );
    // A missing source capability must never upgrade Copy or Link to Move.
    if (c && s) || a {
        return if hl {
            DropEffect::Link
        } else {
            DropEffect::None
        };
    }
    if c {
        return if hc {
            DropEffect::Copy
        } else {
            DropEffect::None
        };
    }
    if (s || def == DropEffect::Move) && hm {
        DropEffect::Move
    } else if hc {
        DropEffect::Copy
    } else if hl {
        DropEffect::Link
    } else {
        DropEffect::None
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OleDropEvent {
    DragEnter {
        hwnd: RawHwnd,
        paths: Vec<PathBuf>,
        cursor: PhysicalPoint,
        effect: DropEffect,
    },
    DragOver {
        hwnd: RawHwnd,
        cursor: PhysicalPoint,
        effect: DropEffect,
    },
    DragLeave {
        hwnd: RawHwnd,
    },
    Drop {
        hwnd: RawHwnd,
        from_drawer: Option<u128>,
        paths: Vec<PathBuf>,
        cursor: PhysicalPoint,
        effect: DropEffect,
    },
}
enum ExternalDrops {
    System,
    Desktop(PathBuf),
    Drawer(fn(&Path) -> bool),
}

#[implement(IDropTarget)]
struct DropTarget {
    hwnd: RawHwnd,
    def: DropEffect,
    external: ExternalDrops,
    move_on_drop: Arc<AtomicBool>,
    protected: AtomicBool,
    tx: async_channel::Sender<OleDropEvent>,
    has_files: AtomicBool,
}
impl DropTarget_Impl {
    fn classify_sources(&self, paths: &[PathBuf]) {
        let protected = match &self.external {
            ExternalDrops::System => false,
            ExternalDrops::Desktop(d) => paths.iter().any(|p| {
                !p.parent()
                    .is_some_and(|parent| parent.as_os_str().eq_ignore_ascii_case(d.as_os_str()))
                    || p.extension().is_some_and(|x| {
                        ["exe", "com", "scr", "msi"]
                            .iter()
                            .any(|ext| x.eq_ignore_ascii_case(ext))
                    })
            }),
            // A mixed selection still moves eligible items. The controller
            // enforces the program/installer exception for each file.
            ExternalDrops::Drawer(is_program) => paths.iter().all(|p| is_program(p)),
        };
        self.protected.store(protected, Ordering::Release);
    }
    fn action(&self, allowed: DROPEFFECT, keys: MODIFIERKEYS_FLAGS) -> DropEffect {
        let origin = source::current();
        if origin.is_some_and(|drag| drag.hwnd == self.hwnd) {
            return DropEffect::None;
        }
        if self.def == DropEffect::Link {
            return negotiate_drop_effect(allowed, keys, DropEffect::Link);
        }
        let from_explorer = origin.is_none() && matches!(self.external, ExternalDrops::Drawer(_));
        // The worker owns the entire move. A move-only source could interpret
        // a successful Drop as permission to delete the file before we start.
        if from_explorer && allowed.0 & DROPEFFECT_COPY.0 == 0 {
            return negotiate_drop_effect(allowed, keys, DropEffect::Link);
        }
        let default = if from_explorer && !self.move_on_drop.load(Ordering::Acquire) {
            DropEffect::Copy
        } else {
            self.def
        };
        let protected = origin.map_or_else(
            || self.protected.load(Ordering::Acquire),
            |drag| !drag.movable,
        );
        let ctrl_copy = keys.0 & (MK_CONTROL.0 | MK_SHIFT.0 | MK_ALT) == MK_CONTROL.0;
        let default_copy = default == DropEffect::Copy && keys.0 & MK_SHIFT.0 == 0;
        if protected && !ctrl_copy && !default_copy {
            negotiate_drop_effect(allowed, keys, DropEffect::Link)
        } else {
            negotiate_drop_effect(allowed, keys, default)
        }
    }
    fn eff(&self, pdw: *mut DROPEFFECT, keys: MODIFIERKEYS_FLAGS, ok: bool) -> DropEffect {
        let e = if ok && !pdw.is_null() {
            self.action(unsafe { *pdw }, keys)
        } else {
            DropEffect::None
        };
        if !pdw.is_null() {
            unsafe { *pdw = e.to_ole() };
        }
        e
    }
    fn paths(obj: &Ref<IDataObject>) -> Vec<PathBuf> {
        obj.as_ref()
            .filter(|o| data_object_has_hdrop(o))
            .map(read_hdrop_paths)
            .unwrap_or_default()
    }
}
impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        o: Ref<IDataObject>,
        k: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        p: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let paths = Self::paths(&o);
        self.classify_sources(&paths);
        let has = !paths.is_empty();
        self.has_files.store(has, Ordering::Release);
        let effect = self.eff(p, k, has);
        if effect != DropEffect::None {
            let _ = self.tx.try_send(OleDropEvent::DragEnter {
                hwnd: self.hwnd,
                paths,
                cursor: PhysicalPoint::new(pt.x, pt.y),
                effect,
            });
        }
        Ok(())
    }
    fn DragOver(
        &self,
        k: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        p: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let effect = self.eff(p, k, self.has_files.load(Ordering::Acquire));
        // Moving the pointer can generate hundreds of redundant hover events.
        // Reserve queue space for Leave and Drop even during a slow frame.
        if effect != DropEffect::None && self.tx.len() < 4 {
            let _ = self.tx.try_send(OleDropEvent::DragOver {
                hwnd: self.hwnd,
                cursor: PhysicalPoint::new(pt.x, pt.y),
                effect,
            });
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        self.has_files.store(false, Ordering::Release);
        let _ = self
            .tx
            .try_send(OleDropEvent::DragLeave { hwnd: self.hwnd });
        Ok(())
    }
    fn Drop(
        &self,
        o: Ref<IDataObject>,
        k: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        p: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.has_files.store(false, Ordering::Release);
        let paths = Self::paths(&o);
        self.classify_sources(&paths);
        let effect = self.eff(p, k, !paths.is_empty());
        if paths.is_empty() || effect == DropEffect::None {
            let _ = self
                .tx
                .try_send(OleDropEvent::DragLeave { hwnd: self.hwnd });
        } else {
            let sent = self.tx.try_send(OleDropEvent::Drop {
                hwnd: self.hwnd,
                from_drawer: source::current().map(|s| s.drawer),
                paths,
                cursor: PhysicalPoint::new(pt.x, pt.y),
                effect,
            });
            if !p.is_null() {
                if sent.is_err() {
                    unsafe { *p = DROPEFFECT_NONE };
                } else if effect == DropEffect::Move
                    && source::current().is_none()
                    && matches!(self.external, ExternalDrops::Drawer(_))
                {
                    // Only acknowledge delivery of paths to the external source.
                    // The queued event retains Move for our non-replacing transfer.
                    unsafe { *p = DROPEFFECT_COPY };
                }
            }
        }
        Ok(())
    }
}
pub_structs! {
    pub struct DropTargetRegistration { hwnd: RawHwnd, target: IDropTarget, move_on_drop: Arc<AtomicBool>, rx: async_channel::Receiver<OleDropEvent>, owned: bool, _ole: OleStaGuard }
    #[derive(Default)]
    pub struct TransitionBridgeOverlay { hwnd: HWND, visible: bool, was_topmost: bool, rect: PhysicalRect }
}
impl DropTargetRegistration {
    pub fn register(hwnd: RawHwnd, def: DropEffect, cap: usize) -> Result<Self> {
        Self::register_for_desktop(hwnd, def, cap, None)
    }
    pub fn register_for_desktop(
        hwnd: RawHwnd,
        def: DropEffect,
        cap: usize,
        desktop: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        Self::install(
            hwnd,
            def,
            cap,
            desktop.map_or(ExternalDrops::System, ExternalDrops::Desktop),
            false,
        )
    }
    /// Only for the app's own GPUI windows. GPUI registers its default handler
    /// first and owns RevokeDragDrop at window destruction.
    pub fn register_gpui_drawer(
        hwnd: RawHwnd,
        def: DropEffect,
        is_program: fn(&Path) -> bool,
    ) -> Result<Self> {
        Self::install(hwnd, def, 32, ExternalDrops::Drawer(is_program), true)
    }
    pub fn set_move_on_drop(&self, enabled: bool) {
        self.move_on_drop.store(enabled, Ordering::Release);
    }
    fn install(
        hwnd: RawHwnd,
        def: DropEffect,
        cap: usize,
        external: ExternalDrops,
        gpui: bool,
    ) -> Result<Self> {
        if !hwnd.is_valid() {
            return Err(Win32Error::InvalidWindowHandle("invalid HWND"));
        }
        let ole = OleStaGuard::init()?;
        let (tx, rx) = async_channel::bounded(cap.max(32));
        let move_on_drop = Arc::new(AtomicBool::new(false));
        let target: IDropTarget = DropTarget {
            hwnd,
            def,
            tx,
            has_files: AtomicBool::new(false),
            external,
            move_on_drop: Arc::clone(&move_on_drop),
            protected: AtomicBool::new(false),
        }
        .into();
        let register = || unsafe { RegisterDragDrop(hwnd.as_hwnd(), &target) };
        match register() {
            Err(err)
                if gpui
                    && err.code() == DRAGDROP_E_ALREADYREGISTERED
                    && unsafe { GetWindowThreadProcessId(hwnd.as_hwnd(), None) }
                        == unsafe { windows::Win32::System::Threading::GetCurrentThreadId() } =>
            {
                win_ok("RevokeDragDrop", unsafe { RevokeDragDrop(hwnd.as_hwnd()) })?;
                win_ok("RegisterDragDrop", register())?;
            }
            other => win_ok("RegisterDragDrop", other)?,
        }
        Ok(Self {
            hwnd,
            _ole: ole,
            rx,
            target,
            move_on_drop,
            owned: !gpui,
        })
    }
    getters! { pub fn events(&self) -> async_channel::Receiver<OleDropEvent> = self.rx.clone(); }

    /// Exercise the registered callback with a real Shell file data object.
    /// The caller only supplies generated files from an isolated demo.
    pub fn probe_drawer_drop(
        &self,
        paths: &[PathBuf],
        hwnd: RawHwnd,
        drawer: u128,
    ) -> Result<bool> {
        let origin = source::Origin {
            hwnd,
            drawer,
            movable: true,
        };
        source::with_origin(origin, || {
            self.probe_drop(paths, DropEffect::None, DropEffect::Move)
        })
    }
    /// Validate the pointer feedback throughout the drag, including modifiers,
    /// and the final acknowledgement sent back to the source process.
    pub fn probe_drop(
        &self,
        paths: &[PathBuf],
        modifier: DropEffect,
        expected: DropEffect,
    ) -> Result<bool> {
        let data = file_data_object(paths)?;
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let keys = match modifier {
            DropEffect::None => MODIFIERKEYS_FLAGS(0),
            DropEffect::Move => MK_SHIFT,
            DropEffect::Copy => MK_CONTROL,
            DropEffect::Link => MODIFIERKEYS_FLAGS(MK_ALT),
        };
        let pt = POINTL::default();
        let mut effects = all;
        unsafe {
            win_ok(
                "DragEnter",
                self.target.DragEnter(&data, keys, pt, &mut effects),
            )?;
            let mut correct = effects == expected.to_ole();
            for _ in 0..64 {
                effects = all;
                win_ok("DragOver", self.target.DragOver(keys, pt, &mut effects))?;
                correct &= effects == expected.to_ole();
            }
            effects = all;
            win_ok("Drop", self.target.Drop(&data, keys, pt, &mut effects))?;
            let ack = if expected == DropEffect::Move && source::current().is_none() {
                DROPEFFECT_COPY
            } else {
                expected.to_ole()
            };
            Ok(correct && effects == ack && effects != DROPEFFECT_NONE)
        }
    }
}
fn file_data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    struct Ids(Vec<*const ITEMIDLIST>);
    impl Drop for Ids {
        fn drop(&mut self) {
            for p in &self.0 {
                unsafe { ILFree(Some(*p)) };
            }
        }
    }
    if paths.is_empty() {
        return Err(Win32Error::InvalidArgument("empty file drag".into()));
    }
    let mut ids = Ids(Vec::with_capacity(paths.len()));
    for path in paths {
        let id = unsafe { ILCreateFromPathW(pcw(&to_wide_null(path))) };
        if id.is_null() {
            return Err(Win32Error::InvalidArgument("invalid drag path".into()));
        }
        ids.0.push(id);
    }
    let items = win_ok("SHCreateShellItemArrayFromIDLists", unsafe {
        SHCreateShellItemArrayFromIDLists(&ids.0)
    })?;
    win_ok("BHID_DataObject", unsafe {
        items.BindToHandler(None, &BHID_DataObject)
    })
}
impl Drop for DropTargetRegistration {
    fn drop(&mut self) {
        if self.owned && self.hwnd.is_valid() {
            let _ = unsafe { RevokeDragDrop(self.hwnd.as_hwnd()) };
        }
    }
}
#[inline]
pub fn is_access_denied_error(err: &Win32Error) -> bool {
    matches!(err, Win32Error::Windows { source, .. } if source.code().0 == E_ACCESSDENIED_HR)
}
fn resolve_z(bridge: HWND, target: Option<RawHwnd>, topmost: bool) -> Option<HWND> {
    if topmost {
        return Some(HWND_TOPMOST);
    }
    let t = target.filter(|h| h.is_valid())?;
    match unsafe { GetWindow(t.as_hwnd(), GW_HWNDPREV) }.ok() {
        Some(p) if p == bridge => None,
        Some(p) if !p.is_invalid() && unsafe { IsWindow(Some(p)) }.as_bool() => Some(
            if (unsafe { GetWindowLongPtrW(p, GWL_EXSTYLE) } & (WS_EX_TOPMOST.0 as isize)) != 0 {
                HWND_TOP
            } else {
                p
            },
        ),
        _ => Some(HWND_TOP),
    }
}
impl TransitionBridgeOverlay {
    getters! {
        pub fn new() -> Self = Self::default();
        pub fn is_visible(&self) -> bool = self.visible && !self.hwnd.is_invalid();
        pub fn current_rect(&self) -> PhysicalRect = self.rect;
    }
    pub fn capture_and_show(
        &mut self,
        rect: PhysicalRect,
        target: Option<RawHwnd>,
        topmost: bool,
    ) -> Result<()> {
        let (w, h) = (rect.width(), rect.height());
        if w <= 0 || h <= 0 {
            return Err(Win32Error::InvalidArgument(
                "bridge rect must be > 0".into(),
            ));
        }
        self.ensure_window()?;
        if self.visible && self.rect == rect {
            return self.position(target, topmost);
        }
        let res = (|| -> Result<()> {
            let s = DibSurface::new(w, h)?;
            win_ok("BitBlt", unsafe {
                BitBlt(
                    s.mem_dc,
                    0,
                    0,
                    w,
                    h,
                    Some(s.screen_dc.0),
                    rect.left,
                    rect.top,
                    SRCCOPY | CAPTUREBLT,
                )
            })?;
            let (pos, sz, src) = (
                POINT {
                    x: rect.left,
                    y: rect.top,
                },
                SIZE { cx: w, cy: h },
                POINT::default(),
            );
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: 0,
            };
            win_ok("UpdateLayeredWindow", unsafe {
                UpdateLayeredWindow(
                    self.hwnd,
                    Some(s.screen_dc.0),
                    Some(&pos),
                    Some(&sz),
                    Some(s.mem_dc),
                    Some(&src),
                    Default::default(),
                    Some(&blend),
                    ULW_ALPHA,
                )
            })
        })();
        if let Err(err) = res {
            self.hide();
            return if is_access_denied_error(&err) {
                Ok(())
            } else {
                Err(err)
            };
        }
        self.position(target, topmost)?;
        (self.visible, self.rect) = (true, rect);
        Ok(())
    }
    pub fn hide(&mut self) {
        if self.visible && !self.hwnd.is_invalid() {
            (self.visible, self.rect) = (false, PhysicalRect::default());
            if unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
                let _ = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        None,
                        0,
                        0,
                        0,
                        0,
                        BRIDGE_SWP | SWP_NOZORDER | SWP_HIDEWINDOW,
                    )
                };
            }
        }
    }
    fn ensure_window(&mut self) -> Result<()> {
        if !self.hwnd.is_invalid() && unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            return Ok(());
        }
        (self.visible, self.was_topmost, self.rect) = (false, false, PhysicalRect::default());
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let m = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
        self.hwnd = unsafe {
            CreateWindowExW(
                ex,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                m,
                None,
            )
        }
        .unwrap_or_default();
        if let Some(raw) = RawHwnd::from_hwnd(self.hwnd) {
            let _ = set_transitions_disabled(raw, true);
        }
        if self.hwnd.is_invalid() {
            Err(Win32Error::last_os_error("CreateWindowExW"))
        } else {
            Ok(())
        }
    }
    fn position(&mut self, target: Option<RawHwnd>, topmost: bool) -> Result<()> {
        if !topmost && self.was_topmost {
            let _ =
                unsafe { SetWindowPos(self.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, BRIDGE_SWP) };
            self.was_topmost = false;
        }
        if topmost {
            self.was_topmost = true;
        }
        let after = resolve_z(self.hwnd, target, topmost);
        let flags = BRIDGE_SWP
            | SWP_SHOWWINDOW
            | if after.is_none() {
                SWP_NOZORDER
            } else {
                SET_WINDOW_POS_FLAGS(0)
            };
        win_ok("SetWindowPos", unsafe {
            SetWindowPos(self.hwnd, after, 0, 0, 0, 0, flags)
        })
    }
}
impl Drop for TransitionBridgeOverlay {
    fn drop(&mut self) {
        self.hide();
        if !self.hwnd.is_invalid() && unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
        self.hwnd = HWND::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::HRESULT;

    #[test]
    fn copying_never_moves_when_the_source_withholds_copy_or_link() {
        let no_keys = MODIFIERKEYS_FLAGS(0);
        for flags in 0..8 {
            let offered = DROPEFFECT(flags);
            for (keys, default) in [
                (no_keys, DropEffect::Copy),
                (MK_CONTROL, DropEffect::Move),
                (MK_SHIFT | MK_CONTROL, DropEffect::Move),
                (MODIFIERKEYS_FLAGS(MK_ALT), DropEffect::Move),
                (MK_SHIFT, DropEffect::Link),
            ] {
                let actual = negotiate_drop_effect(offered, keys, default);
                assert_ne!(actual, DropEffect::Move);
                assert_eq!(actual.to_ole().0 & !flags, 0);
            }
        }
        let both = DROPEFFECT_MOVE | DROPEFFECT_COPY;
        assert_eq!(
            negotiate_drop_effect(both, MK_SHIFT, DropEffect::Copy),
            DropEffect::Move
        );
        assert_eq!(
            negotiate_drop_effect(DROPEFFECT_COPY, no_keys, DropEffect::Move),
            DropEffect::Copy
        );
    }

    #[test]
    fn drop_effect_z_order_and_bridge_smoke() {
        assert_eq!(
            negotiate_drop_effect(DROPEFFECT_MOVE, MK_SHIFT, DropEffect::Link),
            DropEffect::None
        );
        assert_eq!(
            negotiate_drop_effect(
                DROPEFFECT_MOVE | DROPEFFECT_COPY,
                MK_SHIFT,
                DropEffect::Link
            ),
            DropEffect::Copy
        );
        assert_eq!(
            negotiate_drop_effect(
                DROPEFFECT_MOVE | DROPEFFECT_LINK,
                MK_SHIFT,
                DropEffect::Link
            ),
            DropEffect::Link
        );
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        assert_eq!(
            negotiate_drop_effect(all, MK_CONTROL, DropEffect::Move),
            DropEffect::Copy
        );
        assert_eq!(
            negotiate_drop_effect(all, MK_CONTROL | MK_SHIFT, DropEffect::Move),
            DropEffect::Link
        );
        assert_eq!(
            negotiate_drop_effect(DROPEFFECT_NONE, MODIFIERKEYS_FLAGS(0), DropEffect::Move),
            DropEffect::None
        );
        assert_eq!(resolve_z(HWND::default(), None, true), Some(HWND_TOPMOST));
        let denied = Win32Error::windows(
            "BitBlt",
            windows::core::Error::from_hresult(HRESULT(E_ACCESSDENIED_HR)),
        );
        assert!(
            is_access_denied_error(&denied)
                && !is_access_denied_error(&Win32Error::InvalidArgument("x".into()))
        );
        let mut b = TransitionBridgeOverlay::new();
        assert!(!b.is_visible());
        b.hide();
    }
}
