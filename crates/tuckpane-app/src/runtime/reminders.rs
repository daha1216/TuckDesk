//! At most one wake-up while reminders exist. Closing an editor does not cancel it.
use super::*;
use chrono::Utc;

impl AppRuntime {
    pub(super) fn arm_reminders(&mut self, cx: &mut Cx<'_>) {
        self.bg.reminder_timer = None;
        if self.fixture.is_some() || self.shot_dir.is_some() || self.c.read(cx).paths().is_test_mode
        {
            return;
        }
        if self.c.read(cx).next_reminder().is_none() {
            return;
        }
        self.bg.reminder_timer = Some(cx.spawn(async move |this, cx| {
            while let Some(due) = this
                .update(cx, |rt, cx| rt.c.read(cx).next_reminder())
                .ok()
                .flatten()
            {
                // Revisit wall-clock deadlines after sleep or clock adjustments.
                let delay = (due - Utc::now())
                    .to_std()
                    .unwrap_or_default()
                    .clamp(Duration::from_secs(1), Duration::from_secs(60));
                cx.background_executor().timer(delay).await;
                if Utc::now() < due {
                    continue;
                }
                let sent = this.update(cx, |rt, cx| {
                    let Some(tray) = rt.bg.tray.as_ref() else {
                        return false;
                    };
                    let title = match rt.c.read(cx).language() {
                        AppLanguage::ChineseSimplified => "TuckDesk · 待办提醒",
                        AppLanguage::Japanese => "TuckDesk · リマインダー",
                        AppLanguage::English => "TuckDesk · Reminder",
                    };
                    rt.c.update(cx, |ctrl, cx| {
                        ctrl.deliver_reminder(|text| tray.notify(title, text), cx)
                    })
                });
                match sent {
                    // Delivery emits RemindersChanged and arms the next timer.
                    Ok(true) | Err(_) => break,
                    Ok(false) => {
                        cx.background_executor()
                            .timer(Duration::from_secs(30))
                            .await
                    }
                }
            }
        }));
    }
}
