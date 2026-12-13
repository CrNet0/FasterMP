//! A shared car changes place once, on the ground. Never infer altitude stages
//! from a height difference: the two roads may be at very different heights.
use std::time::{Duration, Instant};

use larp_net::PlayerState;

const JUMP: f32 = 40.0;
pub(super) const LIMIT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seen {
    pub pos: [f32; 3],
    speed: f32,
    time: u32,
}

impl Seen {
    pub fn new(s: &PlayerState) -> Option<Self> {
        (s.pos.iter().all(|v| v.is_finite() && v.abs() < 100_000.0) && s.speed.is_finite())
            .then_some(Self { pos: s.pos, speed: s.speed, time: s.time })
    }
}

/// Allow the full interval, not just the first two seconds of a packet gap.
/// A clock reset or repeated frame is not evidence of a teleport.
pub(super) fn jumped(a: Seen, b: Seen) -> bool {
    let dt = b.time.wrapping_sub(a.time);
    if dt == 0 || dt >= 1 << 31 { return false; }
    let [dx, dy, dz] = std::array::from_fn(|i| b.pos[i] - a.pos[i]);
    dx.hypot(dy).hypot(dz) > JUMP + 1.5 * a.speed.abs().max(b.speed.abs()) * (dt as f32 / 1000.)
}

const FRESH: Duration = Duration::from_secs(2);
const CONTIGUOUS: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
pub(super) struct Watch<K> {
    key: K,
    last: Seen,
    received: Instant,
    pending: Option<(Seen, Instant)>,
}

impl<K> Watch<K> {
    pub fn waiting(&self) -> bool { self.pending.is_some() }
}

#[derive(Debug, PartialEq)]
pub(super) enum Step { Baseline, Idle, Attempt, Lost, Uncertain }

fn distance(a: Seen, b: Seen) -> f32 {
    let [x, y, z] = std::array::from_fn(|i| a.pos[i] - b.pos[i]);
    x.hypot(y).hypot(z)
}

/// Attempt is provisional until the caller confirms departure. The first
/// correction anchors both the retry radius and deadline; neither slides.
pub(super) fn observe<K: Copy + Eq>(
    slot: &mut Option<Watch<K>>, key: K, last: Seen, received: Instant, now: Instant,
) -> Step {
    let old = slot.take();
    let lost = old.as_ref().is_some_and(Watch::waiting);
    if now.saturating_duration_since(received) >= FRESH {
        return if lost { Step::Lost } else { Step::Idle };
    }
    let current = Watch { key, last, received, pending: None };
    *slot = Some(current);
    let Some(prev) = old.filter(|p| p.key == key) else {
        return if lost { Step::Lost } else { Step::Baseline };
    };
    let dt = last.time.wrapping_sub(prev.last.time);
    if let Some((target, since)) = prev.pending {
        if now.saturating_duration_since(since) >= FRESH || received < prev.received
            || dt >= 1 << 31 || (dt == 0 && last != prev.last)
            || distance(target, last) > 0.75 {
            return Step::Lost;
        }
        *slot = Some(Watch { pending: prev.pending, ..current });
        return Step::Attempt;
    }
    // Two endpoint speeds alone cannot bound travel across a publication gap.
    if dt > 0 && Duration::from_millis(u64::from(dt)) <= CONTIGUOUS
        && received.checked_duration_since(prev.received).is_some_and(|d| !d.is_zero() && d <= CONTIGUOUS)
        && jumped(prev.last, last) {
        *slot = Some(Watch { pending: Some((last, now)), ..current });
        return Step::Attempt;
    }
    if last.speed.abs() < 0.3 && distance(prev.last, last) > 12.0 { Step::Uncertain } else { Step::Idle }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_edge_survives_only_on_same_fresh_destination() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut w = None;
        let a = seen(0., 0., 0., 1000);
        let b = seen(60., 0., 0., 1050);
        assert_eq!(observe(&mut w, 1, a, t, t), Step::Baseline);
        assert_eq!(observe(&mut w, 1, b, at(50), at(50)), Step::Attempt);
        let mut other = w;
        assert_eq!(observe(&mut other, 2, b, at(50), at(60)), Step::Lost);
        let mut moved = w;
        assert_eq!(observe(&mut moved, 1, seen(63., 0., 0., 1100), at(100), at(100)), Step::Lost);
        let mut stale = w;
        assert_eq!(observe(&mut stale, 1, b, at(50), at(2050)), Step::Lost);
        assert_eq!(observe(&mut w, 1, b, at(50), at(150)), Step::Attempt);
        let newer = seen(60., 0., 0., 2000);
        assert_eq!(observe(&mut w, 1, newer, at(1000), at(1000)), Step::Attempt);
        assert_eq!(observe(&mut w, 1, newer, at(1000), at(2050)), Step::Lost);
        assert_eq!(observe(&mut w, 1, newer, at(1000), at(2051)), Step::Idle);
    }

    #[test]
    fn gaps_and_lone_frames_do_not_start_follow() {
        let t = Instant::now();
        let later = t + Duration::from_secs(5);
        let mut w = None;
        let a = seen(0., 0., 0., 100);
        assert_eq!(observe(&mut w, 1, a, t, later), Step::Idle);
        assert_eq!(observe(&mut w, 1, a, later, later), Step::Baseline);
        let mut delayed = w;
        let late = later + Duration::from_secs(1);
        assert_eq!(observe(&mut delayed, 1, seen(80., 0., 0., 150), late, late), Step::Uncertain);
        for (dt, distance) in [(5000, 80.), (50, 35.)] {
            let mut copy = w;
            let at = later + Duration::from_millis(dt);
            assert_eq!(observe(&mut copy, 1, seen(distance, 0., 0., 100 + dt as u32), at, at), Step::Uncertain);
        }
    }

    fn seen(x: f32, z: f32, speed: f32, time: u32) -> Seen {
        Seen { pos: [x, 0., z], speed, time }
    }

    #[test]
    fn driving_and_gaps_use_the_whole_clock_interval() {
        let a = seen(0., 0., 60., 1000);
        assert!(!jumped(a, seen(3., 0., 60., 1050)));
        assert!(!jumped(a, seen(60., 0., 60., 2000)));
        assert!(!jumped(a, seen(120., 2., 0., 3000)));
        assert!(!jumped(a, seen(240., 0., 60., 5000)));
        assert!(!jumped(seen(0., 0., 100., 1000), seen(400., 0., 100., 5000)));
        assert!(!jumped(a, seen(1000., 0., 0., 900)));
        assert!(!jumped(a, seen(1000., 0., 0., 1000)));
        assert!(!jumped(seen(0., 0., 0., 1000), seen(30., 0., 0., 1050)));
        assert!(jumped(a, seen(100., 0., 0., 1050)));
    }

    #[test]
    fn a_single_ground_correction_even_between_different_elevations() {
        for z in [-350., 350.] {
            assert!(jumped(seen(0., 0., 0., 1000), seen(4000., z, 0., 17000)));
        }
    }

    #[test]
    fn unreadable_places_are_not_followed() {
        let mut s = PlayerState::default();
        assert!(Seen::new(&s).is_some());
        s.pos[1] = f32::NAN;
        assert!(Seen::new(&s).is_none());
        s.pos[1] = 5.;
        s.speed = f32::INFINITY;
        assert!(Seen::new(&s).is_none());
    }
}
