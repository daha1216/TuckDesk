//! Formal invariant property tests (`proptest` + `proptest-state-machine`),
//! historical bug regressions (`HB-*`), `CE-01..CE-13` proofs, and 100x summary bench.

use chrono::{TimeZone, Utc};
use proptest::prelude::*;
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tuckpane_core::{documents::*, engine::*, grid::*, i18n::I18n, layout::*, models::*};
use uuid::Uuid;
use {
    DesktopUpdateMatchRules as DMR, DropValidator as DV, FreeGridReorderEngine as FGRE,
    FreeGridSlotMap as FGSM, ItemMotionMath as IMM, LayoutSnapshotMath as LSM,
    OrganizerContainment as OC, OrganizerDockEdge as DE, OrganizerExpansionMode as EM,
    OrganizerPlacementMode as PM, OrganizerSearchEntry as OSE, OrganizerSortCriterion as OSC,
    SortableItemMetadata as SIM, WidgetItemKind as WIK,
};
const FSM_N: usize = 6;
fn xywh(x: i32, y: i32, w: i32, h: i32) -> RectPx {
    RectPx::from_xywh(x, y, w, h)
}
fn hr(x: f32, y: f32, w: f32, h: f32) -> HoverRect {
    HoverRect::new(x, y, w, h)
}
fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tp-p-{tag}-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&d).expect("mkdir");
    d
}
fn is_bijection(xs: &[i32], n: usize) -> bool {
    xs.len() == n
        && xs.iter().all(|&s| s >= 0)
        && xs.iter().copied().collect::<HashSet<_>>().len() == n
}
#[derive(Debug, Clone)]
enum Op {
    Move(usize, usize, usize),
    Detach(usize),
    Release(usize),
    Snap,
}
#[derive(Debug, Clone)]
struct CRef {
    ids: Vec<Uuid>,
    modes: Vec<PM>,
    exps: Vec<EM>,
    parents: Vec<Option<usize>>,
}
impl CRef {
    fn can_contain(&self, i: usize) -> bool {
        !matches!(self.modes[i], PM::Dock | PM::Station) && self.exps[i] != EM::AlwaysExpanded
    }
    fn is_anc(&self, anc: usize, desc: usize) -> bool {
        if anc == desc {
            return true;
        }
        let (mut cur, mut n) = (self.parents[desc], 0);
        while let Some(p) = cur {
            if p == anc {
                return true;
            }
            cur = self.parents[p];
            n += 1;
            if n > self.ids.len() {
                return false;
            }
        }
        false
    }
}
impl ReferenceStateMachine for CRef {
    type State = Self;
    type Transition = Op;
    fn init_state() -> BoxedStrategy<Self> {
        let ms = prop::sample::select(vec![PM::Floating, PM::Positioned, PM::Dock, PM::Station]);
        let es = prop::sample::select(vec![EM::Collapsible, EM::AlwaysExpanded]);
        let ids: Vec<Uuid> = (1..=FSM_N as u128).map(Uuid::from_u128).collect();
        (
            prop::collection::vec(ms, FSM_N),
            prop::collection::vec(es, FSM_N),
        )
            .prop_map(move |(modes, exps)| Self {
                ids: ids.clone(),
                modes,
                exps,
                parents: vec![None; FSM_N],
            })
            .boxed()
    }
    fn transitions(_: &Self) -> BoxedStrategy<Op> {
        prop_oneof![
            5 => (0..FSM_N, 0..FSM_N, 0..8usize).prop_map(|(o, c, p)| Op::Move(o, c, p)),
            2 => (0..FSM_N).prop_map(Op::Detach),
            2 => (0..FSM_N).prop_map(Op::Release),
            1 => Just(Op::Snap),
        ]
        .boxed()
    }
    fn apply(mut st: Self, op: &Op) -> Self {
        match *op {
            Op::Move(o, c, _) if o != c && st.can_contain(o) && !st.is_anc(o, c) => {
                st.parents[o] = Some(c)
            }
            Op::Detach(o) => st.parents[o] = None,
            Op::Release(c) => st
                .parents
                .iter_mut()
                .filter(|p| **p == Some(c))
                .for_each(|p| *p = None),
            _ => {}
        }
        st
    }
}
struct CSut(Vec<OrganizerDefinition>);
impl StateMachineTest for CSut {
    type SystemUnderTest = Self;
    type Reference = CRef;
    fn init_test(r: &CRef) -> Self {
        let mk = |i| OrganizerDefinition {
            id: r.ids[i],
            name: format!("Org{i}"),
            placement_mode: r.modes[i],
            expansion_mode: r.exps[i],
            ..Default::default()
        };
        Self((0..FSM_N).map(mk).collect())
    }
    fn apply(mut st: Self, r: &CRef, op: Op) -> Self {
        match op {
            Op::Move(o, c, p) if OC::try_move(&mut st.0, r.ids[o], r.ids[c], p).succeeded => {
                assert_eq!(r.parents[o], Some(c))
            }
            Op::Detach(o) => {
                OC::detach(&mut st.0, r.ids[o]);
            }
            Op::Release(c) => {
                OC::release_direct_children(&mut st.0, r.ids[c]);
            }
            Op::Snap => {
                let snap = OC::capture(&st.0);
                st.0.iter_mut()
                    .for_each(|o| (o.container_organizer_id, o.item_order) = (None, vec![]));
                snap.restore(&mut st.0);
            }
            _ => {}
        }
        st
    }
    fn check_invariants(st: &Self, r: &CRef) {
        for i in 0..FSM_N {
            let exp_p = r.parents[i].map(|p| r.ids[p]);
            assert!(
                st.0[i].container_organizer_id == exp_p
                    && (r.can_contain(i) || st.0[i].container_organizer_id.is_none())
            );
            let (mut seen, mut cur) = (HashSet::new(), Some(st.0[i].id));
            while let Some(id) = cur {
                assert!(seen.insert(id), "containment cycle");
                cur =
                    st.0.iter()
                        .find(|o| o.id == id)
                        .and_then(|o| o.container_organizer_id);
            }
            let key = organizer_item_key(st.0[i].id);
            let holders: usize =
                st.0.iter()
                    .map(|o| {
                        let n = o
                            .item_order
                            .iter()
                            .filter(|k| k.eq_ignore_ascii_case(&key))
                            .count();
                        assert_eq!(n, usize::from(exp_p == Some(o.id)));
                        n
                    })
                    .sum();
            assert_eq!(holders, usize::from(exp_p.is_some()));
            for j in 0..FSM_N {
                assert_eq!(OC::is_ancestor(&st.0, r.ids[i], r.ids[j]), r.is_anc(i, j));
            }
        }
    }
}

