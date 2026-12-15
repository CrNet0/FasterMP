//! God mode, as the server's `god` resource asks (only for admins, which the
//! server checks): the player's own character can't be hurt. Only the
//! invincibility this set is undone, on the character it was set on.

use std::time::{Duration, Instant};

use larp_mod_api::{Guid, Mod, game};

/// The resource that may ask for it.
pub const RESOURCE: &str = "god";
/// How often it is set again on the same character, in case the game
/// cleared it (a cutscene, a mission's own setup).
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct God {
    want: bool,
    /// The character it was set on, and when.
    set: Option<(Guid, Instant)>,
}

impl God {
    pub fn want(&mut self, on: bool) {
        self.want = on;
    }

    /// What to set this frame, for the player's character `ped`: each
    /// character with on or off.
    fn plan(&mut self, ped: Option<Guid>, now: Instant) -> Vec<(Guid, bool)> {
        let mut out = Vec::new();
        if !self.want {
            if let Some((old, _)) = self.set.take() {
                out.push((old, false));
            }
            return out;
        }
        // No character just now (loading, a switch): it waits for one.
        let Some(ped) = ped else { return out };
        match self.set {
            Some((old, at)) if old == ped => {
                if now.saturating_duration_since(at) < REFRESH {
                    return out;
                }
            }
            // A new character (a switch, a new model): the last one is
            // someone else's now, and hurt like anyone.
            Some((old, _)) => out.push((old, false)),
            None => {}
        }
        out.push((ped, true));
        self.set = Some((ped, now));
        out
    }

    pub fn tick(&mut self, m: &Mod) {
        if !self.want && self.set.is_none() {
            return;
        }
        let ped = game::player_ped(m);
        for (who, on) in self.plan(ped, Instant::now()) {
            apply(m, who, on);
        }
    }

    /// The resource stopped (or the server is left): off now.
    pub fn clear(&mut self, m: &Mod) {
        self.want = false;
        if let Some((old, _)) = self.set.take() {
            apply(m, old, false);
        }
    }
}

fn apply(m: &Mod, who: Guid, on: bool) {
    if !on && crate::world::existence(m, who) != Some(true) {
        return;
    }
    if game::set_invincible(m, who, on).is_some() {
        m.log(&format!("god: {} on {who}", if on { "on" } else { "off" }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Guid = Guid { low: 1, high: 2 };
    const B: Guid = Guid { low: 3, high: 4 };

    #[test]
    fn it_is_set_on_the_players_character_and_undone_when_off() {
        let (mut g, t) = (God::default(), Instant::now());
        assert!(g.plan(Some(A), t).is_empty(), "nothing until asked");
        g.want(true);
        assert_eq!(g.plan(Some(A), t), [(A, true)]);
        assert!(g.plan(Some(A), t + Duration::from_millis(500)).is_empty());
        assert_eq!(
            g.plan(Some(A), t + REFRESH),
            [(A, true)],
            "set again in case the game cleared it"
        );
        g.want(false);
        assert_eq!(g.plan(Some(A), t + REFRESH), [(A, false)]);
        assert!(g.plan(Some(A), t + REFRESH * 2).is_empty(), "undone once");
    }

    #[test]
    fn a_new_character_gets_it_and_the_last_one_loses_it() {
        let (mut g, t) = (God::default(), Instant::now());
        g.want(true);
        assert_eq!(g.plan(Some(A), t), [(A, true)]);
        assert!(g.plan(None, t).is_empty(), "no character: it waits");
        assert_eq!(g.plan(Some(B), t), [(A, false), (B, true)]);
        g.want(false);
        assert!(
            g.plan(None, t).contains(&(B, false)),
            "off even with no character in view"
        );
    }
}
