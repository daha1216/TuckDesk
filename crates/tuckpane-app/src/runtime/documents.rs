//! The file is read once on a worker. Placement and editor contents always
//! come from the same version, even if an external program updates the file.
mod book;
use super::*;
pub(super) use book::WindowBook;
use productivity::DocumentWindowState;
use tuckpane_core::documents::{
    DocumentError, DocumentStore, PortableNoteDocument, PortableNotePlacement, PortableTodoDocument,
};
use tuckpane_win32::organized_file::FileIdentity;
enum Loaded {
    Note(Result<PortableNoteDocument, DocumentError>),
    Todo(Result<PortableTodoDocument, DocumentError>),
}

struct Opening {
    path: PathBuf,
    slot: usize,
    placement: Option<PortableNotePlacement>,
    state: Option<DocumentWindowState>,
}

impl AppRuntime {
    pub(super) fn restore_interrupted_documents(&mut self, cx: &mut Cx<'_>) {
        if self.fixture.is_some()
            || self.shot_dir.is_some()
            || self.c.read(cx).is_state_write_protected()
        {
            return;
        }
        let pending = self.window_book.take_interrupted();
        self.queue_layout_write(cx);
        for (slot, path, stamp) in pending {
            let roots = self.c.read(cx).paths();
            if roots.is_test_mode
                && !path.starts_with(&roots.user_root)
                && !path.starts_with(&roots.local_root)
            {
                continue;
            }
            self.load_document(slot, path, Some(stamp), cx);
        }
    }

