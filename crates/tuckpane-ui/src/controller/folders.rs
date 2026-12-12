//! The foreground owns the queue and immutable snapshots. Directory traversal,
//! file metadata, document parsing and logical ordering run on worker threads.
use super::*;
use std::collections::VecDeque;

const PARALLEL_SCANS: usize = 2;

#[derive(Default)]
pub(super) struct ScanQueue {
    waiting: VecDeque<Uuid>,
    running: HashMap<Uuid, bool>,
}
impl ScanQueue {
    fn request(&mut self, id: Uuid) {
        if let Some(valid) = self.running.get_mut(&id) {
            *valid = false;
        }
        if !self.waiting.contains(&id) {
            self.waiting.push_back(id);
        }
    }
    fn next(&mut self) -> Option<Uuid> {
        if self.running.len() >= PARALLEL_SCANS {
            return None;
        }
        let position = self
            .waiting
            .iter()
            .position(|id| !self.running.contains_key(id))?;
        let id = self.waiting.remove(position)?;
        self.running.insert(id, true);
        Some(id)
    }
    fn finish(&mut self, id: Uuid) -> bool {
        self.running.remove(&id).unwrap_or(false)
    }
    pub(super) fn forget(&mut self, id: Uuid) {
        self.waiting.retain(|q| *q != id);
        if let Some(valid) = self.running.get_mut(&id) {
            *valid = false;
        }
    }
    pub(super) fn order_changed(&mut self, id: Uuid) {
        if self.running.contains_key(&id) {
            self.request(id);
        }
    }
}

type Entries = Arc<HashMap<String, Arc<CachedMeta>>>;

/// A complete directory replaces its previous map in one operation. Edits
/// made in a live todo window stay visible until the on-disk fingerprint changes.
#[derive(Default)]
pub(super) struct FileMetadata {
    folders: HashMap<Uuid, Entries>,
    edits: HashMap<String, CachedMeta>,
}
impl FileMetadata {
    pub(super) fn get(&self, key: &str) -> Option<&CachedMeta> {
        self.edits.get(key).or_else(|| {
            self.folders
                .values()
                .find_map(|map| map.get(key).map(Arc::as_ref))
        })
    }
    pub(super) fn get_mut(&mut self, key: &str) -> Option<&mut CachedMeta> {
        if !self.edits.contains_key(key) {
            let item = self.get(key)?.clone();
            self.edits.insert(key.to_owned(), item);
        }
        self.edits.get_mut(key)
    }
    pub(super) fn insert(&mut self, key: String, meta: CachedMeta) {
        self.edits.insert(key, meta);
    }
    pub(super) fn clear(&mut self) {
        self.folders.clear();
        self.edits.clear();
    }
    pub(super) fn forget(&mut self, id: Uuid) {
        if let Some(previous) = self.folders.remove(&id) {
            self.edits.retain(|key, _| !previous.contains_key(key));
        }
    }
    fn publish(&mut self, id: Uuid, entries: Entries) {
        let previous = self.folders.get(&id);
        self.edits.retain(|key, current| match entries.get(key) {
            Some(stored) => stored.0 == current.0 && stored.3 != current.3,
            None => previous.is_none_or(|p| !p.contains_key(key)),
        });
        self.folders.insert(id, entries);
    }
}

struct Scan {
    id: Uuid,
    directory: PathBuf,
    children: Vec<WidgetItem>,
    order: Vec<String>,
    previous: Option<Arc<[WidgetItem]>>,
    metadata: Entries,
}
struct Scanned {
    snapshot: OrganizerFolderSnapshot,
    metadata: Entries,
    #[cfg(test)]
    parsed: usize,
}

impl Scan {
    fn read(self) -> std::io::Result<Scanned> {
        let Self {
            id,
            directory,
            children: mut items,
            order,
            previous,
            metadata,
        } = self;
        let now = Local::now();
        let mut fresh = HashMap::with_capacity(metadata.len());
        #[cfg(test)]
        let mut parsed = 0;
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let directory_exists = entries.is_some();
        for entry in entries.into_iter().flatten() {
            let entry = entry?;
            let rel = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_organizer_entry(&rel) {
                continue;
            }
            let fm = entry.metadata().ok();
            let Some(kind) = classify_entry_kind(&rel, fm.as_ref()) else {
                continue;
            };
            let path = entry.path();
            let full_path = path_str(&path);
            let key = full_path.to_ascii_lowercase();
            let fp = meta_fingerprint(fm.as_ref(), kind);
            let item = metadata
                .get(&key)
                .filter(|v| fp.is_some() && v.0 == fp && v.1 == now.year())
                .cloned()
                .unwrap_or_else(|| {
                    let quick = build_file_quick_meta(&path, kind, fm.as_ref(), now);
                    #[cfg(test)]
                    if matches!(kind, Kind::PortableNote | Kind::Note | Kind::PortableTodo) {
                        parsed += 1;
                    }
                    Arc::new((fp, now.year(), quick, load_doc_preview_meta(&path, kind)))
                });
            fresh.insert(key, item);
            items.push(WidgetItem {
                name: display_name_for_item(&rel, kind),
                full_path,
                relative_name: rel,
                kind,
                note_id: None,
                organizer_id: None,
            });
        }
        AppController::apply_item_order(&mut items, &order);
        let items = previous
            .filter(|old| old.as_ref() == items.as_slice())
            .unwrap_or_else(|| items.into());
        Ok(Scanned {
            snapshot: OrganizerFolderSnapshot {
                organizer_id: id,
                directory,
                directory_exists,
                items,
                last_refreshed_utc: Utc::now(),
            },
            metadata: Arc::new(fresh),
            #[cfg(test)]
            parsed,
        })
    }
}

