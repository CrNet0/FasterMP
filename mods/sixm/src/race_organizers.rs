//! The race organizers: a person standing at each spot the race script asks
//! for (`race.organizers`), where races are browsed and opened. Each game
//! makes its own, near its player only: a script's ped, which the shared
//! population leaves alone (`npcs::ambient`). Held where it stands, unhurt,
//! deaf to the world, and made again if the game takes it away. Once held,
//! each has the game's own interaction with the script's words
//! (`race.organizer_prompt`), shown by the game as on its own people.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use larp_mod_api::natives as n;
use larp_mod_api::{Args, Guid, Mod, Vector3, game};
use mlua::{Table, Value};

use crate::world;

/// A raceway visitor (`a_m_x_aa_racewayambrosia_sport_mixed_mid_00`), when
/// the script names no model.
pub(crate) const DEFAULT_MODEL: u64 = 0x0c61_2b03_bf8b_de40;
/// The most organizers asked for at once.
const MOST: usize = 64;
/// Made within this many metres of the player, taken away past `FAR`.
const NEAR: f32 = 120.0;
const FAR: f32 = 160.0;
/// How long a made ped is looked for, and how long before a failed one is
/// asked for again.
const FIND_FOR: Duration = Duration::from_secs(6);
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// How far from its spot a new ped of the model is taken to be ours.
const FOUND_WITHIN: f32 = 1.5;
/// Left free this long once found, to settle on the ground, then held.
const SETTLE: Duration = Duration::from_millis(1500);
/// How long before an interaction the game would not make is tried again.
const RETRY_PROMPT: Duration = Duration::from_secs(2);

/// One organizer the script asked for: where, facing which way (degrees,
/// 0 north, counter-clockwise), and who.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Want {
    pub at: [f32; 3],
    pub heading: f32,
    pub model: u64,
}

/// `race.organizers({{x=, y=, z=, heading=, model="hex"}, ...})`.
pub(crate) fn parse(list: &Table) -> mlua::Result<Vec<Want>> {
    let mut out = Vec::new();
    for item in list.sequence_values::<Table>() {
        let t = item?;
        let num = |k: &str| -> mlua::Result<f32> {
            match t.get::<Value>(k)? {
                Value::Number(v) => Ok(v as f32),
                Value::Integer(v) => Ok(v as f32),
                _ => Err(mlua::Error::runtime(format!("an organizer needs a number {k}"))),
            }
        };
        let at = [num("x")?, num("y")?, num("z")?];
        let heading = match t.get::<Value>("heading")? {
            Value::Nil => 0.0,
            _ => num("heading")?,
        };
        if !at.iter().chain([&heading]).all(|v| v.is_finite()) {
            return Err(mlua::Error::runtime("an organizer's place is not a number"));
        }
        let model = match t.get::<Value>("model")? {
            Value::String(s) => {
                let s = s.to_str()?;
                u64::from_str_radix(s.trim_start_matches("0x"), 16)
                    .map_err(|_| mlua::Error::runtime(format!("model {s} is not a hex hash")))?
            }
            Value::Nil => DEFAULT_MODEL,
            _ => return Err(mlua::Error::runtime("an organizer's model is a hex string")),
        };
        if out.len() < MOST {
            out.push(Want { at, heading: heading.rem_euclid(360.0), model });
        }
    }
    Ok(out)
}

enum State {
    /// Not here: too far, or waiting its turn.
    Away,
    /// Asked of the game; the peds there before.
    Asked { before: HashSet<Guid>, since: Instant },
    /// Here, since; held once settled.
    Here { ped: Guid, since: Instant, held: bool },
    Failed { since: Instant },
}

/// The game's interaction on an organizer: its id, words, and whether it
/// read as pressed last frame.
struct Prompt {
    id: i32,
    words: String,
    down: bool,
}

struct Organizer {
    want: Want,
    state: State,
    prompt: Option<Prompt>,
    tried: Option<Instant>,
    /// The last try at its interaction failed (until one works).
    prompt_failed: bool,
}

impl Organizer {
    fn new(want: Want) -> Self {
        Organizer { want, state: State::Away, prompt: None, tried: None, prompt_failed: false }
    }

