//! Per-owner contact windows. No timers or extra delivery on the network.
use super::*;
const WINDOW: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(super) struct Contacts {
    action: Option<u64>,
    sent: bool,
    melee: Option<Sum>,
    car: Option<Sum>,
}

struct Sum {
    at: Instant,
    hit: Impact,
    strongest: i32,
}

fn add(slot: &mut Option<Sum>, now: Instant, mut hit: Impact, hp: i32) {
    hit.damage = hit.damage.min(hp);
    if let Some(s) = slot {
        let total = s.hit.damage.saturating_add(hit.damage).min(hp);
        let fall = if s.hit.ragdoll { Some(s.hit.impulse) } else { hit.ragdoll.then_some(hit.impulse) };
        if hit.damage > s.strongest {
            s.strongest = hit.damage;
            s.hit = hit;
        }
        s.hit.damage = total;
        if let Some(delta) = fall {
            s.hit.ragdoll = true;
            s.hit.impulse = delta;
        }
    } else {
        *slot = Some(Sum {
            at: now,
            strongest: hit.damage,
            hit,
        });
    }
}

fn drain(slot: &mut Option<Sum>, hits: &mut Vec<Impact>) -> bool {
    if let Some(s) = slot.take() {
        // A 189 recipient would still execute its damage event and
        // update last_hit for zero. Keep a shove only with real damage.
        if s.hit.damage > 0 {
            hits.push(s.hit);
            return true;
        }
    }
    false
}

impl Contacts {
    pub(super) fn tick(
        &mut self,
        now: Instant,
        action: Option<u64>,
        hp: i32,
        sample: Option<Impact>,
        hits: &mut Vec<Impact>,
    ) {
        if hp <= 0 {
            *self = Self::default();
            return;
        }
        let due = |s: &Sum| now.saturating_duration_since(s.at) >= WINDOW || s.hit.damage >= hp;
        if self.action != action {
            drain(&mut self.melee, hits);
            self.action = action;
            self.sent = false;
        }
        if self.car.as_ref().is_some_and(due) {
            drain(&mut self.car, hits);
        }
        if self.melee.as_ref().is_some_and(due) {
            self.sent |= drain(&mut self.melee, hits);
        }
        if let Some(i) = sample.filter(|i| i.damage > 0 || (i.damage == 0 && i.ragdoll && i.kind == ImpactKind::Melee)) {
            match i.kind {
                ImpactKind::Vehicle => add(&mut self.car, now, i, hp),
                ImpactKind::Melee if action.is_some() && !self.sent => {
                    add(&mut self.melee, now, i, hp)
                }
                ImpactKind::Melee if action.is_none() => hits.push(i),
                ImpactKind::Melee => (),
                _ => hits.push(i),
            }
        }
        let total = self
            .melee
            .as_ref()
            .map_or(0, |s| s.hit.damage)
            .saturating_add(self.car.as_ref().map_or(0, |s| s.hit.damage));
        if total >= hp {
            self.sent |= drain(&mut self.melee, hits);
            drain(&mut self.car, hits);
        }
    }
}