    fn snapshot_layout(&mut self, cx: &App) {
        let mut live = HashSet::new();
        for (doc, hwnd) in self.w.docs.iter().flat_map(|m| m.values()) {
            let (Some(hwnd), Some((path, state))) = (*hwnd, doc.window_state(cx)) else {
                continue;
            };
            live.insert(book::key(&path));
            let (Ok(bounds), Ok(display)) = (get_window_bounds(hwnd), display_from_window(hwnd))
            else {
                continue;
            };
            let work = display.work_area;
            if bounds.is_empty() || bounds.intersect(work).is_none() {
                continue;
            }
            let sc = display.scale_factor().max(1.);
            let placement = PortableNotePlacement {
                monitor_device: display.device_name,
                x_dip: f64::from(bounds.left - work.left) / sc,
                y_dip: f64::from(bounds.top - work.top) / sc,
                width_dip: f64::from(bounds.width()) / sc,
                height_dip: state
                    .unfolded_height
                    .map_or_else(|| f64::from(bounds.height()) / sc, f64::from),
            };
            self.window_book.remember(book::Entry::new(
                &path,
                state.identity,
                placement,
                state.pin,
                state.locked,
                state.unfolded_height.is_some(),
            ));
        }
        self.window_book.close_missing(&live);
    }
    fn queue_layout_write(&mut self, cx: &mut Cx<'_>) {
        if let Some(update) = self.window_book.pending() {
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = update.write() {
                        warn!(error=%e,"document window layout not saved");
                    }
                })
                .detach();
        }
    }
    fn checkpoint_layout(&mut self, cx: &mut Cx<'_>) {
        if self.stop.load(Ordering::Acquire) || self.c.read(cx).is_state_write_protected() {
            return;
        }
        self.snapshot_layout(cx);
        self.queue_layout_write(cx);
    }
    fn bounds_changed(&mut self, cx: &mut Cx<'_>) {
        self.bg.document_timer = Some(cx.spawn(async move |this, cx| {
            sleep_ms(220, cx).await;
            let _ = this.update(cx, |rt, cx| rt.checkpoint_layout(cx));
        }));
    }
    pub(super) fn finish_document_layout(&mut self, cx: &mut Cx<'_>) {
        self.bg.document_timer = None;
        if self.c.read(cx).is_state_write_protected() {
            return;
        }
        self.snapshot_layout(cx);
        self.window_book.close_all();
        if let Some(update) = self.window_book.pending()
            && let Err(e) = update.write()
        {
            warn!(error=%e,"document window layout not saved on exit");
        }
    }
    fn forget_document(&mut self, slot: usize, handle: AnyWindowHandle, cx: &mut Cx<'_>) {
        if self.w.docs[slot].remove(&handle).is_some() {
            self.checkpoint_layout(cx);
        }
    }

    fn activate_existing(&mut self, slot: usize, key: &str, cx: &mut Cx<'_>) -> bool {
        let mut existing = None;
        self.w.docs[slot].retain(|&handle, (doc, hwnd)| {
            let Some(current) = doc.key(cx) else {
                return false;
            };
            if current == key {
                existing = Some((handle, *hwnd));
            }
            true
        });
        if let Some((handle, hwnd)) = existing {
            if focus_window(hwnd, handle, cx)
                || handle.update(cx, |_, w, _| w.activate_window()).is_ok()
            {
                return true;
            }
            self.w.docs[slot].remove(&handle);
        }
        false
    }
    pub(super) fn open_doc(&mut self, slot: usize, path: PathBuf, cx: &mut Cx<'_>) {
        self.load_document(slot, path, None, cx);
    }
    fn load_document(
        &mut self,
        slot: usize,
        path: PathBuf,
        expected: Option<FileIdentity>,
        cx: &mut Cx<'_>,
    ) {
        let key = norm_key(&path);
        if self.activate_existing(slot, &key, cx) || !self.w.opening_docs.insert(key.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let (path, outcome) = cx
                .background_executor()
                .spawn(async move {
                    let before = FileIdentity::read(&path).ok();
                    if expected.is_some() && expected != before {
                        return (path, None);
                    }
                    let data = if slot == 1 {
                        Loaded::Todo(DocumentStore::load_todo(&path))
                    } else {
                        Loaded::Note(DocumentStore::load_note(&path))
                    };
                    let after = FileIdentity::read(&path).ok();
                    if expected.is_some()
                        && (after != expected
                            || matches!(&data, Loaded::Note(Err(_)) | Loaded::Todo(Err(_))))
                    {
                        return (path, None);
                    }
                    (
                        path,
                        Some((data, after.filter(|stamp| Some(*stamp) == before))),
                    )
                })
                .await;
            let _ = this.update(cx, |rt, cx| {
                if rt.stop.load(Ordering::Acquire) || rt.activate_existing(slot, &key, cx) {
                    rt.w.opening_docs.remove(&key);
                    return;
                }
                let Some((file, identity)) = outcome else {
                    rt.w.opening_docs.remove(&key);
                    return;
                };
                let prefs = rt.window_book.preferences(&path, identity);
                let state = identity.map(|identity| DocumentWindowState {
                    identity,
                    pin: prefs.and_then(|p| p.pin),
                    locked: prefs.is_some_and(|p| p.locked),
                    unfolded_height: prefs
                        .filter(|p| p.folded)
                        .map(|p| p.placement.height_dip as f32),
                });
                let placement = prefs.map(|p| p.placement.clone()).or_else(|| match &file {
                    Loaded::Todo(doc) => doc.as_ref().ok().and_then(|d| d.placement.clone()),
                    Loaded::Note(doc) => doc.as_ref().ok().and_then(|d| d.placement.clone()),
                });
                let opening = Opening {
                    slot,
                    path,
                    placement,
                    state,
                };
                match file {
                    Loaded::Todo(data) => {
                        rt.open_document_window(
                            opening,
                            move |ctrl, path, w, cx| {
                                TodoWindowView::from_loaded(ctrl, path, data, w, cx)
                            },
                            cx,
                        );
                    }
                    Loaded::Note(data) => {
                        rt.open_document_window(
                            opening,
                            move |ctrl, path, w, cx| {
                                NoteWindowView::from_loaded(ctrl, path, data, w, cx)
                            },
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn open_document_window<V: productivity::DesktopDocument, F>(
        &mut self,
        opening: Opening,
        make: F,
        cx: &mut Cx<'_>,
    ) where
        F: FnOnce(Entity<Ctrl>, PathBuf, &mut Window, &mut Context<V>) -> V + 'static,
    {
        let Opening {
            slot,
            path,
            placement,
            state,
        } = opening;
        let key = norm_key(&path);
        let (min_h, def_h, dx) = pick(slot == 1, (340., 380., 220.), (220., 320., -220.));
        let restored = placement.as_ref().and_then(|p| {
            let ds = enumerate_displays().ok()?;
            let display = pick_win_display(&ds, |d| {
                d.device_name.eq_ignore_ascii_case(&p.monitor_device)
            })?;
            Some((restore_document_rect(p, display), display.clone()))
        });
        let initial = restored.as_ref().map_or_else(
            || centered_dip(360., def_h, dx, 40.),
            |(r, display)| dip_bounds(*r, display.scale_factor().max(1.), 280., min_h),
        );
        let (top, bd_ok) = (
            self.c.read(cx).settings().note_always_on_top,
            supports_system_backdrop(),
        );
        let bg = pick(bd_ok, WinBg::Blurred, WinBg::Transparent);
        let mut opts = win_opts(initial, WindowKind::Normal, bg, true, true);
        if let Some((_, display)) = &restored {
            select_display(&mut opts, display);
        }
        opts.window_min_size = Some(size(
            px(280.0),
            px(tuckpane_ui::productivity::DOC_TITLE_HEIGHT),
        ));
        let build = move |win: &mut Window, wc: WinCtx, cx: &mut App| {
            let _ = wc.hwnd.map(|h| apply_acrylic(h, wc.dark, bd_ok, top));
            if let (Some(h), Some((rect, _))) = (wc.hwnd, restored)
                && set_window_bounds(h, rect).is_ok()
            {
                win.bounds_changed(cx);
            }
            let weak = wc.weak.clone();
            let closed = weak.clone();
            let handle = win.window_handle();
            let view = cx.new(|cx| {
                let mut editor = make(wc.ctrl, path, win, cx);
                if let Some(state) = state {
                    editor.restore_window(state, win, cx);
                }
                cx.observe_window_bounds(win, move |_, _, cx| {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |rt, cx| rt.bounds_changed(cx));
                    });
                })
                .detach();
                cx.on_release(move |_, cx| {
                    cx.defer(move |cx| {
                        let _ = closed.update(cx, |rt, cx| rt.forget_document(slot, handle, cx));
                    });
                })
                .detach();
                editor
            });
            let editor = view.downgrade();
            on_close(win, wc.weak, cx, move |rt, win, cx| {
                if !editor.prepare_close(win, cx) {
                    return false;
                }
                rt.snapshot_layout(cx);
                rt.forget_document(slot, win.window_handle(), cx);
                true
            });
            view
        };
        self.open_win_opt(true, opts, cx, build, move |rt, res, cx| {
            rt.w.opening_docs.remove(&key);
            if let Some((vw, _)) = res {
                let mut prior = (
                    vw.1.read(cx).path().to_path_buf(),
                    vw.1.read(cx).window_state(),
                );
                cx.observe(&vw.1, move |rt, editor, cx| {
                    let editor = editor.read(cx);
                    if prior.0 != editor.path() || prior.1 != editor.window_state() {
                        prior = (editor.path().to_owned(), editor.window_state());
                        rt.checkpoint_layout(cx);
                    }
                })
                .detach();
                rt.w.docs[slot].insert(vw.0, (Box::new(vw.1.downgrade()), vw.2));
                rt.checkpoint_layout(cx);
            } else {
                rt.upd(cx, |c, cx| {
                    let error = match c.language() {
                        AppLanguage::ChineseSimplified => "无法打开文档窗口",
                        AppLanguage::Japanese => "ドキュメントのウィンドウを開けません",
                        _ => "Unable to open the document window",
                    };
                    c.set_toast(error, cx);
                });
            }
        });
    }
}

fn restore_document_rect(p: &PortableNotePlacement, display: &WDisp) -> Phys {
    let scale = display.scale_factor().max(1.);
    let area = display.work_area;
    let physical = |dip: f64| (dip * scale).round() as i32;
    let width = physical(p.width_dip).min(area.width());
    let height = physical(p.height_dip).min(area.height());
    let x = physical(p.x_dip).clamp(0, area.width().saturating_sub(width).max(0));
    let y = physical(p.y_dip).clamp(0, area.height().saturating_sub(height).max(0));
    Phys::from_xywh(area.left + x, area.top + y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_document_fits_a_left_hand_monitor_with_a_new_dpi() {
        let display = WDisp {
            hmonitor: 0,
            device_name: "test".into(),
            monitor_rect: Phys::from_xywh(-1920, 0, 1920, 1080),
            work_area: Phys::from_xywh(-1920, 0, 1920, 1030),
            dpi_x: 144,
            dpi_y: 144,
            is_primary: false,
        };
        let mut placement = PortableNotePlacement {
            width_dip: 360.,
            height_dip: 380.,
            x_dip: 20.,
            y_dip: 40.,
            ..Default::default()
        };
        assert_eq!(
            restore_document_rect(&placement, &display),
            Phys::from_xywh(-1890, 60, 540, 570)
        );
        placement.x_dip = f64::MAX;
        placement.y_dip = -f64::MAX;
        assert_eq!(
            restore_document_rect(&placement, &display),
            Phys::from_xywh(-540, 0, 540, 570)
        );
    }
}
