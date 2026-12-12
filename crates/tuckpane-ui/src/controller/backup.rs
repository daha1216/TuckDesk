use super::*;
use tuckpane_core::models::backup::{self as points, Kind as BackupKind};

impl AppController {
    pub fn backup_busy(&self) -> bool {
        self.rt.backup_busy
    }

    fn prepare_backup(&mut self) -> Res<()> {
        self.ensure_writable()?;
        self.flush_state_blocking()?;
        if !self.paths.state_path().is_file() {
            err_str(self.state_store.save(&self.state))?;
        }
        Ok(())
    }

    pub(super) fn recovery_point(&mut self, kind: BackupKind) -> Res<PathBuf> {
        self.prepare_backup()?;
        err_str(points::create(&self.paths, &self.state, kind))?
            .ok_or_else(|| "No recovery point".to_string())
    }

    pub fn start_daily_backup(&mut self, cx: &mut Context<Self>) {
        if !self.paths.state_path().is_file()
            || self.is_interaction_busy()
            || self.is_state_write_protected()
        {
            return;
        }
        self.start_backup(BackupKind::Daily, cx);
    }

    pub fn start_backup(&mut self, kind: BackupKind, cx: &mut Context<Self>) {
        if self.rt.backup_busy {
            return;
        }
        if let Err(e) = self.prepare_backup() {
            self.set_toast(e, cx);
            return;
        }
        self.rt.backup_busy = true;
        let (paths, state) = (self.paths.clone(), self.state.clone());
        cx.emit(Ev::UpdateStateChanged);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { points::create(&paths, &state, kind) })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.rt.backup_busy = false;
                match result {
                    Ok(Some(dir)) if kind != BackupKind::Daily => {
                        ctrl.rt.update_state.backup_path = Some(dir.clone());
                        let msg = ctrl.i18n.format("UpdateBackupLocation", &[&path_str(&dir)]);
                        ctrl.set_toast(msg, cx);
                        let _ = ctrl.reveal_in_explorer(&dir, cx);
                    }
                    Err(e) if kind == BackupKind::Daily => {
                        tracing::warn!(error=%e,"daily backup deferred")
                    }
                    Err(e) => {
                        let reason = ctrl.record_err(e, cx);
                        ctrl.set_toast(reason, cx);
                    }
                    _ => {}
                }
                cx.emit(Ev::UpdateStateChanged);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn restore_backup(&mut self, plan: points::RestorePlan, cx: &mut Context<Self>) -> Res<()> {
        if self.rt.backup_busy || self.is_interaction_busy() || self.rt.update_state.downloading {
            return Err(self.i18n.get("UpdateFailed").to_string());
        }
        let changed = crate::console::tr(
            self.language(),
            "抽屉位置已更改，请重新预览备份。",
            "Drawer paths changed. Preview the backup again.",
            "保存先が変わりました。再度プレビューしてください。",
        );
        if !plan.compatible(&self.state) {
            return Err(changed.into());
        }
        let bp = self.recovery_point(BackupKind::BeforeRestore)?;
        self.rt.update_state.backup_path = Some(bp);
        self.rt.backup_busy = true;
        cx.emit(Ev::UpdateStateChanged);
        cx.spawn(async move |this, cx| {
            let (plan, restored) = cx
                .background_executor()
                .spawn(async move {
                    let result = plan.restore_missing();
                    (plan, result)
                })
                .await;
            let _ = this.update(cx, |ctrl, cx| {
                ctrl.rt.backup_busy = false;
                let apply = || -> Res<String> {
                    let count = err_str(restored)?;
                    let skipped = plan.planned_files() - count + plan.conflicts.len();
                    ctrl.ensure_writable()?;
                    if !plan.compatible(&ctrl.state) {
                        return Err(changed.into());
                    }
                    let mut previous = plan.state;
                    points::retain_current(&mut previous, &ctrl.state);
                    ctrl.state_writer.enqueue(previous);
                    ctrl.flush_state_blocking()?;
                    ctrl.reload_state_and_unlock(cx)?;
                    if plan.full {
                        ctrl.reminders = tuckpane_core::models::reminders::TodoReminders::open(
                            &ctrl.paths.local_root,
                        )
                        .map_err(|e| e.to_string());
                        cx.emit(Ev::RemindersChanged);
                    }
                    let lang = ctrl.language();
                    Ok(format!(
                        "{} · {} {count} · {} {skipped}",
                        crate::console::tr(
                            lang,
                            "配置已恢复",
                            "Settings restored",
                            "設定を復元しました"
                        ),
                        crate::console::tr(lang, "补回文件", "Files restored", "復元ファイル"),
                        crate::console::tr(lang, "保留冲突项", "Conflicts kept", "競合を保持")
                    ))
                };
                let message = apply().unwrap_or_else(|e| e);
                ctrl.set_toast(message, cx);
                cx.emit(Ev::UpdateStateChanged);
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}