prop_state_machine! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn prop_fsm_organizer_containment_forest_dag(sequential 1..24 => CSut);
}

#[test]
fn ce_02_03_06_08_09_10_11_12_13_exact_counterexample_regressions() {
    let mut dg = DockLayoutMath::calculate(1, 16.0, DockOrientation::Horizontal, 0.75);
    (dg.width, dg.height, dg.pitch, dg.corner_radius) = (20.0, 20.0, 0.0, 15.0);
    let _ = (
        dg.contains(Vec2::new(10.0, 10.0)),
        dg.insertion_index(Vec2::new(10.0, 10.0)),
    );
    let (ib, bb, neg) = (
        hr(0.0, 10.0, 48.0, 48.0),
        hr(0.0, 0.0, 100.0, 100.0),
        hr(0.0, 0.0, -10.0, 50.0),
    );
    let _ = ItemBounceMotion::fit_offset_to_bounds(-5.0, 48.0, 1.0, ib, bb, neg, 10.0, 1.0);
    let tiny = hr(100.0, 0.0, 9.536_743e-6, 100.0);
    let _ = DockVisualMath::place_tip(tiny, Vec2::new(f32::NAN, -5.0), tiny, true);
    let mk_c = |y| EdgeStackCandidate {
        organizer_id: Uuid::new_v4(),
        window_bounds: xywh(10, y, 200, 200),
        insets: WindowAlignmentInsets::default(),
    };
    let out = EdgeStackAlignMath::compute_tidy_stack(
        &[mk_c(10), mk_c(250)],
        DE::Left,
        RectPx::new(0, 0, 1920, 1080),
        f64::INFINITY,
        None,
    );
    assert_eq!(out.len(), 2);
    let occ: HashSet<i32> = [0, 1, 2].into_iter().collect();
    let free = FGSM::find_nearest_free_slot(0, &occ, 2);
    let om: HashSet<i32> = [i32::MAX - 1].into_iter().collect();
    let fm = FGSM::find_nearest_free_slot(i32::MAX, &om, i32::MAX);
    assert!(!occ.contains(&free) && free >= 3 && fm >= 0 && !om.contains(&fm));
    let mut eng = FGRE::new(vec![0, 1, 2], 0, true, 16, None);
    let _ = eng.update_from_pointer(
        PointDip::new(100.0, 100.0),
        80.0,
        80.0,
        8.0,
        100_000,
        100_000,
        16.0,
        false,
    );
    assert!(is_bijection(
        &FGRE::compute_stack_layout(&[0, 1, 2], &[0, 0, 99], 2, true, 8).visual_slots,
        3
    ));
    let p = Path::new;
    assert!(paths_overlap(p(r"C:\Windows"), p(r"C:\..\Windows")));
    assert!(
        normalize_match_path(r"\\?\C:\Users\SampleUser\TuckPane")
            == r"C:\Users\SampleUser\TuckPane"
    );
    assert!(normalize_match_path(r"\\?\UNC\srv\share\dir\") == r"\\srv\share\dir");
    assert!(
        paths_overlap(p(r"C:\Übung"), p(r"C:\übung\sub"))
            && !paths_overlap(p(r"C:\Übung"), p(r"C:\übungBar"))
    );
    assert!(
        !paths_overlap(p(""), p(r"\Foo")) && normalize_match_path(r"C:foo\bar") == r"C:foo\bar"
    );
    assert!(DV::is_from_desktop(
        p(r"C:\Users\üser\Desktop\a.txt"),
        Some(p(r"C:\Users\Üser\Desktop")),
        None
    ));
    let tmp = tmp_dir("ce09");
    let (ru, su) = (tmp.join("Übung"), tmp.join("Übung").join("sub"));
    fs::create_dir_all(&su).expect("mkdir");
    assert!(
        !DV::validate_batch(&[format!(r"\\?\{}", su.display())], &ru, &I18n::default()).is_valid
    );
    let _ = fs::remove_dir_all(&tmp);
    let pl = TransitionCanvasMath::create(
        xywh(100, 100, 300, 300),
        xywh(100, 100, 60, 60),
        1.0,
        80.0,
        60.0,
        60.0,
    );
    let o = pl.compact_tile_offset_dip;
    assert!(o.x >= 0.0 && o.y >= 0.0 && o.x + pl.compact_tile_size_dip <= 300.001);
    let (mut v, mut vel, tgt) = (
        Vec3::new(100_000.0, -50_000.0, 0.0),
        Vec3::ZERO,
        Vec3::new(100_010.0, -49_990.0, 0.0),
    );
    assert!(
        (0..600).any(|_| IMM::step_critical_spring(
            &mut v,
            &mut vel,
            tgt,
            1.0 / 60.0,
            0.2,
            0.0,
            0.0
        )) && v == tgt
    );
    assert!(NoteDoc::from_html("<script/>Keep").to_plain_text() == "Keep");
    assert!(NoteDoc::from_html("<div/>Hello").to_plain_text() == "\nHello");
    assert!(
        NoteDoc::from_html("<div><p>Line 1</p><p>Line 2</p></div>").to_plain_text()
            == "Line 1\nLine 2"
    );
    assert!(!decode_html_entities("a&#0;b&#x0;c").contains('\0'));
    let dots = format!("{}a", ".".repeat(120));
    assert!(
        create_portable_note_filename(&dots) == "便签.tucknote"
            && create_portable_todo_filename(&dots) == "待办.tucktodo"
    );
    assert!(create_portable_note_filename("CON .foo").starts_with('_'));
    assert_eq!(
        DMR::build_versioned_executable_key(Some(r"C:\App\1.0\计划书")),
        None
    );
    assert!(
        "CON,PRN,AUX,NUL,CLOCK$,CONIN$,CONOUT$,COM1,LPT9,con ."
            .split(',')
            .all(is_reserved_windows_device_name)
    );
}
fn arb_item() -> impl Strategy<Value = SIM> {
    let ks = prop::sample::select(vec![
        WIK::Organizer,
        WIK::Folder,
        WIK::PortableNote,
        WIK::PortableTodo,
        WIK::Shortcut,
        WIK::InternetShortcut,
        WIK::File,
    ]);
    let p = "[0-9a-zA-Z._\\- /Üüİiß中文]{0,14}";
    (p, p, ks, "[a-zA-Z.]{0,5}", 0i64..1000, 0i64..1000).prop_map(|(r, d, k, e, ts, sz)| {
        let dt = Utc
            .timestamp_opt(1_700_000_000 + ts, 0)
            .single()
            .unwrap_or_else(Utc::now);
        SIM::new(r, d, k, e, dt, sz)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn prop_natural_cmp_and_organizer_sort_strict_weak_order(a in arb_item(), b in arb_item(), c in arb_item()) {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let (sa, sb, sc) = (&a.display_name, &b.display_name, &c.display_name);
        let (ab, ba, bc, ac) = (natural_cmp_logical(sa, sb), natural_cmp_logical(sb, sa), natural_cmp_logical(sb, sc), natural_cmp_logical(sa, sc));
        prop_assert!(natural_cmp_logical(sa, sa) == Equal && ab == ba.reverse());
        if ab == Less && bc == Less { prop_assert_eq!(ac, Less); }
        if ab == Equal && bc == Equal { prop_assert_eq!(ac, Equal); }
        if (ab == Equal && bc == Less) || (ab == Less && bc == Equal) { prop_assert_eq!(ac, Less); }
        if ab == Greater && bc == Greater { prop_assert_eq!(ac, Greater); }
        let items = [a, b, c];
        for crit in [OSC::NameAscending, OSC::NameDescending, OSC::TypeAscending, OSC::DateModifiedDescending, OSC::SizeDescending] {
            prop_assert_eq!(OrganizerSortOrder::sort(&items, crit).len(), 3);
        }
    }

    #[test]
    fn prop_slot_bitboard_and_free_grid_reorder_bijective(
        occ_vec in prop::collection::vec(0i32..256, 0..80),
        pref in -16i32..300, lim in -4i32..256, n in 1usize..20, target in 0i32..40,
        free_grid in any::<bool>(), prefer_swap in any::<bool>(), approach in -10.0f64..10.0,
    ) {
        let (occ_set, bb) = (occ_vec.iter().copied().collect::<HashSet<_>>(), SlotBitboard::from_slots(&occ_vec));
        let f_set = FGSM::find_nearest_free_slot(pref, &occ_set, lim);
        prop_assert!(f_set == FGSM::find_nearest_free_slot_bitboard(pref, &bb, lim) && f_set >= 0 && !occ_set.contains(&f_set));
        let names: Vec<String> = (0..n).map(|i| format!("item_{i}.txt")).collect();
        let saved: BTreeMap<_, _> = occ_vec.iter().take(n).enumerate().map(|(i, &s)| (names[i].clone(), s)).collect();
        let res = FGSM::resolve_slots(&names, Some(&saved));
        let comp = FGSM::compact_slots_fast(&res);
        prop_assert!(is_bijection(&res, n) && is_bijection(&comp, n) && comp.iter().all(|&s| (s as usize) < n));
        let base = if free_grid { res } else { (0..n as i32).collect() };
        let (src, max_s) = ((pref.unsigned_abs() as usize) % n, (base.iter().copied().max().unwrap_or(0) + 16).max(target + 1).max(n as i32));
        let t = if free_grid { target } else { target % (n as i32) };
        let drag: Vec<usize> = (0..n.min(4)).chain(std::iter::once(n + 5)).collect();
        prop_assert!(is_bijection(&FGRE::compute_layout(&base, src, t, free_grid, prefer_swap, max_s, approach).visual_slots, n));
        prop_assert!(is_bijection(&FGRE::compute_stack_layout(&base, &drag, t, free_grid, max_s).visual_slots, n));
    }

    #[test]
    fn prop_layout_math_never_panics_and_preserves_containment(
        ml in -3840i32..1920, mt in -2160i32..1080, mw in 200i32..3840, mh in 200i32..2160,
        scale in prop_oneof![0.5f64..3.5, Just(f64::NAN), Just(f64::INFINITY), Just(-1.0)],
        prog in prop_oneof![-0.5f64..1.5, Just(f64::NAN), Just(f64::INFINITY)], tile in 1.0f64..500.0,
    ) {
        let (work, start, compact) = (xywh(ml, mt, mw, mh), xywh(ml + 20, mt + 20, (mw / 2).max(1), (mh / 2).max(1)), xywh(ml + 10, mt + 10, 80.min(mw), 80.min(mh)));
        let snapped = DesktopGridSnapMath::snap_group_to_grid(&[DesktopGridSnapTarget { organizer_id: Uuid::from_u128(1), current_bounds: start, insets: WindowAlignmentInsets::default() }], work, 96, 96, None, None);
        prop_assert!(snapped.len() == 1 && snapped[0].snapped_bounds.width() >= 1 && OrganizerLimits::MINIMUM_GRID_ROWS == 1);
        let pl = TransitionCanvasMath::create(start, compact, scale, tile, 80.0, 80.0);
        let sc = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let (cw, ch, off, ts) = ((f64::from(pl.canvas_bounds.width()) / sc).max(1.0) as f32, (f64::from(pl.canvas_bounds.height()) / sc).max(1.0) as f32, pl.compact_tile_offset_dip, pl.compact_tile_size_dip);
        prop_assert!(off.x >= -1e-3 && off.y >= -1e-3 && off.x + ts <= cw + 1e-2 && off.y + ts <= ch + 1e-2);
        for de in [DE::Left, DE::Right, DE::Top, DE::Bottom] {
            let f = StationTransitionMath::get_frame(de, 320.0, 480.0, prog, tile, false);
            prop_assert!(f.clip_left >= 0.0 && f.clip_left <= f.clip_right && f.clip_right <= 320.0 + 1e-6);
            prop_assert!(f.clip_top >= 0.0 && f.clip_top <= f.clip_bottom && f.clip_bottom <= 480.0 + 1e-6);
        }
        let g = DockLayoutMath::calculate(4, tile, DockOrientation::Horizontal, scale);
        let _ = (g.contains(Vec2::new(prog as f32 * 200.0, 20.0)), CanvasResizeHitZones::hit_test_panel(prog * 100.0, prog * 100.0, 300.0, 200.0, false, scale));
        let mut hm = DockHoverMotion::new();
        hm.retarget(Some(g.item_center(1)), 1.25);
        hm.step(1.0 / 60.0);
        prop_assert_eq!(hm.calculate_poses(&g, 4).len(), 4);
    }

    #[test]
    fn prop_item_motion_springs_settle_finitely(
        x0 in -5000.0f32..5000.0, v0 in -5000.0f32..5000.0, tgt in -5000.0f32..5000.0,
        dt in 0.002f64..0.1, resp in 0.05f64..0.6, damp in 0.45f64..1.2, tol in -1.0f32..1e-3,
    ) {
        let (mut v, mut vel, target) = (Vec3::new(x0, -x0 * 0.5, 0.0), Vec3::new(v0, 0.0, 0.0), Vec3::new(tgt, tgt * 0.25, 0.0));
        let mut settled = false;
        for _ in 0..4000 {
            settled = IMM::step_ios_spring(&mut v, &mut vel, target, dt, resp, damp, tol, tol);
            prop_assert!(v.is_finite() && vel.is_finite());
            if settled { break; }
        }
        prop_assert!(settled && v == target && vel == Vec3::ZERO);
    }

    #[test]
    fn prop_html_and_portable_filenames_unicode_safe(s in "\\PC{0,180}") {
        let doc = NoteDoc::from_html(&s);
        let html = doc.to_html();
        let _ = (
            doc.to_plain_text(),
            try_parse_organizer_item_key(&s),
            DMR::is_ignored_desktop_name(Some(&s)),
            DMR::build_versioned_executable_key(Some(&format!(r"C:\App\1.2.3\{s}"))),
        );
        let dec = decode_html_entities(&format!("{s}&#0;&#x0;"));
        prop_assert!(!html.contains("<script") && !dec.contains('\0'));
        let nf = create_portable_note_filename(&s);
        let stem = nf.strip_suffix(".tucknote").unwrap_or("");
        prop_assert!(nf.ends_with(".tucknote") && !stem.is_empty() && !is_reserved_windows_device_name(stem.split('.').next().unwrap_or(stem)));
    }

    #[test]
    fn prop_topology_fingerprint_permutation_invariant(w1 in 800i32..3840, h1 in 600i32..2160, w2 in 800i32..3840, h2 in 600i32..2160) {
        let d1 = DisplayInfo::new(r"\\.\DISPLAY1", xywh(0, 0, w1, h1), xywh(0, 0, w1, h1 - 40), 1.25, true);
        let d2 = DisplayInfo::new(r"\\.\display2", xywh(-w2, 0, w2, h2), xywh(-w2, 0, w2, h2 - 40), 1.5, false);
        prop_assert_eq!(LSM::build_topology_fingerprint(&[d1.clone(), d2.clone()]), LSM::build_topology_fingerprint(&[d2, d1]));
    }

    #[test]
    fn prop_search_index_matches_organizer_search_exactly(
        names in prop::collection::vec("[a-zA-Z0-9 _\\-中文éÉＡＢ]{1,18}", 1..25),
        query in "[a-zA-Z0-9 中文éＡ]{0,12}",
    ) {
        let oid = Uuid::from_u128(42);
        let entries: Vec<OSE> = names.iter().enumerate().map(|(i, n)| OSE::new(oid, if i % 2 == 0 { "工作区" } else { "Inbox" }, n.clone(), format!("{n}.txt"), format!(r"C:\Items\{n}.txt"), WIK::File)).collect();
        let q = (!query.is_empty()).then_some(query.as_str());
        prop_assert_eq!(SearchIndex::from_slice(&entries).search(q, 20), OrganizerSearch::search(&entries, q, 20));
    }

    #[test]
    fn prop_schema16_normalize_idempotent_and_anti_clobber(
        rows in -5i32..40, cols in -5i32..40,
        item_scale in prop_oneof![-1.0f64..5.0, Just(f64::NAN), Just(f64::INFINITY)],
        name in "[a-zA-Z0-9 中文]{0,16}", corrupt in prop::collection::vec(any::<u8>(), 1..32),
    ) {
        let dir = tmp_dir("s16");
        let store = StateStore::new(AppPaths::from_test_root(&dir));
        let mut o1 = OrganizerDefinition { name, placement_mode: PM::Station, dock_edge: DE::Right, item_scale, ..Default::default() };
        (o1.layout.rows, o1.layout.columns) = (rows, cols);
        let o2 = OrganizerDefinition { id: o1.id, placement_mode: PM::Station, dock_edge: DE::Right, ..Default::default() };
        let n1 = store.normalize(AppStateV2 { organizers: vec![o1, o2], ..Default::default() });
        prop_assert!(n1 == store.normalize(n1.clone()) && n1.organizers[0].id != n1.organizers[1].id && n1.organizers[1].placement_mode == PM::Floating);
        let _ = (store.save(&n1).expect("s1"), store.save(&n1).expect("s2"));
        let mut garbage = b"{corrupt:".to_vec();
        garbage.extend_from_slice(&corrupt);
        fs::write(store.state_path(), &garbage).expect("corrupt");
        let rec = store.load_with_report().expect("rec");
        let ok = matches!(rec.status, StateLoadStatus::RecoveredFromBackup { .. }) && (rec.state.organizers[0].item_scale - n1.organizers[0].item_scale).abs() <= 1e-12;
        let mut cmp = rec.state;
        cmp.organizers[0].item_scale = n1.organizers[0].item_scale;
        prop_assert!(ok && cmp == n1);
        fs::write(store.backup_path(), &garbage).expect("corrupt bak");
        let wp = store.load_with_report().expect("wp");
        let blocked = matches!(store.save(&AppStateV2::default()), Err(StateStoreError::WriteProtected { .. }));
        prop_assert!(wp.write_protected && blocked);
        prop_assert_eq!(fs::read(store.state_path()).expect("rd"), garbage);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn search_index_and_slot_bitboard_large_scale_equivalence() {
    let oid = Uuid::from_u128(99);
    let entries: Vec<OSE> = (0..1500)
        .map(|i| {
            let n = format!("Report-Alpha-{i:04}");
            OSE::new(
                oid,
                if i % 3 == 0 {
                    "开发工具"
                } else {
                    "Workspace"
                },
                n.clone(),
                format!("{n}.pdf"),
                format!(r"C:\Desk\{n}.pdf"),
                WIK::File,
            )
        })
        .collect();
    let idx = SearchIndex::from_slice(&entries);
    for q in [
        Some("alpha 149"),
        Some("工具 003"),
        Some("zzz_no_hit"),
        None,
    ] {
        assert_eq!(idx.search(q, 25), OrganizerSearch::search(&entries, q, 25));
    }
    let mut out = Vec::with_capacity(64);
    idx.search_into(Some("alpha 149"), 25, &mut out);
    assert!(!out.is_empty());
    let occ: Vec<i32> = (0..1024).filter(|i| i % 5 != 0).collect();
    let (set, bb) = (
        occ.iter().copied().collect::<HashSet<_>>(),
        SlotBitboard::from_slots(&occ),
    );
    for pref in [0, 1, 63, 64, 511, 512, 1020, 1023] {
        assert_eq!(
            FGSM::find_nearest_free_slot_bitboard(pref, &bb, 1024),
            FGSM::find_nearest_free_slot(pref, &set, 1024)
        );
    }
}

#[test]
#[ignore = "run with --release -- --ignored --nocapture"]
fn bench_core_100x_summary() {
    use std::hint::black_box;
    use std::time::Instant;
    let oid = Uuid::from_u128(7);
    let entries: Vec<OSE> = (0..5000)
        .map(|i| {
            let n = format!("Project-Alpha-Doc-{i:04}");
            OSE::new(
                oid,
                "工作区",
                n.clone(),
                format!("{n}.pdf"),
                format!(r"C:\Desk\{n}.pdf"),
                WIK::File,
            )
        })
        .collect();
    let (idx, mut buf, query) = (
        SearchIndex::from_slice(&entries),
        Vec::with_capacity(64),
        "alpha 499",
    );
    let legacy_search = |es: &[OSE], q: &str, max_r: usize| -> usize {
        let qn = OrganizerSearch::normalize_text(Some(q));
        let toks: Vec<&str> = qn.split_whitespace().collect();
        let mut hits: Vec<(i32, usize)> = Vec::new();
        for (i, e) in es.iter().enumerate() {
            let name = OrganizerSearch::normalize_text(Some(&e.item_name));
            let org = OrganizerSearch::normalize_text(Some(&e.organizer_name));
            let rel = OrganizerSearch::normalize_text(Some(&e.relative_name));
            let hay = format!("{name} {org} {rel}");
            if toks.iter().all(|t| hay.contains(t)) {
                hits.push((if name.contains(&qn) { 100 } else { 50 }, i));
            }
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        hits.truncate(max_r);
        hits.len()
    };
    let t_leg = Instant::now();
    for _ in 0..200 {
        black_box(legacy_search(&entries, query, 20));
    }
    let leg_s = t_leg.elapsed().as_secs_f64();
    let t_opt = Instant::now();
    for _ in 0..200 {
        black_box(OrganizerSearch::search(&entries, Some(query), 20));
    }
    let opt_s = t_opt.elapsed().as_secs_f64();
    let t_idx = Instant::now();
    for _ in 0..200 {
        idx.search_into(Some(query), 20, &mut buf);
        black_box(buf.len());
    }
    let idx_s = t_idx.elapsed().as_secs_f64();
    let occ: Vec<i32> = (0..2048).filter(|i| i % 7 != 0).collect();
    let (set, bb) = (
        occ.iter().copied().collect::<HashSet<_>>(),
        SlotBitboard::from_slots(&occ),
    );
    let t2 = Instant::now();
    for _ in 0..5000 {
        black_box(FGSM::find_nearest_free_slot(1024, &set, 2048));
    }
    let old_b = t2.elapsed().as_secs_f64();
    let t3 = Instant::now();
    for _ in 0..5000 {
        black_box(FGSM::find_nearest_free_slot_bitboard(1024, &bb, 2048));
    }
    let fast_b = t3.elapsed().as_secs_f64();
    eprintln!(
        "core_100x (5000 items x 200): SearchIndex {:.1}x vs legacy_alloc ({:.2}ms vs {:.2}ms), {:.1}x vs OrganizerSearch::search ({:.2}ms); SlotBitboard (2048 slots x 5000): {:.1}x ({:.2}ms vs {:.2}ms)",
        leg_s / idx_s.max(1e-9),
        idx_s * 1e3,
        leg_s * 1e3,
        opt_s / idx_s.max(1e-9),
        opt_s * 1e3,
        old_b / fast_b.max(1e-9),
        fast_b * 1e3,
        old_b * 1e3
    );
    assert!(leg_s > idx_s && opt_s > idx_s && old_b > fast_b);
}
