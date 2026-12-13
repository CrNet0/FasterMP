//! A rider's side of their driver's teleport: what the car's states say of
//! the trip, and where our copy of the car, with us in it, has to be.
//!
//! The driver's game takes its car up, across and down (`crate::tp`) and
//! shares where it is all the while. Our copy goes the same way, held still,
//! so that this game loads the place before it is let go there. A driver on
//! an older build shares nothing until they have landed: then the car jumps
//! once, and the wait above the place is ours alone.

use std::time::{Duration, Instant};

use super::{APPROACH, HIGH, LAND, NEAR};

/// A car that moves further than this (m) between two states, past what its
/// speed can do, was put there.
const JUMP: f32 = 40.0;
/// Not heard of for this long, the trip is over.
const LOST: Duration = Duration::from_secs(15);

/// One state of the car, from its owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    pub pos: [f32; 3],
    pub speed: f32,
    /// The owner's clock, in ms.
    pub time: u32,
}

impl Seen {
    pub fn new(s: &larp_net::PlayerState) -> Option<Self> {
        (s.pos.iter().all(|v| v.is_finite() && v.abs() < 100_000.0) && s.speed.is_finite())
            .then_some(Seen { pos: s.pos, speed: s.speed, time: s.time })
    }
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Whether the car was put where `b` has it, not driven there from `a`.
pub fn jumped(a: &Seen, b: &Seen) -> bool {
    // The owner's clock: a late or lost state is not a jump.
    let between = (b.time.checked_sub(a.time).unwrap_or(2000) as f32 / 1000.0).min(2.0);
    flat(a.pos, b.pos).hypot(a.pos[2] - b.pos[2]) > JUMP + 1.5 * a.speed.abs().max(b.speed.abs()) * between
}

pub struct Trip {
    /// Where our copy was: back there if the driver is lost on the way.
    from: [f32; 3],
    at: Seen,
    /// The driver is held high up: not a place to be let go.
    aloft: bool,
    /// Since when the car is over the far place it goes to.
    over: Option<Instant>,
    jumped: Instant,
    heard: Instant,
    /// The car is nobody else's any more.
    lost: bool,
}

/// What to do with our copy now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Held still there.
    Hold([f32; 3]),
    /// Let go there.
    Land([f32; 3]),
    /// The driver was lost high up: back to the ground we came from.
    Back([f32; 3]),
}

impl Trip {
    /// The trip a jump from `before` to `s` starts, our copy being at `from`.
    pub fn new(from: [f32; 3], before: Seen, s: Seen, now: Instant) -> Self {
        let mut t = Trip { from, at: before, aloft: false, over: None, jumped: now, heard: now, lost: false };
        t.hear(s, now);
        t
    }

    /// The car's newest state.
    pub fn hear(&mut self, s: Seen, now: Instant) {
        if s == self.at {
            return;
        }
        self.heard = now;
        if jumped(&self.at, &s) {
            self.jumped = now;
            let up = s.pos[2] - self.at.pos[2];
            if up >= HIGH / 2.0 {
                self.aloft = true;
            } else if up <= -HIGH / 2.0 {
                self.aloft = false;
            }
            if flat(self.at.pos, s.pos) > NEAR {
                self.over = Some(now);
            }
        }
        self.at = s;
    }

    /// The car is no longer its driver's: the trip ends where it can.
    pub fn lose(&mut self) {
        self.lost = true;
    }

    /// Whether it goes further than what is loaded around us.
    pub fn far(&self) -> bool {
        self.aloft || self.over.is_some()
    }

    /// Where to be let go if the trip has to end now.
    pub fn refuge(&self) -> [f32; 3] {
        if self.aloft { self.from } else { self.at.pos }
    }

