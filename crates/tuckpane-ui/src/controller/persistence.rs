//! The writer can merge consecutive edits. A delayed completion can acknowledge
//! the latest snapshot only if it still has the exact revision we submitted.
use super::*;

#[derive(Default)]
pub(super) struct SaveStatus {
    revision: u64,
    error: Option<String>,
}

impl AppController {
    pub fn observe_writes(&self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::bounded(1);
        self.state_writer.on_completion(move || {
            let _ = tx.try_send(());
        });
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this
                    .update(cx, |ctrl, cx| ctrl.refresh_save_result(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn save_error(&self) -> Option<&str> {
        self.rt.saves.error.as_deref()
    }

    pub fn retry_save(&mut self, cx: &mut Context<Self>) {
        if self.state_write_protected || self.rt.creation.is_some() || self.save_error().is_none() {
            return;
        }
        self.rt.saves.revision = self.state_writer.enqueue_tracked(self.state.clone(), true);
        cx.notify();
    }

    pub(super) fn enqueue_state(&mut self) {
        if let Some(job) = self.rt.creation.as_mut() {
            job.dirty = true;
            return;
        }
        self.rt.saves.revision = self.state_writer.enqueue_tracked(self.state.clone(), false);
    }

    pub(super) fn refresh_save_result(&mut self, cx: &mut Context<Self>) {
        if self.rt.creation.is_some() {
            return;
        }
        let Some((revision, error)) = self.state_writer.latest_completion() else {
            return;
        };
        if self.rt.saves.revision != revision || self.rt.saves.error == error {
            return;
        }
        if let Some(reason) = &error {
            tracing::warn!(error=%reason,"settings not saved");
        }
        self.rt.saves.error = error;
        cx.emit(Ev::SaveStatusChanged);
        cx.notify();
    }

    pub(super) fn published_state(&mut self, cx: &mut Context<Self>) {
        self.rt.saves.revision = 0;
        if self.rt.saves.error.take().is_some() {
            cx.emit(Ev::SaveStatusChanged);
            cx.notify();
        }
    }
}
