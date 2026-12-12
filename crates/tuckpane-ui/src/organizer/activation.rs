//! View-local launch feedback. Only the window that requested an open offers a retry.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{Task, Window};

use super::{Cx, OrganizerWindowView, WI, delayed};
use crate::motion::LaunchPulseSample;

#[derive(Default)]
pub(super) struct Activation {
    pub(super) requests: HashMap<PathBuf, WI>,
    pub(super) retry: Option<WI>,
    reduced: Option<(String, Task<()>)>,
}

impl Activation {
    pub(super) fn reset_feedback(&mut self) {
        self.reduced = None;
        self.retry = None;
    }
}

impl OrganizerWindowView {
    pub(super) fn set_static_confirmation(&mut self, item: &WI, reduced: bool, cx: &mut Cx) {
        self.aux.activation.reduced = reduced.then(|| {
            let clear = |view: &mut Self, cx: &mut Cx| {
                view.aux.activation.reduced = None;
                cx.notify();
            };
            (
                item.full_path.clone(),
                delayed(Duration::from_millis(210), clear, cx),
            )
        });
    }

    pub(super) fn confirmation(&self, item: &WI, sample: LaunchPulseSample) -> LaunchPulseSample {
        if self
            .aux
            .activation
            .reduced
            .as_ref()
            .is_some_and(|(path, _)| path == &item.full_path)
        {
            LaunchPulseSample::CONFIRMED
        } else {
            sample
        }
    }

    pub(super) fn launch_failed(&mut self, path: &Path, error: &str, cx: &mut Cx) {
        let Some(item) = self.aux.activation.requests.remove(path) else {
            return;
        };
        let retry = self.ctrl(cx).i18n().get("DrawerLaunchRetry");
        self.show_toast(format!("{error}  ·  {retry}"), cx);
        self.aux.activation.retry = Some(item);
    }

    pub(super) fn retry_launch(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(item) = self.aux.activation.retry.take() {
            self.toast_message = None;
            self.aux.toast_task = None;
            self.aux.toast_cd.reset();
            self.launch_with_pulse(&item, w, cx);
        }
    }
}