    fn take_away(self, m: &Mod) {
        if let Some(p) = self.prompt {
            crate::game_interaction::remove(m, p.id);
        }
        take_away(m, self.state);
    }
}

#[derive(Default)]
pub(crate) struct Organizers {
    list: Vec<Organizer>,
    made: u32,
    failed: u32,
    prompts_failed: u32,
    /// The organizer whose interaction was pressed, until taken.
    pressed: Option<usize>,
}

fn distance(a: [f32; 3], b: Vector3) -> f32 {
    ((a[0] - b.x).powi(2) + (a[1] - b.y).powi(2) + (a[2] - b.z).powi(2)).sqrt()
}

impl Organizers {
    pub(crate) fn tick(&mut self, m: &Mod, enabled: bool, want: &[Want], words: Option<&str>) {
        if !enabled {
            self.clear(m);
            return;
        }
        // Those no longer asked for go; new ones join.
        let mut kept = Vec::new();
        for o in self.list.drain(..) {
            if want.contains(&o.want) { kept.push(o) } else { o.take_away(m) }
        }
        for w in want {
            if !kept.iter().any(|o| o.want == *w) {
                kept.push(Organizer::new(*w));
            }
        }
        self.list = kept;
        if self.list.is_empty() {
            return;
        }
        let Some(me) = game::player_ped(m).and_then(|p| game::coords(m, p)) else { return };
        // One request in flight at a time: two near each other could not be
        // told apart.
        let mut asking = self.list.iter().any(|o| matches!(o.state, State::Asked { .. }));
        for o in &mut self.list {
            let gap = distance(o.want.at, me);
            o.state = match std::mem::replace(&mut o.state, State::Away) {
                State::Here { ped, .. } if gap > FAR || world::existence(m, ped) == Some(false) => {
                    take_away(m, State::Here { ped, since: Instant::now(), held: false });
                    State::Away
                }
                State::Here { ped, since, held } => {
                    if !held && since.elapsed() >= SETTLE {
                        hold(m, ped, o.want.heading);
                    }
                    State::Here { ped, since, held: held || since.elapsed() >= SETTLE }
                }
                State::Away if gap <= NEAR && !asking => match ask(m, &o.want) {
                    Some(before) => {
                        asking = true;
                        State::Asked { before, since: Instant::now() }
                    }
                    None => State::Away,
                },
                State::Asked { before, since } => match find(m, &o.want, &before) {
                    Found::One(ped) => {
                        settle(m, ped, o.want.heading);
                        self.made += 1;
                        asking = false;
                        State::Here { ped, since: Instant::now(), held: false }
                    }
                    Found::Unsure(n) => {
                        // Not certain which is ours: none is touched.
                        self.failed += 1;
                        asking = false;
                        m.log(&format!("race: {n} people could be the organizer at {:?}: left out for now", o.want.at));
                        State::Failed { since: Instant::now() }
                    }
                    Found::None if since.elapsed() > FIND_FOR => {
                        self.failed += 1;
                        asking = false;
                        m.log(&format!("race: no organizer came at {:?} (model {:016x})", o.want.at, o.want.model));
                        State::Failed { since: Instant::now() }
                    }
                    Found::None => State::Asked { before, since },
                },
                State::Failed { since } if since.elapsed() > RETRY_AFTER => State::Away,
                other => other,
            };
        }
        self.prompts(m, words);
    }

    /// Each held organizer's interaction, with these words (none without);
    /// made again when the game drops it; a press noted once.
    fn prompts(&mut self, m: &Mod, words: Option<&str>) {
        for (i, o) in self.list.iter_mut().enumerate() {
            let ped = match o.state {
                State::Here { ped, held: true, .. } => Some(ped),
                _ => None,
            };
            if let Some(p) = &o.prompt
                && (ped.is_none() || words != Some(p.words.as_str()) || !crate::game_interaction::live(m, p.id))
            {
                crate::game_interaction::remove(m, p.id);
                o.prompt = None;
            }
            if o.prompt.is_none()
                && let (Some(ped), Some(w)) = (ped, words)
                && o.tried.is_none_or(|t| t.elapsed() >= RETRY_PROMPT)
            {
                o.tried = Some(Instant::now());
                o.prompt_failed = false;
                match crate::game_interaction::on(m, ped, w) {
                    Some(id) => o.prompt = Some(Prompt { id, words: w.to_owned(), down: false }),
                    None => {
                        o.prompt_failed = true;
                        self.prompts_failed += 1;
                        if self.prompts_failed == 1 {
                            m.log("race: the game's interaction could not be put on an organizer");
                        }
                    }
                }
            }
            if let Some(p) = &mut o.prompt {
                let now = crate::game_interaction::completed(m, p.id);
                if now && !p.down {
                    m.log(&format!("race: organizer {} pressed", i + 1));
                    self.pressed = Some(i);
                }
                p.down = now;
            }
        }
    }

