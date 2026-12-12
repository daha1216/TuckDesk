use super::*;
use chrono::{DateTime, Duration, Local};

impl TodoWindowView {
    pub(super) fn change_reminder(
        &mut self,
        id: Uuid,
        due: Option<DateTime<Utc>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(task) = self.document.tasks.iter().find(|t| t.id == id) else {
            return false;
        };
        let result = self.shell.controller.update(cx, |ctrl, cx| {
            ctrl.set_reminder(&self.shell.path, task, due, cx)
        });
        self.context_menu_task_id = None;
        cx.notify();
        if let Err(error) = result {
            let label = lstr(
                self.shell.i18n(cx).language(),
                [
                    "无法保存提醒",
                    "リマインダーを保存できません",
                    "Reminder could not be saved",
                ],
            );
            self.shell.error_message = Some(format!("{label} · {error}"));
            return false;
        }
        true
    }

    pub(super) fn render_reminders(
        &self,
        id: Uuid,
        p: &ResolvedNotePalette,
        i18n: I18n,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = i18n.language();
        let due = self
            .shell
            .controller
            .read(cx)
            .reminder_for(&self.shell.path, id);
        let mut choices = row(4.0).w_full().flex_wrap();
        for (tag, label, choice) in [
            ("todo-10m", ["10 分钟后", "10 分後", "In 10 min"], 10),
            ("todo-1h", ["1 小时后", "1 時間後", "In 1 hour"], 60),
            (
                "todo-tomorrow",
                ["明早 9:00", "明日 9:00", "Tomorrow 9:00"],
                0,
            ),
        ] {
            let option = chip(
                fid(tag, id),
                IconName::Clock,
                lstr(lang, label).into(),
                [p.surface, p.border, p.text],
            )
            .on_click(stop_click(cx, move |v, _, cx| {
                let due = if choice == 0 {
                    Local::now()
                        .date_naive()
                        .succ_opt()
                        .and_then(|d| d.and_hms_opt(9, 0, 0))
                        .and_then(|t| t.and_local_timezone(Local).earliest())
                        .map(|t| t.with_timezone(&Utc))
                } else {
                    Some(Utc::now() + Duration::minutes(choice))
                };
                if let Some(due) = due {
                    v.change_reminder(id, Some(due), cx);
                }
            }));
            choices = choices.child(option);
        }
        let label = lstr(lang, ["提醒我", "リマインダー", "Remind me"]);
        let caption = due.map_or_else(
            || label.to_owned(),
            |t| {
                format!(
                    "{label} · {}",
                    t.with_timezone(&Local).format("%m-%d %H:%M")
                )
            },
        );
        let cancel = due.map(|_| {
            let label = lstr(lang, ["取消提醒", "解除", "Cancel reminder"]);
            chip(
                fid("todo-no-due", id),
                IconName::X,
                label.into(),
                [p.surface, p.border, p.muted],
            )
            .on_click(stop_click(cx, move |v, _, cx| {
                v.change_reminder(id, None, cx);
            }))
        });
        any(col(4.0)
            .w_full()
            .child(
                row(6.0)
                    .flex_wrap()
                    .fg_sz(11.5, p.accent)
                    .child(caption)
                    .opt_child(cancel),
            )
            .child(choices))
    }
}