// Called only after attribution to our ped or vehicle. A sampled shot
// takes priority over an overlapping action. Without either signal retain
// the old label and immediate delivery, never invent an action window.
pub(super) fn source(ours: bool, car: bool, active: bool, shot: bool, far: bool) -> Option<ImpactKind> {
    if !ours { return None; }
    if car { return Some(ImpactKind::Vehicle); }
    if shot { return Some(ImpactKind::Bullet); }
    if active { return Some(ImpactKind::Melee); }
    Some(if far { ImpactKind::Bullet } else { ImpactKind::Melee })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(kind: ImpactKind, damage: i32) -> Impact {
        Impact::hit(2, kind, damage, 0, [0.; 3])
    }
    #[test]
    fn contact_one_per_action_miss_distinct_actions_and_lethal() {
        let mut c = Contacts::default();
        let mut out = Vec::new();
        let t = Instant::now();
        c.tick(t, Some(1), 200, None, &mut out);
        c.tick(t, Some(2), 200, Some(hit(ImpactKind::Melee, 2)), &mut out);
        c.tick(t, Some(2), 200, Some(hit(ImpactKind::Melee, 4)), &mut out);
        assert!(out.is_empty());
        c.tick(t, Some(3), 12, Some(hit(ImpactKind::Melee, 12)), &mut out);
        c.tick(t, Some(3), 12, Some(hit(ImpactKind::Melee, 1)), &mut out);
        c.tick(t, None, 12, None, &mut out);
        assert_eq!(out, [hit(ImpactKind::Melee, 6), hit(ImpactKind::Melee, 12)]);
    }
    #[test]
    fn contact_deadline_is_not_a_new_blow_and_cars_are_separate() {
        let mut c = Contacts::default();
        let mut out = Vec::new();
        let t = Instant::now();
        for i in 0..52 {
            let at = t + Duration::from_millis(10 * i);
            for k in [ImpactKind::Melee, ImpactKind::Vehicle] {
                c.tick(at, Some(1), 200, Some(hit(k, 1)), &mut out);
            }
        }
        c.tick(t + Duration::from_secs(1), None, 200, None, &mut out);
        assert_eq!(
            out,
            [
                hit(ImpactKind::Vehicle, 40),
                hit(ImpactKind::Melee, 40),
                hit(ImpactKind::Vehicle, 12)
            ]
        );
    }
    #[test]
    fn vehicle_attribution_precedes_swing_and_shot_and_flushes_lethal_once() {
        let now = Instant::now();
        let mut c = Contacts::default();
        let mut out = Vec::new();
        let car = source(true, true, true, true, false).unwrap();
        assert_eq!(car, ImpactKind::Vehicle);
        c.tick(now, Some(1), 8, Some(hit(car, 3)), &mut out);
        c.tick(now, None, 8, Some(hit(car, 5)), &mut out);
        assert_eq!(out, [hit(car, 8)]);
        c.tick(now + WINDOW, None, 8, None, &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn owner_window_survives_missing_and_replaced_replica() {
        let now = Instant::now();
        let mut c = Contacts::default();
        let mut out = Vec::new();
        c.tick(now, Some(9), 20, Some(hit(ImpactKind::Melee, 8)), &mut out);
        c.tick(now + WINDOW, Some(9), 20, None, &mut out);
        c.tick(now + WINDOW, Some(9), 20, Some(hit(ImpactKind::Melee, 8)), &mut out);
        c.tick(now + WINDOW, None, 20, None, &mut out);
        assert_eq!(out, [hit(ImpactKind::Melee, 8)]);
    }

    #[test]
    fn zero_proposal_does_not_consume_later_lethal_same_action() {
        for car_lethal in [false, true] {
            let t = Instant::now();
            let mut c = Contacts::default();
            let mut out = Vec::new();
            let mut shove = hit(ImpactKind::Melee, 0);
            shove.ragdoll = true;
            c.tick(t, Some(7), 20, Some(shove), &mut out);
            if car_lethal {
                let car = hit(ImpactKind::Vehicle, 20);
                c.tick(t, Some(7), 20, Some(car), &mut out);
                assert_eq!(out, [car]);
                out.clear();
            }
            let later = t + Duration::from_millis(401);
            let lethal = hit(ImpactKind::Melee, 20);
            c.tick(later, Some(7), 20, Some(lethal), &mut out);
            c.tick(later, Some(7), 20, Some(lethal), &mut out);
            assert_eq!(out, [lethal]);
        }
    }

    #[test]
    fn zero_damage_shove_and_later_delta_share_one_contact() {
        for damage in [0, 8] {
            let now = Instant::now();
            let mut c = Contacts::default();
            let mut out = Vec::new();
            let mut shove = hit(ImpactKind::Melee, 0);
            shove.impulse = [1., 0., 0.];
            shove.ragdoll = true;
            c.tick(now, Some(1), 20, Some(shove), &mut out);
            c.tick(now, Some(1), 20, Some(hit(ImpactKind::Melee, damage)), &mut out);
            c.tick(now, None, 20, None, &mut out);
            shove.damage = damage;
            if damage > 0 { assert_eq!(out, [shove]); } else { assert!(out.is_empty()); }
        }
    }

    #[test]
    fn contact_attribution_equipped_blows_shots_and_environment() {
        // Item identity is metadata, never a reason to discard a melee loss.
        for held in [world::UNARMED, 1, 2, 3] { // fists, bat, knife, gun butt (symbolic fixtures)
            let mut c = Contacts::default();
            let mut out = Vec::new();
            let mut blow = hit(source(true,false,true,false,false).unwrap(), 8);
            blow.weapon = held;
            assert_eq!(blow.kind, ImpactKind::Melee);
            let now = Instant::now();
            c.tick(now, Some(1), 50, Some(blow), &mut out);
            c.tick(now, None, 50, None, &mut out);
            assert_eq!(out, [blow]);
        }
        assert_eq!(source(true,false,true,true,false), Some(ImpactKind::Bullet));
        assert_eq!(source(true,false,false,false,true), Some(ImpactKind::Bullet));
        assert_eq!(source(false,false,true,false,false), None); // fire without local attribution
        let mut c = Contacts::default();
        let mut out = Vec::new();
        let uncertain = hit(source(true,false,false,false,false).unwrap(),3);
        c.tick(Instant::now(),None,20,Some(uncertain),&mut out);
        assert_eq!(out,[uncertain]); // 189 fallback without a shot hint
    }
}
