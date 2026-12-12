use super::*;

#[test]
fn estimates_physical_pixels_without_downsampling_large_views() {
    assert_eq!(icon_pixels(22.0, 2.0), 64);
    assert_eq!(icon_pixels(48.0, 1.25), 64);
    assert_eq!(icon_pixels(48.0, 1.5), 128);
    assert_eq!(icon_pixels(65.0, 2.0), 256);
    assert_eq!(icon_pixels(144.0, 3.0), 256);
}

#[test]
fn byte_lru_deduplicates_and_preserves_the_small_preview_on_expiry() {
    let mut cache = ContentHashedIconCache::new(100);
    cache.budget = 32;
    let owner = Uuid::new_v4();
    let insert = |cache: &mut ContentHashedIconCache, path: &str, px: u32, color: u8| {
        let rgba = [color, 20, 30, 255].repeat(4);
        let hash = hash_icon_rgba(2, 2, &rgba);
        let img = render_image_from_straight_rgba(2, 2, &rgba).unwrap();
        cache.store(
            &IconRequest::new(path, px),
            Some(owner),
            hash,
            img,
            &HashSet::new(),
        )
    };
    let preview = insert(&mut cache, "entry", 64, 5);
    let alias = insert(&mut cache, "alias", 64, 5);
    assert!(Arc::ptr_eq(&preview, &alias));
    insert(&mut cache, "other", 64, 20);
    assert!(cache.get("entry").is_some());
    let full = insert(&mut cache, "entry", 128, 40);
    assert!(Arc::ptr_eq(&full, &cache.get("entry").unwrap()));
    assert!(cache.get("other").is_none());
    assert_eq!(cache.bytes, 32);
    let mut work = IconWork::default();
    work.replace(owner, vec![IconRequest::new("entry", 64)], Vec::new());
    cache.release(owner, &work);
    assert!(Arc::ptr_eq(&preview, &cache.get("entry").unwrap()));
    assert_eq!(cache.bytes, 16);
    assert_eq!(cache.drain_pending_drops().len(), 2);
    cache.clear();
    assert_eq!(cache.bytes, 0);
}

#[test]
fn viewport_switch_discards_unstarted_work_and_never_exceeds_decoder_cap() {
    let mut work = IconWork::default();
    let cache = ContentHashedIconCache::new(8);
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    let req = |name| IconRequest::new(name, 128);
    work.replace(id, vec![req("A"), req("B")], vec![req("Z")]);
    let first = work.next(&cache).unwrap();
    assert_eq!(first.request, req("A"));
    work.replace(id, vec![req("C")], vec![req("D")]);
    assert_eq!(work.next(&cache).unwrap().request, req("C"));
    work.replace(other, vec![req("E")], vec![]);
    assert!(work.next(&cache).is_none());
    assert!(!work.finish(&first));
    assert_eq!(work.next(&cache).unwrap().request, req("E"));
    assert_eq!(work.queue.len(), 1);
    assert_eq!(work.queue.front().unwrap().request, req("D"));
}