    pub fn step(&self, now: Instant) -> Step {
        if self.lost || now.saturating_duration_since(self.heard) >= LOST {
            return if self.aloft { Step::Back(self.from) } else { Step::Land(self.at.pos) };
        }
        let over = self.over.map(|t| now.saturating_duration_since(t));
        // The place loads from high above it, unless the driver waits there
        // themself: then beside them.
        if !self.aloft && over.is_some_and(|t| t < APPROACH) {
            let [x, y, z] = self.at.pos;
            return Step::Hold([x, y, z + HIGH]);
        }
        let landed = !self.aloft
            && now.saturating_duration_since(self.jumped) >= LAND
            && over.is_none_or(|t| t >= APPROACH + LAND);
        if landed { Step::Land(self.at.pos) } else { Step::Hold(self.at.pos) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: [f32; 3] = [100.0, 200.0, 10.0];
    const AWAY: [f32; 3] = [4100.0, -900.0, 60.0];

    fn seen(pos: [f32; 3], speed: f32, time: u32) -> Seen {
        Seen { pos, speed, time }
    }
    fn up(p: [f32; 3]) -> [f32; 3] {
        [p[0], p[1], p[2] + HIGH]
    }
    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn driving_is_never_a_jump() {
        // 50 ms apart at 60 m/s, then after lost states, then a hitch.
        assert!(!jumped(&seen([0.0; 3], 60.0, 1000), &seen([3.0, 0.0, 0.0], 60.0, 1050)));
        assert!(!jumped(&seen([0.0; 3], 60.0, 1000), &seen([60.0, 0.0, 0.0], 60.0, 2000)));
        assert!(!jumped(&seen([0.0; 3], 60.0, 1000), &seen([120.0, 0.0, 2.0], 0.0, 3000)));
        // A short correction is left to the copy's own.
        assert!(!jumped(&seen([0.0; 3], 0.0, 1000), &seen([30.0, 0.0, 0.0], 0.0, 1050)));
        assert!(jumped(&seen([0.0; 3], 0.0, 1000), &seen([100.0, 0.0, 0.0], 0.0, 1050)));
        assert!(jumped(&seen([0.0; 3], 60.0, 1000), &seen([0.0, 0.0, HIGH], 0.0, 1050)));
    }

    #[test]
    fn the_copy_goes_up_across_and_down_with_its_driver() {
        let t0 = Instant::now();
        let mut t = Trip::new(HOME, seen(HOME, 20.0, 0), seen(up(HOME), 0.0, 50), t0);
        assert!(t.far());
        assert_eq!(t.refuge(), HOME);
        // Never let go in the air, however long the driver's game takes.
        assert_eq!(t.step(after(t0, 14_000)), Step::Hold(up(HOME)));
        t.hear(seen(up(AWAY), 0.0, 3000), after(t0, 3000));
        assert_eq!(t.step(after(t0, 3000)), Step::Hold(up(AWAY)));
        assert_eq!(t.step(after(t0, 12_000)), Step::Hold(up(AWAY)));
        t.hear(seen(AWAY, 0.0, 8000), after(t0, 8000));
        assert_eq!(t.refuge(), AWAY);
        assert_eq!(t.step(after(t0, 8010)), Step::Hold(AWAY));
        assert_eq!(t.step(after(t0, 10_499)), Step::Hold(AWAY));
        assert_eq!(t.step(after(t0, 10_500)), Step::Land(AWAY));
        // They may have driven on by then.
        let on = [AWAY[0] + 5.0, AWAY[1], AWAY[2]];
        t.hear(seen(on, 10.0, 10_600), after(t0, 10_600));
        assert_eq!(t.step(after(t0, 10_600)), Step::Land(on));
    }

    #[test]
    fn an_older_drivers_car_jumps_once_and_the_wait_is_ours() {
        let t0 = Instant::now();
        let t = Trip::new(HOME, seen(HOME, 0.0, 0), seen(AWAY, 0.0, 16_000), t0);
        assert!(t.far());
        assert_eq!(t.step(after(t0, 4_999)), Step::Hold(up(AWAY)));
        assert_eq!(t.step(after(t0, 5_000)), Step::Hold(AWAY));
        assert_eq!(t.step(after(t0, 7_500)), Step::Land(AWAY));
    }

    #[test]
    fn a_short_trip_goes_straight_there() {
        let t0 = Instant::now();
        let near = [HOME[0] + 100.0, HOME[1], HOME[2]];
        let t = Trip::new(HOME, seen(HOME, 0.0, 0), seen(near, 0.0, 50), t0);
        assert!(!t.far());
        assert_eq!(t.step(t0), Step::Hold(near));
        assert_eq!(t.step(after(t0, 2_500)), Step::Land(near));
    }

    #[test]
    fn a_lost_driver_never_leaves_us_in_the_air() {
        let t0 = Instant::now();
        let mut t = Trip::new(HOME, seen(HOME, 0.0, 0), seen(up(HOME), 0.0, 50), t0);
        assert_eq!(t.step(t0), Step::Hold(up(HOME)));
        assert_eq!(t.step(t0 + LOST), Step::Back(HOME));
        // The same state again is not news.
        t.hear(seen(up(HOME), 0.0, 50), after(t0, 10_000));
        assert_eq!(t.step(t0 + LOST), Step::Back(HOME));
        t.lose();
        assert_eq!(t.step(t0), Step::Back(HOME));
        let mut t = Trip::new(HOME, seen(HOME, 0.0, 0), seen(AWAY, 0.0, 50), t0);
        t.lose();
        assert_eq!(t.step(after(t0, 100)), Step::Land(AWAY));
    }

    #[test]
    fn unreadable_places_are_not_followed() {
        let mut s = larp_net::PlayerState { pos: HOME, ..Default::default() };
        assert!(Seen::new(&s).is_some());
        s.pos[1] = f32::NAN;
        assert!(Seen::new(&s).is_none());
    }
}
