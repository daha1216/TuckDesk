//! A preview icon owns a single visual from its tile cell to its visible destination.
use std::f32::consts::PI;

use super::WI;
use super::shared::{CompactGridCellPlan, plan_compact_2x2_slots};
use crate::motion::LiquidMorphCurve as Curve;

/// Center in canvas DIP, then edge length. The view is never scaled wholesale.
type Pose = [f32; 3];

pub(super) struct FlightLayer {
    pub phase: f32,
    source: [Option<WI>; 4],
    targets: [Option<Pose>; 4],
    viewport: [f32; 4],
    list: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Entrance {
    pub shared: bool,
    pub opacity: f32,
    pub rise: f32,
}

impl Entrance {
    pub const REST: Self = Self {
        shared: false,
        opacity: 1.,
        rise: 0.,
    };
}

impl FlightLayer {
    pub fn new(phase: f32, items: &[WI], viewport: [f32; 4], list: bool) -> Self {
        let source = plan_compact_2x2_slots(items.len()).map(|cell| match cell {
            CompactGridCellPlan::Item(i) => Some(items[i].clone()),
            _ => None,
        });
        Self {
            phase,
            source,
            targets: [None; 4],
            viewport,
            list,
        }
    }

    /// Called during the real grid/list layout. Sparse slots, filters and scrolling
    /// can put any of the first four entries outside the visible viewport.
    pub fn register(&mut self, item: &WI, row: usize, [x, y, size]: Pose) -> Entrance {
        let [left, top, width, height] = self.viewport;
        let mut shared = false;
        if x >= 0. && y >= 0. && x < width && y < height {
            for (source, dest) in self.source.iter().zip(&mut self.targets) {
                if dest.is_none() && source.as_ref() == Some(item) {
                    *dest = Some([left + x, top + y, size]);
                    shared = true;
                    break;
                }
            }
        }
        let delay = (row as f32 * 0.053).min(0.23);
        let (start, end) = if shared { (0.62, 0.84) } else { (0.42, 0.75) };
        let opacity = Curve::smoothstep(start + delay, (end + delay).min(1.), self.phase);
        let rise = if shared { 0.0 } else { (1.0 - opacity) * 7.0 };
        Entrance {
            shared,
            opacity,
            rise,
        }
    }

    pub fn sample(&self, index: usize, from: Pose) -> (Pose, f32) {
        if let Some(to) = self.targets[index] {
            (icon_pose(from, to, index, self.list, self.phase), 1.)
        } else {
            (from, 1.0 - Curve::smoothstep(0.0, 0.17, self.phase))
        }
    }
}

/// A position-only function of the current spring, so reversing never restarts a tween.
fn icon_pose(from: Pose, to: Pose, index: usize, list: bool, phase: f32) -> Pose {
    let delay = index as f32 * 0.014;
    let u = ((phase - delay) / (1.0 - delay)).clamp(0., 1.);
    if u <= 0. {
        return from;
    }
    if u >= 1. {
        return to;
    }
    let q = u + 0.08 * u * (1. - u);
    let lerp = |i: usize| from[i] + (to[i] - from[i]) * q;
    let turn = (PI * Curve::smoothstep(0., 0.83, phase)).sin();
    let bend = match (list, index) {
        (false, 2) => 18.,
        (false, 1) => -4.,
        _ => 0.,
    };
    let lift = 4. * (PI * Curve::smoothstep(0.49, 1., u)).sin().powi(2);
    [
        lerp(0) + if list && index == 1 { 8. * turn } else { 0. },
        lerp(1) - 2.1 * (PI * q).sin() + bend * turn - lift,
        lerp(2) + to[2] * lift * 0.011,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> WI {
        WI {
            name: "brief".into(),
            relative_name: "brief.txt".into(),
            full_path: path.into(),
            kind: super::super::WK::File,
            note_id: None,
            organizer_id: None,
        }
    }

    #[test]
    fn flight_only_connects_the_same_visible_file_and_never_the_counter() {
        let items: Vec<_> = (1..=5)
            .map(|i| file(&format!("D:/{i}/brief.txt")))
            .collect();
        let mut frame = FlightLayer::new(0.48, &items, [30., 70., 240., 160.], false);
        assert!(!frame.register(&items[3], 0, [25., 30., 32.]).shared);
        assert!(!frame.register(&items[2], 2, [64., 210., 32.]).shared);
        assert!(frame.register(&items[1], 0, [120., 50., 32.]).shared);
        assert!(!frame.register(&items[1], 0, [110., 40., 32.]).shared);
        assert_eq!(frame.targets[1], Some([150., 120., 32.]));
        assert!(frame.targets[0].is_none() && frame.targets[2].is_none());
        let mut four = FlightLayer::new(0.48, &items[..4], [0., 0., 300., 180.], true);
        assert!(four.register(&items[3], 3, [30., 120., 22.]).shared);
    }

    #[test]
    fn flight_keeps_icon_visible_and_letters_behind_it_on_reversal() {
        let (from, to) = ([20., 30., 20.], [230., 105., 44.]);
        for i in 0..4 {
            for list in [true, false] {
                let pose = |p| icon_pose(from, to, i, list, p);
                assert_eq!(pose(0.), from);
                assert_eq!(pose(1.), to);
                let [x, y, size] = pose(0.5);
                assert!(x > 100. && x < 155. && y > 40. && y < 95.);
                assert!(size > 25. && size < 40.);
                let mut prev = from;
                for f in 1..=500 {
                    let next = pose(f as f32 / 500.);
                    for j in 0..3 {
                        assert!((next[j] - prev[j]).abs() < 1.);
                    }
                    prev = next;
                }
            }
        }
        let item = file("D:/brief.txt");
        let mut frame = FlightLayer::new(
            0.5,
            std::slice::from_ref(&item),
            [0., 0., 300., 200.],
            false,
        );
        let enter = frame.register(&item, 0, to);
        assert!(enter.shared && enter.opacity == 0.);
        assert!(frame.register(&file("D:/other.txt"), 0, to).opacity > 0.);
    }
}