    /// Each organizer asked for, in order: `"ready"` (standing, held, and
    /// with its interaction where one is asked for), `"failed"` (the person
    /// did not come, or the interaction could not be put on them), or
    /// `"waiting"` (not made yet: far off, or on the way).
    pub(crate) fn states(&self, words: bool) -> Vec<&'static str> {
        self.list
            .iter()
            .map(|o| state_name(&o.state, words, o.prompt.is_some(), o.prompt_failed))
            .collect()
    }

    /// The organizer (its place in the list asked for) whose interaction
    /// was pressed since the last call.
    pub(crate) fn take_pressed(&mut self) -> Option<usize> {
        self.pressed.take()
    }

    /// Which organizer (its place in the list asked for) the player is
    /// focused on now, with how that was seen: the game's interaction
    /// target, its lock-on target, or free aim.
    pub(crate) fn focused(&self, m: &Mod) -> Option<(usize, &'static str)> {
        let peds: Vec<(usize, Guid)> = self
            .list
            .iter()
            .enumerate()
            .filter_map(|(i, o)| if let State::Here { ped, .. } = o.state { Some((i, ped)) } else { None })
            .collect();
        if peds.is_empty() {
            return None;
        }
        let mut target = [0u64; 2];
        let interacting = m
            .call(n::GET_PLAYER_INTERACTION_TARGET_ENTITY, &Args::new().int(0).ptr(target.as_mut_ptr()).bool(false).bool(false))
            .is_some_and(|r| r.bool());
        for &(i, ped) in &peds {
            if interacting && target[0] == ped.low && target[1] == ped.high {
                return Some((i, "interaction"));
            }
            if m.call(n::IS_PLAYER_TARGETTING_ENTITY, &Args::new().int(0).guid(ped).int(0)).is_some_and(|r| r.bool()) {
                return Some((i, "target"));
            }
            if m.call(n::IS_PLAYER_FREE_AIMING_AT_ENTITY, &Args::new().int(0).guid(ped)).is_some_and(|r| r.bool()) {
                return Some((i, "aim"));
            }
        }
        None
    }

    pub(crate) fn clear(&mut self, m: &Mod) {
        for o in self.list.drain(..) {
            o.take_away(m);
        }
        self.pressed = None;
    }

    pub(crate) fn report(&self) -> String {
        let here = self.list.iter().filter(|o| matches!(o.state, State::Here { .. })).count();
        let prompts = self.list.iter().filter(|o| o.prompt.is_some()).count();
        format!(
            "Race organizers: asked {} | here {} | made {} | failed {} | interactions {} (failed {})",
            self.list.len(),
            here,
            self.made,
            self.failed,
            prompts,
            self.prompts_failed
        )
    }
}

/// The model loaded, the peds here noted, and the ped asked for; the noted
/// peds, or None to try again later.
fn ask(m: &Mod, w: &Want) -> Option<HashSet<Guid>> {
    if !world::load_model(m, w.model) {
        return None;
    }
    let before: HashSet<Guid> = crate::pool::ped_snapshot()?.into_iter().collect();
    let at = Vector3::new(w.at[0], w.at[1], w.at[2]);
    world::request_ped(m, w.model, at, w.heading).then_some(before)
}

fn state_name(state: &State, words: bool, prompted: bool, prompt_failed: bool) -> &'static str {
    match state {
        State::Here { held: true, .. } if !words || prompted => "ready",
        State::Here { .. } if prompt_failed => "failed",
        State::Failed { .. } => "failed",
        _ => "waiting",
    }
}

