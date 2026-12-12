//! The cache stores pixel buffers by content. A path can reference separate sizes
//! for its tile and its grid, and multiple paths can share either buffer.
use super::*;
use gpui_kit::Task;
use std::collections::VecDeque;

const ICON_BYTES: usize = 24 * 1024 * 1024;
const DECODE_LIMIT: usize = 2;
const GRACE: Duration = Duration::from_secs(30);
const EDGES: [u32; 3] = [64, 128, DEFAULT_ICON_SIZE_PX];
type Hash = [u8; 32];

pub(crate) fn icon_pixels(dip: f64, scale: f32) -> u32 {
    let physical = dip * f64::from(scale.max(1.));
    EDGES
        .into_iter()
        .find(|&n| f64::from(n) >= physical)
        .unwrap_or(DEFAULT_ICON_SIZE_PX)
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct IconRequest {
    source: Arc<str>,
    pixels: u32,
}

impl IconRequest {
    fn new(path: &str, pixels: u32) -> Self {
        Self {
            source: path.into(),
            pixels,
        }
    }
    fn key(&self) -> (String, u32) {
        (self.source.to_ascii_lowercase(), self.pixels)
    }
}

struct CachedIcon {
    image: Arc<RenderImage>,
    bytes: usize,
    last: AtomicU64,
}

struct Alias {
    hash: Hash,
    owner: Option<Uuid>,
}

pub struct ContentHashedIconCache {
    max_unique_images: usize,
    budget: usize,
    bytes: usize,
    clock: AtomicU64,
    by_edge: HashMap<u32, HashMap<String, Alias>>,
    entries: HashMap<Hash, CachedIcon>,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl ContentHashedIconCache {
    pub fn new(max_unique_images: usize) -> Self {
        Self {
            max_unique_images: max_unique_images.max(1),
            budget: ICON_BYTES,
            bytes: 0,
            clock: AtomicU64::new(0),
            by_edge: HashMap::new(),
            entries: HashMap::new(),
            pending_drops: Vec::new(),
        }
    }

    pub fn with_default_capacity() -> Self {
        Self::new(DEFAULT_MAX_UNIQUE_ICONS)
    }

    fn next_tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed).saturating_add(1)
    }

    fn hash(&self, path: &str, pixels: u32) -> Option<Hash> {
        Some(self.by_edge.get(&pixels)?.get(path)?.hash)
    }

    pub fn get(&self, path_key: &str) -> Option<Arc<RenderImage>> {
        // A tile stays useful while a larger icon is loading; a larger image
        // remains usable on collapse until the low-resolution copy is ready.
        let hash = EDGES
            .into_iter()
            .rev()
            .find_map(|n| self.hash(path_key, n))?;
        let item = self.entries.get(&hash)?;
        item.last.store(self.next_tick(), Ordering::Relaxed);
        Some(item.image.clone())
    }

    pub fn insert_hashed(
        &mut self,
        key: String,
        hash: Hash,
        img: Arc<RenderImage>,
    ) -> Arc<RenderImage> {
        self.store(
            &IconRequest::new(&key, DEFAULT_ICON_SIZE_PX),
            None,
            hash,
            img,
            &HashSet::new(),
        )
    }

    fn store(
        &mut self,
        request: &IconRequest,
        owner: Option<Uuid>,
        hash: Hash,
        img: Arc<RenderImage>,
        protected: &HashSet<Hash>,
    ) -> Arc<RenderImage> {
        let (path, pixels) = request.key();
        let tick = self.next_tick();
        let result = if let Some(old) = self.entries.get(&hash) {
            old.last.store(tick, Ordering::Relaxed);
            old.image.clone()
        } else {
            let size = img.size(0);
            let bytes = (size.width.0 as usize)
                .saturating_mul(size.height.0 as usize)
                .saturating_mul(4);
            if bytes > self.budget {
                return img;
            }
            while self.entries.len() >= self.max_unique_images || self.bytes + bytes > self.budget {
                let victim = self
                    .entries
                    .iter()
                    .filter(|(h, _)| !protected.contains(*h))
                    .min_by_key(|(_, v)| v.last.load(Ordering::Relaxed))
                    .map(|(k, _)| *k);
                let Some(victim) = victim else {
                    return img;
                };
                for paths in self.by_edge.values_mut() {
                    paths.retain(|_, alias| alias.hash != victim);
                }
                self.remove(victim);
            }
            self.bytes += bytes;
            self.entries.insert(
                hash,
                CachedIcon {
                    image: img.clone(),
                    bytes,
                    last: AtomicU64::new(tick),
                },
            );
            img
        };
        let replaced = self
            .by_edge
            .entry(pixels)
            .or_default()
            .insert(path, Alias { hash, owner });
        if let Some(old) = replaced
            && old.hash != hash
            && !self
                .by_edge
                .values()
                .flat_map(|p| p.values())
                .any(|a| a.hash == old.hash)
        {
            self.remove(old.hash);
        }
        result
    }

    fn remove(&mut self, key: Hash) {
        if let Some(item) = self.entries.remove(&key) {
            self.bytes -= item.bytes;
            self.pending_drops.push(item.image);
        }
    }

    fn release(&mut self, id: Uuid, work: &IconWork) {
        // Shared aliases may have changed owners since the original decode.
        let mut keep = HashSet::new();
        for (&edge, paths) in &mut self.by_edge {
            paths.retain(|path, alias| {
                if alias.owner == Some(id) {
                    alias.owner = work.owner_of(path, edge);
                    if alias.owner.is_none() {
                        return false;
                    }
                }
                keep.insert(alias.hash);
                true
            });
        }
        let unused: Vec<_> = self
            .entries
            .keys()
            .filter(|h| !keep.contains(*h))
            .copied()
            .collect();
        for hash in unused {
            self.remove(hash);
        }
    }

    #[cfg(test)]
    pub fn insert_rgba(
        &mut self,
        key: String,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> Option<Arc<RenderImage>> {
        let hash = hash_icon_rgba(w, h, rgba);
        Some(self.insert_hashed(key, hash, render_image_from_straight_rgba(w, h, rgba)?))
    }

    pub fn unique_image_count(&self) -> usize {
        self.entries.len()
    }
    pub fn pending_drop_count(&self) -> usize {
        self.pending_drops.len()
    }
    pub fn drain_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }
    pub fn clear(&mut self) {
        self.by_edge.clear();
        self.bytes = 0;
        self.pending_drops
            .extend(self.entries.drain().map(|(_, e)| e.image));
    }
}

