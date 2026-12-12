//! Station input is independent of the organizer's ordinary on-disk folder.
use super::*;
use gpui_kit::{ClipboardEntry, Image, ImageFormat};
use std::io::{Cursor, Write};
use tuckpane_core::models::{StationContent as Content, StationEntry as Entry};

fn save_screenshot(path: &Path, source: &[u8]) -> Res<()> {
    let mut png = Cursor::new(Vec::new());
    let bytes = if source.starts_with(b"\x89PNG\r\n\x1a\n") {
        source
    } else {
        let image = err_str(image::load_from_memory(source))?;
        err_str(image.write_to(&mut png, image::ImageFormat::Png))?;
        png.get_ref()
    };
    if let Some(parent) = path.parent() {
        err_str(fs::create_dir_all(parent))?;
    }
    let mut file = err_str(fs::File::create_new(path))?;
    if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

impl AppController {
    pub(crate) fn file_moved(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        self.remap_todo_reminders(old, new, cx);
        cx.emit(AppEvent::FileMoved(old.to_path_buf(), new.to_path_buf()));
        if !self.is_state_write_protected() && self.state.remap_references(old, new) {
            self.enqueue_state();
            cx.emit(AppEvent::StationReferencesChanged);
            cx.notify();
        }
    }

    pub(crate) fn is_station(&self, id: Uuid) -> bool {
        self.organizer(id)
            .is_some_and(|o| o.placement_mode == Pm::Station)
    }

    fn stage_entries(
        &mut self,
        id: Uuid,
        entries: Vec<Entry>,
        cx: &mut Context<Self>,
    ) -> Res<usize> {
        self.ensure_writable()?;
        if !self.is_station(id) || entries.is_empty() {
            return Ok(0);
        }
        let mut added = 0;
        self.mutate_state(cx, |state| added = state.stage_content(id, entries));
        Ok(added)
    }

    pub(super) fn report_staged(&self, id: Uuid, count: usize, cx: &mut Context<Self>) {
        if count > 0 {
            let label = crate::console::tr(self.language(), "已暂存", "Staged", "一時保存済み");
            cx.emit(Ev::OrganizerMessage(id, format!("{label} · {count}")));
        }
    }

    pub(super) fn stage_references(
        &mut self,
        id: Uuid,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Res<usize> {
        let items = paths
            .iter()
            .map(|path| Entry {
                id: Uuid::new_v4(),
                content: Content::Reference(path.clone()),
            })
            .collect();
        self.stage_entries(id, items, cx)
    }

    pub(crate) fn stage_text(
        &mut self,
        id: Uuid,
        text: String,
        cx: &mut Context<Self>,
    ) -> Res<usize> {
        self.stage_entries(
            id,
            vec![Entry {
                id: Uuid::new_v4(),
                content: Content::Text(text),
            }],
            cx,
        )
    }

    pub(super) fn paste_into_station(&mut self, id: Uuid, cx: &mut Context<Self>) -> Res<usize> {
        self.ensure_writable()?;
        if self.paths.is_test_mode {
            return Ok(0);
        }
        if let Some(files) = err_str(get_clipboard_files())? {
            return self.stage_references(id, &files.paths, cx);
        }
        let Some(item) = cx.read_from_clipboard() else {
            return Ok(0);
        };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    return self.stage_references(id, paths.paths(), cx);
                }
                ClipboardEntry::Image(image) => {
                    let entry_id = Uuid::new_v4();
                    let path = self.paths.station_screenshot_path(entry_id);
                    let image = image.clone();
                    cx.spawn(async move |this, cx| {
                        let output = path.clone();
                        let result = cx
                            .background_executor()
                            .spawn(async move { save_screenshot(&output, image.bytes()) })
                            .await;
                        let saved = result.is_ok();
                        let inserted = this
                            .update(cx, |c, cx| {
                                let result = result.and_then(|()| {
                                    c.stage_entries(
                                        id,
                                        vec![Entry {
                                            id: entry_id,
                                            content: Content::Screenshot,
                                        }],
                                        cx,
                                    )
                                });
                                match result {
                                    Ok(n) => n > 0,
                                    Err(reason) => {
                                        c.set_toast(reason, cx);
                                        false
                                    }
                                }
                            })
                            .unwrap_or(false);
                        if saved && !inserted {
                            let _ = fs::remove_file(path);
                        }
                    })
                    .detach();
                    return Ok(0);
                }
                _ => {}
            }
        }
        self.stage_text(id, item.text().unwrap_or_default(), cx)
    }

    pub(crate) fn remove_from_station(
        &mut self,
        id: Uuid,
        entry: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        self.ensure_writable()?;
        self.mutate_state(cx, |state| state.remove_staged(id, entry));
        Ok(())
    }

    pub(crate) fn use_station_item(
        &mut self,
        id: Uuid,
        entry: Uuid,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Res<()> {
        let Some(item) = self.state.station_items(id).iter().find(|i| i.id == entry) else {
            return Ok(());
        };
        if self.paths.is_test_mode {
            return Ok(());
        }
        let path = match &item.content {
            Content::Text(text) => {
                if open && let Some(link) = item.content.web_link() {
                    cx.open_url(link);
                } else {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
                return Ok(());
            }
            Content::Reference(path) => path.clone(),
            Content::Screenshot if !open => {
                let bytes = err_str(fs::read(self.paths.station_screenshot_path(entry)))?;
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
                    ImageFormat::Png,
                    bytes,
                )));
                return Ok(());
            }
            Content::Screenshot => self.paths.station_screenshot_path(entry),
        };
        if !path.is_absolute() || !path.exists() {
            return Err(self.i18n.get("MissingStorageMessage").to_owned());
        }
        if open {
            self.launch_item(&path, cx)
        } else {
            self.copy_or_cut_items(&[path], false, cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screenshot_uses_an_exclusive_png_file() {
        let root = std::env::temp_dir().join(format!("td-screenshot-{}", Uuid::new_v4()));
        let path = root.join("shot.png");
        let mut sample = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 3)
            .write_to(&mut sample, image::ImageFormat::Bmp)
            .unwrap();
        save_screenshot(&path, sample.get_ref()).unwrap();
        assert!(save_screenshot(&path, sample.get_ref()).is_err());
        assert_eq!(image::image_dimensions(&path).unwrap(), (4, 3));
        assert!(fs::read(&path).unwrap().starts_with(b"\x89PNG"));
        fs::remove_file(&path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