/// What the search for the ped asked for found.
#[derive(Debug, PartialEq)]
enum Found {
    None,
    One(Guid),
    /// More than one could be it.
    Unsure(usize),
}

/// The ped asked for: new since the request, of the model, at the spot, made
/// by this script and by no other part of sixm (another player's copy, the
/// shared people, a spawned one). Only when exactly one is: a passer-by is
/// never this script's, and two that could be are both left alone.
fn find(m: &Mod, w: &Want, before: &HashSet<Guid>) -> Found {
    let Some(now) = crate::pool::ped_snapshot() else { return Found::None };
    let candidates: Vec<Guid> = now
        .into_iter()
        .filter(|g| !before.contains(g))
        .filter(|&g| {
            world::model_of(m, g) == Some(w.model)
                && game::coords(m, g).is_some_and(|c| distance(w.at, c) <= FOUND_WITHIN)
                && m.call(n::DOES_ENTITY_BELONG_TO_THIS_SCRIPT, &Args::new().guid(g).bool(false)).is_some_and(|r| r.bool())
                && !crate::puppets::is_puppet(g)
                && !crate::is_ours(g)
        })
        .collect();
    pick(&candidates)
}

fn pick(candidates: &[Guid]) -> Found {
    match candidates {
        [] => Found::None,
        [one] => Found::One(*one),
        more => Found::Unsure(more.len()),
    }
}

/// Just found: ours, unhurt, keeping to itself, facing its way.
fn settle(m: &Mod, ped: Guid, heading: f32) {
    world::make_obedient(m, ped);
    let _ = game::set_invincible(m, ped, true);
    let _ = m.call(n::SET_PED_CAN_RAGDOLL, &Args::new().guid(ped).int(0));
    let _ = world::set_heading(m, ped, heading);
}

/// Settled on the ground: held there, so no car or player moves it.
fn hold(m: &Mod, ped: Guid, heading: f32) {
    let _ = world::set_heading(m, ped, heading);
    let _ = m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(ped).bool(true));
}

fn take_away(m: &Mod, state: State) {
    if let State::Here { ped, .. } = state
        && world::existence(m, ped) == Some(true)
    {
        world::delete(m, ped, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_organizer_is_ready_only_standing_with_its_interaction() {
        let ped = Guid { low: 1, high: 2 };
        let now = Instant::now();
        let held = State::Here { ped, since: now, held: true };
        assert_eq!(state_name(&held, true, true, false), "ready");
        assert_eq!(state_name(&held, false, false, false), "ready");
        assert_eq!(state_name(&held, true, false, false), "waiting");
        assert_eq!(state_name(&held, true, false, true), "failed");
        assert_eq!(state_name(&State::Here { ped, since: now, held: false }, false, false, false), "waiting");
        assert_eq!(state_name(&State::Failed { since: now }, false, false, false), "failed");
        assert_eq!(state_name(&State::Away, false, false, false), "waiting");
    }

    #[test]
    fn an_organizer_is_taken_only_when_exactly_one_could_be_it() {
        let a = Guid { low: 1, high: 2 };
        let b = Guid { low: 3, high: 4 };
        assert_eq!(pick(&[]), Found::None);
        assert_eq!(pick(&[a]), Found::One(a));
        assert_eq!(pick(&[a, b]), Found::Unsure(2));
    }

    #[test]
    fn organizers_are_read_with_a_default_model_and_heading() {
        let lua = mlua::Lua::new();
        let list: Table = lua
            .load("return {{x=1, y=2, z=3}, {x=4, y=5, z=6, heading=-90, model='0c5b4035'}}")
            .eval()
            .unwrap();
        let w = parse(&list).unwrap();
        assert_eq!(w[0], Want { at: [1.0, 2.0, 3.0], heading: 0.0, model: DEFAULT_MODEL });
        assert_eq!(w[1], Want { at: [4.0, 5.0, 6.0], heading: 270.0, model: 0x0c5b_4035 });
        let bad: Table = lua.load("return {{x=1, y=2}}").eval().unwrap();
        assert!(parse(&bad).is_err());
        let bad: Table = lua.load("return {{x=1, y=2, z=3, model='zz'}}").eval().unwrap();
        assert!(parse(&bad).is_err());
    }
}
