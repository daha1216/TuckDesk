//! Match the window owner at handoff time. Editors can rename their file while
//! open. Do not let a later autosave recreate the old file after a drag.
use super::*;
use tuckpane_core::engine::DropValidator;

impl AppRuntime {
    pub(super) fn begin_file_drag(&self, id: Uuid, paths: Vec<PathBuf>, cx: &mut Cx<'_>) {
        let Some(entry) = self.w.orgs.get(&id) else {
            return;
        };
        let view = entry.win.1.downgrade();
        let open: Vec<_> = self
            .w
            .docs
            .iter()
            .flat_map(|set| set.values())
            .filter_map(|(doc, _)| doc.key(cx))
            .map(PathBuf::from)
            .collect();
        let movable = self.c.read(cx).can_drag_move(id, &paths)
            && !paths.iter().any(|path| {
                if DropValidator::is_executable_extension(path) {
                    return true;
                }
                let key = norm_key(path);
                open.iter().any(|doc| doc.starts_with(&key))
            });
        let result = entry
            .win
            .2
            .ok_or_else(|| "window unavailable".to_owned())
            .and_then(|h| {
                queue_file_drag(h, id.as_u128(), movable, paths).map_err(|e| e.to_string())
            });
        cx.spawn(async move |this, cx| {
            let outcome = match result {
                Ok(rx) => rx.recv().await.unwrap_or(Ok(DropEffect::None)),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |rt, cx| {
                if matches!(outcome, Ok(DropEffect::Move)) {
                    rt.upd(cx, |c, cx| c.refresh_organizer_items(id, cx));
                }
                let _ = view.update(cx, |v, cx| v.file_drag_ended(id, outcome.err(), cx));
            });
        })
        .detach();
    }
}
