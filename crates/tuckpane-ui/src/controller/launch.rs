//! Shell activation should never block a GPUI draw or cause duplicate requests.
use super::*;
use std::time::Instant;

type OpenFile = Arc<dyn Fn(&Path) -> Res<()> + Send + Sync>;

#[derive(Default)]
pub(super) struct Launches {
    pending: HashMap<PathBuf, (u64, Instant)>,
    serial: u64,
    capture: Option<OpenFile>,
}

const PENDING_AFTER: Duration = Duration::from_millis(450);

impl Launches {
    fn begin(&mut self, path: &Path, now: Instant) -> Option<u64> {
        if self.pending.contains_key(path) {
            return None;
        }
        self.serial = self.serial.wrapping_add(1);
        self.pending.insert(path.to_owned(), (self.serial, now));
        Some(self.serial)
    }

    fn matches(&self, path: &Path, serial: u64) -> bool {
        self.pending
            .get(path)
            .is_some_and(|entry| entry.0 == serial)
    }

    fn finish(&mut self, path: &Path, serial: u64) -> bool {
        self.matches(path, serial) && self.pending.remove(path).is_some()
    }

    fn slow(&self, path: &Path, now: Instant) -> bool {
        self.pending
            .get(path)
            .is_some_and(|entry| now.saturating_duration_since(entry.1) >= PENDING_AFTER)
    }
}

impl AppController {
    /// Allow the isolated native capture sweep to measure a shell request
    /// and exercise a slow provider without changing any file associations.
    #[doc(hidden)]
    pub fn set_capture_launcher(&mut self, open: Option<OpenFile>) {
        if self.paths().is_test_mode {
            self.rt.launches.capture = open;
        }
    }

    pub fn launch_pending(&self, path: &Path) -> bool {
        self.rt.launches.slow(path, Instant::now())
    }

    pub fn launch_item(&mut self, path: &Path, cx: &mut Context<Self>) -> Res<()> {
        let ext = path_ext(path);
        if ext.eq_ignore_ascii_case("tucknote") {
            self.open_note(path.to_owned());
            return Ok(());
        }
        if ext.eq_ignore_ascii_case("tucktodo") {
            self.open_todo(path.to_owned());
            return Ok(());
        }
        let Some(serial) = self.rt.launches.begin(path, Instant::now()) else {
            return Ok(());
        };
        // Use a fresh thread: launch_with_shell initializes it as COM STA, and owns
        // the shortcut's working-directory rules. No GPUI objects cross this boundary.
        let (tx, rx) = async_channel::bounded(1);
        let target = path.to_owned();
        let capture = self.rt.launches.capture.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("tuckdesk-shell".into())
            .spawn(move || {
                let result = match capture {
                    Some(open) => open(&target),
                    None => launch_with_shell(&target, None)
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                };
                let _ = tx.try_send(result);
            })
        {
            self.rt.launches.finish(path, serial);
            return Err(self.record_err(e, cx));
        }
        let timer_path = path.to_owned();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PENDING_AFTER).await;
            let _ = this.update(cx, |ctrl, cx| {
                if ctrl.rt.launches.matches(&timer_path, serial) {
                    cx.emit(Ev::LaunchStatusChanged(timer_path));
                    cx.notify();
                }
            });
        })
        .detach();
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |ctrl, cx| {
                if !ctrl.rt.launches.finish(&path, serial) {
                    return;
                }
                if let Err(message) = result {
                    let reason = ctrl.record_err(message, cx);
                    cx.emit(Ev::LaunchFailed(path.clone(), reason));
                }
                cx.emit(Ev::LaunchStatusChanged(path));
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_shell_feedback_cannot_leak_to_a_retry() {
        let mut busy = Launches::default();
        let path = Path::new("proposal.pdf");
        let t = Instant::now();
        let id = busy.begin(path, t).unwrap();
        assert!(busy.begin(path, t).is_none());
        assert!(!busy.slow(path, t + Duration::from_millis(440)));
        assert!(busy.slow(path, t + Duration::from_millis(460)));
        assert!(busy.finish(path, id));
        let retry = busy.begin(path, t + Duration::from_secs(1)).unwrap();
        assert!(!busy.finish(path, id));
        assert!(!busy.slow(path, t + Duration::from_secs(1)));
        assert!(busy.finish(path, retry));
    }
}
