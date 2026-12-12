use super::*;
use tuckpane_core::documents::PortableTodoTask;

impl AppController {
    pub fn next_reminder(&self) -> Option<DateTime<Utc>> {
        self.reminders.as_ref().ok()?.next_due()
    }

    pub(crate) fn reminder_for(&self, path: &Path, task: Uuid) -> Option<DateTime<Utc>> {
        self.reminders.as_ref().ok()?.due(path, task)
    }

    pub(crate) fn remap_todo_reminders(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        let Ok(book) = self.reminders.as_mut() else {
            return;
        };
        match book.remap(old, new) {
            Ok(true) => {
                cx.emit(AppEvent::RemindersChanged);
                cx.notify();
            }
            Ok(false) => (),
            Err(e) => tracing::warn!(error=%e,"task reminder migration deferred"),
        }
    }

    pub(crate) fn set_reminder(
        &mut self,
        path: &Path,
        task: &PortableTodoTask,
        due: Option<DateTime<Utc>>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let book = self.reminders.as_mut().map_err(|e| e.clone())?;
        if book.set(path, task, due).map_err(|e| e.to_string())? {
            cx.emit(AppEvent::RemindersChanged);
            cx.notify();
        }
        Ok(())
    }

    pub fn deliver_reminder(
        &mut self,
        send: impl FnOnce(&str) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ok(book) = self.reminders.as_mut() else {
            return false;
        };
        match book.deliver(Utc::now(), send) {
            Ok(true) => {
                cx.emit(AppEvent::RemindersChanged);
                cx.notify();
                true
            }
            Ok(false) => false,
            Err(err) => {
                tracing::warn!(error = %err, "reminder delivery deferred");
                false
            }
        }
    }

    pub(crate) fn update_todo_preview(
        &mut self,
        path: &Path,
        doc: &PortableTodoDocument,
        cx: &mut Context<Self>,
    ) {
        let key = path_str(path).to_ascii_lowercase();
        if let Some(entry) = self.rt.entry_meta_cache.get_mut(&key) {
            let meta = DocPreviewMeta {
                palette: doc.theme,
                todo_done: doc.tasks.iter().filter(|t| t.done).count(),
                todo_total: doc.tasks.len(),
                has_content: !doc.tasks.is_empty(),
            };
            if entry.3.as_ref() != Some(&meta) {
                entry.3 = Some(meta);
                cx.emit(AppEvent::IconLoaded(key));
                cx.notify();
            }
        }
        if let Ok(book) = self.reminders.as_mut() {
            match book.reconcile(path, &doc.tasks) {
                Ok(true) => cx.emit(AppEvent::RemindersChanged),
                Ok(false) => (),
                Err(e) => tracing::warn!(error = %e, "failed to update task reminders"),
            }
        }
    }
}