#[derive(Clone)]
struct Decode {
    owner: Option<Uuid>,
    request: IconRequest,
    epoch: u64,
    visible: bool,
}

#[derive(Default)]
pub(super) struct IconWork {
    views: HashMap<Uuid, [Vec<IconRequest>; 2]>,
    queue: VecDeque<Decode>,
    running: HashSet<(u64, String, u32)>,
    epoch: u64,
    release_tasks: HashMap<Uuid, Task<()>>,
}

impl IconWork {
    fn owner_of(&self, path: &str, pixels: u32) -> Option<Uuid> {
        self.views.iter().find_map(|(&id, groups)| {
            groups
                .iter()
                .flatten()
                .any(|r| r.pixels == pixels && r.source.eq_ignore_ascii_case(path))
                .then_some(id)
        })
    }

    fn replace(&mut self, id: Uuid, visible: Vec<IconRequest>, nearby: Vec<IconRequest>) {
        let plan = [visible, nearby];
        if self.views.get(&id) == Some(&plan) {
            return;
        }
        self.queue.retain(|job| job.owner != Some(id));
        for (i, jobs) in plan.iter().enumerate() {
            self.queue
                .extend(jobs.iter().cloned().map(|request| Decode {
                    request,
                    owner: Some(id),
                    epoch: self.epoch,
                    visible: i == 0,
                }));
        }
        self.views.insert(id, plan);
    }

    fn next(&mut self, cache: &ContentHashedIconCache) -> Option<Decode> {
        if self.running.len() >= DECODE_LIMIT {
            return None;
        }
        while !self.queue.is_empty() {
            let idx = self.queue.iter().position(|job| job.visible).unwrap_or(0);
            let job = self.queue.remove(idx)?;
            let (path, pixels) = job.request.key();
            if cache.hash(&path, pixels).is_none() && self.running.insert((job.epoch, path, pixels))
            {
                return Some(job);
            }
        }
        None
    }

    fn finish(&mut self, job: &Decode) -> bool {
        let (path, px) = job.request.key();
        self.running.remove(&(job.epoch, path.clone(), px));
        job.epoch == self.epoch && (job.owner.is_none() || self.owner_of(&path, px).is_some())
    }

    fn protected(&self, cache: &ContentHashedIconCache) -> HashSet<Hash> {
        self.views
            .values()
            .flat_map(|p| &p[0])
            .filter_map(|req| {
                let (path, px) = req.key();
                cache.hash(&path, px)
            })
            .collect()
    }

    pub(super) fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.queue.clear();
        self.release_tasks.clear();
        self.views.clear();
        // Old jobs still count towards the limit until their callbacks retire.
    }
}

impl AppController {
    pub fn ensure_icon_loaded(
        &mut self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if let Some(img) = self.cached_icon(path) {
            return Some(img);
        }
        let work = &mut self.rt.icons;
        let request = IconRequest::new(path, 64);
        if !path.is_empty() && !work.queue.iter().any(|job| job.request == request) {
            work.queue.push_back(Decode {
                owner: None,
                request,
                visible: true,
                epoch: work.epoch,
            });
            self.pump_icons(cx);
        }
        None
    }

