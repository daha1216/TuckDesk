//! Start a Shell drag on the owning STA after the GPUI input callback has
//! returned. SHDoDragDrop pumps messages and must not hold a GPUI window lease.
use super::*;
use crate::window::is_primary_mouse_button_down;
use std::cell::{Cell, RefCell};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture};
use windows::Win32::UI::Shell::SHDoDragDrop;

#[derive(Clone, Copy)]
pub(super) struct Origin {
    pub hwnd: RawHwnd,
    pub drawer: u128,
    pub movable: bool,
}
struct Pending {
    timer: usize,
    origin: Origin,
    paths: Vec<PathBuf>,
    finished: async_channel::Sender<std::result::Result<DropEffect, String>>,
}
thread_local! {
    static ACTIVE: Cell<Option<Origin>> = const {Cell::new(None)};
    static PENDING: RefCell<Option<Pending>> = const {RefCell::new(None)};
}
pub(super) fn current() -> Option<Origin> {
    ACTIVE.get()
}
pub(super) fn with_origin<T>(origin: Origin, run: impl FnOnce() -> T) -> T {
    struct Reset(Option<Origin>);
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.set(self.0);
        }
    }
    let _reset = Reset(ACTIVE.replace(Some(origin)));
    run()
}

pub fn queue_file_drag(
    hwnd: RawHwnd,
    drawer: u128,
    movable: bool,
    paths: Vec<PathBuf>,
) -> Result<async_channel::Receiver<std::result::Result<DropEffect, String>>> {
    if !hwnd.is_valid()
        || paths.is_empty()
        || current().is_some()
        || PENDING.with_borrow(|p| p.is_some())
    {
        return Err(Win32Error::InvalidArgument(
            "invalid or overlapping drag".into(),
        ));
    }
    let (finished, rx) = async_channel::bounded(1);
    let timer = unsafe { SetTimer(None, 0, 10, Some(start)) };
    if timer == 0 {
        return Err(Win32Error::InvalidArgument("cannot queue drag".into()));
    }
    PENDING.set(Some(Pending {
        timer,
        origin: Origin {
            hwnd,
            drawer,
            movable,
        },
        paths,
        finished,
    }));
    Ok(rx)
}

unsafe extern "system" fn start(_: HWND, _: u32, timer: usize, _: u32) {
    let _ = unsafe { KillTimer(None, timer) };
    let _ = std::panic::catch_unwind(|| {
        let Some(pending) = PENDING.with_borrow_mut(|p| p.take_if(|p| p.timer == timer)) else {
            return;
        };
        let result = begin(&pending).map_err(|e| e.to_string());
        let _ = pending.finished.try_send(result);
    });
}

fn begin(p: &Pending) -> Result<DropEffect> {
    if !p.origin.hwnd.is_valid() || !is_primary_mouse_button_down() {
        return Ok(DropEffect::None);
    }
    let _ole = OleStaGuard::init()?;
    let data = file_data_object(&p.paths)?;
    if !is_primary_mouse_button_down() {
        return Ok(DropEffect::None);
    }
    let hwnd = p.origin.hwnd.as_hwnd();
    let capture = unsafe { GetCapture() };
    if capture == hwnd {
        let _ = unsafe { ReleaseCapture() };
    } else if !capture.is_invalid() {
        return Ok(DropEffect::None);
    }
    let mut allowed = DROPEFFECT_COPY | DROPEFFECT_LINK;
    if p.origin.movable {
        allowed |= DROPEFFECT_MOVE;
    }
    let result = with_origin(p.origin, || unsafe {
        SHDoDragDrop(Some(hwnd), &data, None, allowed)
    });
    Ok(match win_ok("SHDoDragDrop", result)? {
        DROPEFFECT_MOVE => DropEffect::Move,
        DROPEFFECT_COPY => DropEffect::Copy,
        DROPEFFECT_LINK => DropEffect::Link,
        _ => DropEffect::None,
    })
}