impl AppController {
    fn prepare_scan(&self, id: Uuid) -> Option<Scan> {
        let def = self.organizer(id)?;
        let directory = self.paths.resolve_organizer_storage_path(def).ok()?;
        let children = OrganizerContainment::get_direct_children(&self.state.organizers, id)
            .into_iter()
            .filter(|c| self.state.is_active_organizer(c.id))
            .map(|c| WidgetItem {
                name: c.name.clone(),
                full_path: self
                    .paths
                    .resolve_organizer_storage_path(c)
                    .map(|p| path_str(&p))
                    .unwrap_or_default(),
                relative_name: organizer_item_key(c.id),
                kind: Kind::Organizer,
                note_id: None,
                organizer_id: Some(c.id),
            })
            .collect();
        Some(Scan {
            id,
            directory,
            children,
            order: def.item_order.clone(),
            previous: self.folder_snapshot(id).map(|sn| sn.items.clone()),
            metadata: self
                .rt
                .entry_meta_cache
                .folders
                .get(&id)
                .cloned()
                .unwrap_or_default(),
        })
    }
    fn publish_scan(&mut self, result: Scanned) {
        let id = result.snapshot.organizer_id;
        #[cfg(test)]
        {
            self.rt.doc_parse_count += result.parsed;
        }
        self.rt.entry_meta_cache.publish(id, result.metadata);
        self.rt.folder_cache.insert(id, result.snapshot);
    }

    // Headless construction and tests have no GPUI executor.
    pub(super) fn refresh_organizer_items_sync(&mut self, id: Uuid) {
        if let Some(job) = self.prepare_scan(id)
            && let Ok(rows) = job.read()
        {
            self.publish_scan(rows);
        }
    }
    pub fn refresh_all_organizers(&mut self, cx: &mut Context<Self>) {
        let live: Vec<_> = self.active_organizers().map(|o| o.id).collect();
        let removed: Vec<_> = self
            .rt
            .folder_cache
            .keys()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        for id in removed {
            self.forget_directory(id);
        }
        for id in live {
            self.rt.scans.request(id);
        }
        self.pump_scans(cx);
    }
    pub fn refresh_organizer_items(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.rt.scans.request(id);
        self.pump_scans(cx);
    }
    pub(super) fn forget_directory(&mut self, id: Uuid) {
        self.rt.scans.forget(id);
        self.rt.folder_cache.remove(&id);
        self.rt.entry_meta_cache.forget(id);
    }
    pub fn folder_loading(&self, id: Uuid) -> bool {
        !self.rt.folder_cache.contains_key(&id)
            && (self.rt.scans.waiting.contains(&id) || self.rt.scans.running.contains_key(&id))
    }
    fn pump_scans(&mut self, cx: &mut Context<Self>) {
        while let Some(id) = self.rt.scans.next() {
            let Some(job) = self.prepare_scan(id) else {
                self.rt.scans.finish(id);
                continue;
            };
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { job.read() })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.rt.scans.finish(id) && app.state.is_active_organizer(id) {
                        match result {
                            Ok(rows)
                                if app.organizer_storage_path(id).as_ref()
                                    == Some(&rows.snapshot.directory) =>
                            {
                                app.publish_scan(rows);
                                cx.emit(Ev::OrganizerItemsRefreshed(id));
                                cx.notify();
                            }
                            Ok(_) => app.rt.scans.request(id),
                            Err(e) => {
                                tracing::warn!(%id, error=%e,"directory scan failed");
                                let name = app.organizer(id).map_or("", |o| o.name.as_str());
                                let error = app
                                    .i18n
                                    .format("DirectoryReadErrorFormat", &[name, &e.to_string()]);
                                cx.emit(Ev::OrganizerMessage(id, error));
                                cx.notify();
                            }
                        }
                    }
                    app.pump_scans(cx);
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watcher_bursts_coalesce_without_starving_other_drawers() {
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let mut q = ScanQueue::default();
        for id in [a, b, c] {
            q.request(id);
        }
        assert_eq!(q.next(), Some(a));
        assert_eq!(q.next(), Some(b));
        assert_eq!(q.next(), None);
        for _ in 0..100 {
            q.request(a);
        }
        assert!(
            !q.finish(a),
            "prior scan must not replace a more recent edit"
        );
        assert_eq!(q.next(), Some(c));
        assert!(q.finish(b));
        assert_eq!(q.next(), Some(a));
        assert!(q.finish(c));
        assert!(q.finish(a));
        assert_eq!(q.next(), None);
    }

    #[test]
    fn a_removed_drawer_cannot_be_repopulated_by_delayed_io() {
        let a = Uuid::from_u128(1);
        let mut q = ScanQueue::default();
        q.request(a);
        assert_eq!(q.next(), Some(a));
        q.request(a);
        q.forget(a);
        assert!(!q.finish(a));
        assert_eq!(q.next(), None);
    }
}