    pub(super) fn warm_icons(&mut self, id: Uuid, expanded: bool, cx: &mut Context<Self>) {
        let Some(org) = self.organizer(id) else {
            return;
        };
        if !self.is_current_tab(id)
            || (org.placement_mode == Pm::Station && !expanded && !self.is_organizer_expanded(id))
        {
            self.rt.icons.replace(id, Vec::new(), Vec::new());
            return;
        }
        // A provisional first screen is replaced by the actual visible rows on
        // the first frame. Avoid decoding all entries for every offscreen view.
        let paths = self.icon_prefetch_paths(id, expanded);
        let jobs = paths.iter().map(|p| IconRequest::new(p, 64)).collect();
        self.rt.icons.replace(id, jobs, Vec::new());
        self.pump_icons(cx);
    }

    pub(crate) fn prefetch_tile(&mut self, id: Uuid, dip: f64, scale: f32, cx: &mut Context<Self>) {
        if !self.is_current_tab(id) || self.is_organizer_expanded(id) {
            return;
        }
        let Some(sn) = self.folder_snapshot(id) else {
            return;
        };
        let count = if sn.items.len() > 4 { 3 } else { 4 };
        let mut tile = Vec::new();
        for item in sn.items.iter().take(count) {
            self.push_icon(&mut tile, item, icon_pixels(dip, scale));
        }
        self.rt.icons.replace(id, tile, Vec::new());
        self.pump_icons(cx);
    }

    fn push_icon(&self, out: &mut Vec<IconRequest>, item: &WidgetItem, pixels: u32) {
        if item.kind == Kind::Organizer {
            if let Some(sn) = item.organizer_id.and_then(|cid| self.folder_snapshot(cid)) {
                out.extend(
                    sn.items
                        .iter()
                        .take(COLLAPSED_ICON_PREFETCH_LIMIT)
                        .filter(|child| !child.full_path.is_empty())
                        .map(|child| IconRequest::new(&child.full_path, 64)),
                );
            }
        } else if !item.full_path.is_empty()
            && !matches!(
                item.kind,
                Kind::Note | Kind::PortableNote | Kind::PortableTodo
            )
            && !path_ext(Path::new(&item.full_path)).eq_ignore_ascii_case("svg")
        {
            out.push(IconRequest::new(&item.full_path, pixels));
        }
    }

    pub(crate) fn prefetch_view<'a>(
        &mut self,
        id: Uuid,
        jobs: impl Iterator<Item = (&'a WidgetItem, bool)>,
        physical_px: u32,
        cx: &mut Context<Self>,
    ) {
        if !self.is_current_tab(id) || !self.is_organizer_expanded(id) {
            return;
        }
        let (mut visible, mut nearby) = (Vec::new(), Vec::new());
        for (item, shown) in jobs {
            self.push_icon(
                if shown { &mut visible } else { &mut nearby },
                item,
                physical_px,
            );
        }
        self.rt.icons.replace(id, visible, nearby);
        self.pump_icons(cx);
    }

    fn pump_icons(&mut self, cx: &mut Context<Self>) {
        while let Some(job) = self.rt.icons.next(&self.icon_cache) {
            cx.spawn(async move |this, cx| {
                let request = job.request.clone();
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        let snap =
                            extract_shell_icon(Path::new(request.source.as_ref()), request.pixels)
                                .ok()?;
                        let mut rgba = snap.to_straight_rgba();
                        let hash = hash_icon_rgba(snap.width, snap.height, &rgba);
                        for pixel in rgba.as_chunks_mut::<4>().0 {
                            pixel.swap(0, 2);
                        }
                        let img = render_image_from_straight_bgra(snap.width, snap.height, rgba)?;
                        Some((hash, img))
                    })
                    .await;
                let _ = this.update(cx, |ctrl, cx| {
                    if ctrl.rt.icons.finish(&job)
                        && let Some((hash, img)) = decoded
                    {
                        let protected = ctrl.rt.icons.protected(&ctrl.icon_cache);
                        let (path, px) = job.request.key();
                        let owner = ctrl.rt.icons.owner_of(&path, px).or(job.owner);
                        ctrl.icon_cache
                            .store(&job.request, owner, hash, img, &protected);
                        ctrl.flush_evicted_icons(None, cx);
                        cx.emit(Ev::IconLoaded(path));
                        cx.notify();
                    }
                    ctrl.pump_icons(cx);
                });
            })
            .detach();
        }
    }

    pub(super) fn icon_expansion(&mut self, id: Uuid, expanded: bool, cx: &mut Context<Self>) {
        self.rt.icons.release_tasks.remove(&id);
        if expanded {
            return;
        }
        self.warm_icons(id, false, cx);
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(GRACE).await;
                let retry = this
                    .update(cx, |ctrl, cx| {
                        if ctrl.is_current_tab(id) && ctrl.is_organizer_expanded(id) {
                            return false;
                        }
                        if ctrl.is_interaction_busy() {
                            return true;
                        }
                        ctrl.icon_cache.release(id, &ctrl.rt.icons);
                        ctrl.flush_evicted_icons(None, cx);
                        false
                    })
                    .unwrap_or(false);
                if !retry {
                    break;
                }
            }
        });
        self.rt.icons.release_tasks.insert(id, task);
    }
}

#[cfg(test)]
mod tests;
