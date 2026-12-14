//! The sky camera: up into the sky, across, and back down onto the player,
//! for a long teleport ([`crate::tp`]) and a switch to another server.
//!
//! A script camera of the title's own kind `DEFAULT_SCRIPTED_CAMERA` does
//! it, moved here every frame along [`shot`]. Checked in game 2026-12-14:
//! - CREATE_CAMERA (title+0x3CCFE80) takes the kind's hash and gives a
//!   handle, or -1;
//! - SET_CAM_ROT, like GET_CAM_ROT, is in radians (x pitch, z heading);
//! - IS_CAM_RENDERING says false even while the camera shows: what shows is
//!   read from GET_FINAL_RENDERED_CAM_COORD instead;
//! - the title makes and shows script cameras only while the byte at
//!   [`READY`] is 1 (title+0x5A734C6 and title+0x5B7ECDA test it). The title
//!   sets it at the end of its start-up (title+0x670E67), which this port's
//!   start skips, and other systems test it too: it is set for the length of
//!   one camera call at a time ([`with_ready`]), never left set.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Mod, Vector3, game, script::camera, script::entity};

use crate::script_markers::joaat;

/// The ready byte (see the module doc).
const READY: usize = 0xAB7_F998;
/// The camera's three heights above the ground (m), low to high. Clear of
/// where a trip carries the player ([`crate::tp`]: 600 m up, then 200 and
/// 80 m while it looks for the ground): from the top the player is a speck
/// far below, never in front of the camera.
const STEPS: [f32; 3] = [45.0, 300.0, 1000.0];
/// How long each step of the climb and of the drop is shown.
const STEP: Duration = Duration::from_millis(850);
/// The first step eases from the player's view; the pan across.
const EASE_UP: Duration = Duration::from_millis(900);
const TRAVEL: Duration = Duration::from_millis(3500);
/// Back into the game's camera at the end, and when cut short.
const EASE_BACK: i32 = 1000;
const EASE_ABORT: i32 = 400;
/// Nearly straight down: straight down has no heading.
const DOWN: f32 = -1.553;
const FOV: f32 = 50.0;
/// At the bottom, the hand back waits up to this long for the player to stand
/// ([`crate::tp::grounded`]) and the game's camera to come down to them
/// (within [`NEAR_VIEW`] m), so no fall shows.
const WAIT_GROUND: Duration = Duration::from_secs(8);
const NEAR_VIEW: f32 = 12.0;
/// Nothing holds the sky this long: back to the game's camera.
const WATCHDOG: Duration = Duration::from_secs(45);
/// A server switch: how long after joining a move (as the save resource's)
/// may still start, and how long the join may take.
const SWITCH_SETTLE: Duration = Duration::from_secs(7);
const SWITCH_LIMIT: Duration = Duration::from_secs(25);
/// Turned off by this file in sixm's folder.
const OFF_FILE: &str = "no-skycam.txt";

/// Where the camera is and where it looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shot {
    pub pos: [f32; 3],
    /// Radians: pitch (up is positive) and heading.
    pub pitch: f32,
    pub heading: f32,
}

/// What the camera is doing, from when.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase {
    /// From the player's view `start` up above `at`, in three steps.
    Rise { start: Shot, at: [f32; 3] },
    /// Across at the top, from `from` to above `to`.
    Travel { from: [f32; 3], to: [f32; 3] },
    /// Still, where it is.
    Hold { at: [f32; 3] },
    /// Down onto `at` in three steps, then back into the game's camera.
    Land { at: [f32; 3] },
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn above(at: [f32; 3], up: f32) -> [f32; 3] {
    [at[0], at[1], at[2] + up]
}

/// The shortest turn from heading `a` to `b`, `t` of the way.
fn turn(a: f32, b: f32, t: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let d = (b - a + PI).rem_euclid(TAU) - PI;
    a + d * t
}

/// The camera `t` into `phase`, looking along `heading` once it looks down.
pub(crate) fn shot(phase: &Phase, t: Duration, heading: f32) -> Shot {
    let s = t.as_secs_f32();
    let step = STEP.as_secs_f32();
    let down = |pos| Shot {
        pos,
        pitch: DOWN,
        heading,
    };
    match *phase {
        Phase::Rise { start, at } => {
            let ease = EASE_UP.as_secs_f32();
            if s < ease {
                let k = smooth(s / ease);
                let to = above(at, STEPS[0]);
                Shot {
                    pos: [
                        mix(start.pos[0], to[0], k),
                        mix(start.pos[1], to[1], k),
                        mix(start.pos[2], to[2], k),
                    ],
                    pitch: mix(start.pitch, DOWN, k),
                    heading: turn(start.heading, heading, k),
                }
            } else {
                // A cut up a step at a time, drifting up a little within each
                // step but the top.
                let into = (s - ease) / step;
                let i = (into as usize).min(STEPS.len() - 1);
                let within = if i == STEPS.len() - 1 {
                    0.0
                } else {
                    into.fract()
                };
                down(above(at, STEPS[i] * (1.0 + 0.06 * within)))
            }
        }
        Phase::Travel { from, to } => {
            let k = smooth(s / TRAVEL.as_secs_f32());
            let to = above(to, STEPS[2]);
            down([
                mix(from[0], to[0], k),
                mix(from[1], to[1], k),
                mix(from[2], to[2], k),
            ])
        }
        Phase::Hold { at } => down(at),
        Phase::Land { at } => {
            let i = ((s / step) as usize).min(STEPS.len() - 1);
            let within = (s / step - i as f32).clamp(0.0, 1.0);
            down(above(at, STEPS[STEPS.len() - 1 - i] * (1.0 - 0.1 * within)))
        }
    }
}

/// Whether `phase` has run its course `t` in: the top is reached, the pan is
/// over, the last step down is shown. A hold never ends by itself.
pub(crate) fn done(phase: &Phase, t: Duration) -> bool {
    match phase {
        // The top shows for a step before the climb is over.
        Phase::Rise { .. } => t >= EASE_UP + STEP * 3,
        Phase::Travel { .. } => t >= TRAVEL,
        Phase::Hold { .. } => false,
        Phase::Land { .. } => t >= STEP * 3,
    }
}

/// What comes after a phase that is done: the top holds, a landing hands
/// back to the game's camera (`None`).
pub(crate) fn after(phase: &Phase, last: Shot) -> Option<Phase> {
    match phase {
        Phase::Rise { .. } | Phase::Travel { .. } => Some(Phase::Hold { at: last.pos }),
        Phase::Hold { .. } => Some(*phase),
        Phase::Land { .. } => None,
    }
}

/// Whether the switch's screen effects show `t` into `phase`: as the view
/// leaves the player and in the last step down to them (and on through the
/// hand back), never while it is up, so the sky shows.
pub(crate) fn effect_wanted(phase: &Phase, t: Duration) -> bool {
    match phase {
        Phase::Rise { .. } => t < EASE_UP + Duration::from_millis(150),
        Phase::Land { .. } => t >= STEP * 2,
        Phase::Travel { .. } | Phase::Hold { .. } => false,
    }
}

/// The switch's sound events (`switch_fx::sound`) of `phase`, by when in it
/// they are posted: a whoosh leaving, a hit on each cut, the camera moving
/// across. "Out" goes with the hand back.
pub(crate) fn cues(phase: &Phase) -> &'static [(Duration, &'static str)] {
    const RISE: &[(Duration, &str)] = &[
        (Duration::ZERO, "In"),
        (EASE_UP.saturating_add(STEP), "Hit_1"),
        (EASE_UP.saturating_add(STEP.saturating_mul(2)), "Hit_2"),
    ];
    const TRAVEL: &[(Duration, &str)] = &[(Duration::ZERO, "Camera_Move")];
    const LAND: &[(Duration, &str)] = &[(STEP, "Hit_1"), (STEP.saturating_mul(2), "Hit_2")];
    match phase {
        Phase::Rise { .. } => RISE,
        Phase::Travel { .. } => TRAVEL,
        Phase::Land { .. } => LAND,
        Phase::Hold { .. } => &[],
    }
}

/// The cues of `phase` due after `heard` (none heard yet: `None`) up to `t`.
pub(crate) fn due(
    phase: &Phase,
    heard: Option<Duration>,
    t: Duration,
) -> impl Iterator<Item = &'static str> {
    cues(phase)
        .iter()
        .filter(move |(at, _)| heard.is_none_or(|h| *at > h) && *at <= t)
        .map(|(_, name)| *name)
}

fn post(name: &str) {
    crate::switch_fx::sound(name, 0, -1);
}

#[derive(Clone, Copy, Debug)]
struct Sky {
    cam: i32,
    phase: Phase,
    since: Instant,
    /// When it went up, for [`WATCHDOG`].
    started: Instant,
    heading: f32,
    last: Shot,
    /// A server switch holds the sky until the new server is joined.
    switch: Option<Switch>,
    /// A drop asked for before the climb or the pan was over: it starts
    /// once they are, never from halfway across.
    land_at: Option<[f32; 3]>,
    /// A trip cut short: down onto the player once it has taken them back.
    back: bool,
    /// Handed back to the game's camera then: the camera goes once the ease
    /// is over.
    ending: Option<Instant>,
    /// The switch's screen effects are on ([`effect_wanted`]).
    effect: bool,
    /// The phase (by its start) whose cues were heard, up to when.
    heard: Option<(Instant, Duration)>,
}

#[derive(Clone, Copy, Debug)]
struct Switch {
    asked: Instant,
    joined: Option<Instant>,
}

static SKY: Mutex<Option<Sky>> = Mutex::new(None);
/// A server switch asked for, to begin at the next tick.
static SWITCHING: Mutex<bool> = Mutex::new(false);
/// `skycam test`: up, then down where the player stands.
static TEST: Mutex<Option<Instant>> = Mutex::new(None);

fn sky() -> MutexGuard<'static, Option<Sky>> {
    SKY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn off_file(m: &Mod) -> PathBuf {
    m.data_dir().join(OFF_FILE)
}

/// Whether the player has the sky camera on.
pub fn enabled(m: &Mod) -> bool {
    !off_file(m).exists()
}

/// Whether the camera is in the sky (not handing back).
pub fn up() -> bool {
    sky().is_some_and(|s| s.ending.is_none())
}

/// F9's `skycam`.
pub fn command(m: &Mod, args: &[&str]) -> Result<String, String> {
    match args.first().copied() {
        None | Some("status") => Ok(format!(
            "sky camera: {} (skycam on|off; skycam test shows it here)",
            if enabled(m) { "on" } else { "off" }
        )),
        Some("on") => {
            let _ = std::fs::remove_file(off_file(m));
            Ok("sky camera on: long teleports and server switches go through the sky".into())
        }
        Some("off") => {
            std::fs::write(
                off_file(m),
                "The sky camera is off while this file is here.\n",
            )
            .map_err(|e| e.to_string())?;
            cancel(m);
            Ok("sky camera off".into())
        }
        Some("test") => {
            let me = game::player_ped(m).ok_or("no player")?;
            let at = entity::get_entity_coords(m, me, true).ok_or("no position")?;
            if !rise_anyway(m, at) {
                return Err("the game made no camera (see the log)".into());
            }
            *TEST.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
            Ok("sky camera: up and back down here".into())
        }
        Some("fx") => crate::switch_fx::command(m, &args[1..]),
        Some("sound") => crate::switch_fx::sound_command(&args[1..]),
        Some("clear") => {
            cancel(m);
            Ok(crate::switch_fx::clear(m))
        }
        Some("stop") => {
            cancel(m);
            Ok("sky camera: back to the game's camera".into())
        }
        _ => Err("skycam [on|off|status|test|fx|sound|clear|stop]".into()),
    }
}

/// Runs `f` with the ready byte set, then puts back what it was.
pub(crate) fn with_ready<T>(f: impl FnOnce() -> T) -> T {
    let at = crate::pool::title()
        .map(|t| t + READY)
        .filter(|a| crate::pool::readable(*a, 1));
    let Some(at) = at else { return f() };
    // SAFETY: a byte in the title's writable data, readable just above; the
    // game thread is the one here, as for every native call.
    let was = unsafe { std::ptr::read_volatile(at as *const u8) };
    unsafe { std::ptr::write_volatile(at as *mut u8, 1) };
    let out = f();
    unsafe { std::ptr::write_volatile(at as *mut u8, was) };
    out
}

fn vector(p: [f32; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

fn xyz(v: Vector3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

fn apply(m: &Mod, cam: i32, s: Shot) {
    with_ready(|| {
        let _ = camera::set_cam_coord(m, cam, vector(s.pos), false);
        let _ = camera::set_cam_rot(m, cam, Vector3::new(s.pitch, 0.0, s.heading), 2, false);
    });
}

/// What the player sees now.
fn view(m: &Mod) -> Option<Shot> {
    let pos = camera::get_final_rendered_cam_coord(m)?;
    let rot = camera::get_final_rendered_cam_rot(m, 2)?;
    [pos.x, pos.y, pos.z, rot.x, rot.z]
        .iter()
        .all(|c| c.is_finite())
        .then_some(Shot {
            pos: xyz(pos),
            pitch: rot.x,
            heading: rot.z,
        })
}

/// Up from the player's view, above `at`. Called before the player is
/// moved: the camera takes over at once, from where the view is now. With
/// the camera already up (a server switch, then the save resource's move) it
/// stays up. False: it is off, or the game made no camera.
pub fn rise(m: &Mod, at: Vector3) -> bool {
    enabled(m) && rise_anyway(m, at)
}

fn rise_anyway(m: &Mod, at: Vector3) -> bool {
    if up() {
        return true;
    }
    // One still handing back goes before a new one.
    stop(m);
    let Some(start) = view(m) else { return false };
    let cam =
        with_ready(|| camera::create_camera(m, joaat("DEFAULT_SCRIPTED_CAMERA") as i32, true))
            .unwrap_or(-1);
    if cam == -1 || cam == 0 {
        m.log(&format!("skycam: the game made no camera ({cam})"));
        return false;
    }
    with_ready(|| {
        let _ = camera::set_cam_fov(m, cam, FOV);
        let _ = camera::set_cam_active(m, cam, true);
    });
    apply(m, cam, start);
    // No ease: the game's view is about to leave with the player.
    with_ready(|| camera::render_script_cams(m, true, false, 0, true, false, 0));
    crate::switch_fx::play(m);
    let now = Instant::now();
    *sky() = Some(Sky {
        cam,
        phase: Phase::Rise { start, at: xyz(at) },
        since: now,
        started: now,
        heading: start.heading,
        last: start,
        switch: None,
        land_at: None,
        back: false,
        ending: None,
        effect: true,
        heard: None,
    });
    true
}

/// Across to above `to`, once up.
pub fn travel(to: Vector3) {
    if let Some(s) = sky().as_mut().filter(|s| s.ending.is_none()) {
        s.phase = Phase::Travel {
            from: s.last.pos,
            to: xyz(to),
        };
        s.since = Instant::now();
        s.started = s.since;
        s.switch = None;
        s.land_at = None;
        s.back = false;
    }
}

/// A trip cut short, going back to `from`: across to above it, and down onto
/// the player once the trip is over.
pub fn back(from: Vector3) {
    travel(from);
    if let Some(s) = sky().as_mut().filter(|s| s.ending.is_none()) {
        s.back = true;
    }
}

/// Down onto `at`, then back into the game's camera.
pub fn land(m: &Mod, at: Vector3) {
    let heading = gameplay_heading(m);
    if let Some(s) = sky().as_mut().filter(|s| s.ending.is_none()) {
        s.switch = None;
        s.back = false;
        let now = Instant::now();
        if matches!(s.phase, Phase::Rise { .. } | Phase::Travel { .. })
            && !done(&s.phase, now - s.since)
        {
            s.land_at = Some(xyz(at));
            return;
        }
        drop_onto(s, xyz(at), heading, now);
    }
}

fn drop_onto(s: &mut Sky, at: [f32; 3], heading: Option<f32>, now: Instant) {
    s.phase = Phase::Land { at };
    s.since = now;
    s.land_at = None;
    // Looking the way the game's camera does, behind the player, so the hand
    // back doesn't turn the view.
    if let Some(h) = heading {
        s.heading = h;
    }
}

fn gameplay_heading(m: &Mod) -> Option<f32> {
    camera::get_gameplay_cam_rot(m, 2)
        .map(|r| r.z)
        .filter(|h| h.is_finite())
}

/// Back to the game's camera quickly: a trip that was cut short.
pub fn abort(m: &Mod) {
    if let Some(s) = sky().as_mut().filter(|s| s.ending.is_none()) {
        s.ending = Some(Instant::now());
    } else {
        return;
    }
    with_ready(|| camera::render_script_cams(m, false, true, EASE_ABORT, true, false, 0));
    post("Out");
    crate::switch_fx::stop(m);
}

/// Back to the game's camera at once, the camera gone, nothing waiting.
pub fn cancel(m: &Mod) {
    stop(m);
    *SWITCHING.lock().unwrap_or_else(PoisonError::into_inner) = false;
    *TEST.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Back to the game's camera at once and the camera gone; for sixm
/// unloading too.
pub fn stop(m: &Mod) {
    let Some(s) = sky().take() else { return };
    crate::switch_fx::stop(m);
    with_ready(|| {
        if s.ending.is_none() {
            let _ = camera::render_script_cams(m, false, false, 0, true, false, 0);
        }
        let _ = camera::destroy_cam(m, s.cam, false);
    });
}

/// A switch to another server begins (the old one is left next): up, and
/// held there until the new one is joined.
pub fn switching() {
    *SWITCHING.lock().unwrap_or_else(PoisonError::into_inner) = true;
}

/// Whether the player stands, and how far the game's camera is from them.
fn ready_to_hand_back(m: &Mod) -> (bool, Option<f32>) {
    let off = here(m)
        .zip(camera::get_gameplay_cam_coord(m))
        .map(|(p, c)| p.distance(c))
        .filter(|d| d.is_finite());
    (crate::tp::grounded(), off)
}

fn here(m: &Mod) -> Option<Vector3> {
    game::player_ped(m).and_then(|me| entity::get_entity_coords(m, me, true))
}

pub fn tick(m: &Mod) {
    let now = Instant::now();
    if std::mem::take(&mut *SWITCHING.lock().unwrap_or_else(PoisonError::into_inner))
        && let Some(at) = here(m)
        && rise(m, at)
        && let Some(s) = sky().as_mut()
    {
        s.switch = Some(Switch {
            asked: now,
            joined: None,
        });
    }
    let test = *TEST.lock().unwrap_or_else(PoisonError::into_inner);
    if test
        .is_some_and(|at| now.duration_since(at) > EASE_UP + STEP * 3 + Duration::from_millis(1000))
    {
        *TEST.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Some(at) = here(m) {
            land(m, at);
        }
    }
    let Some(mut s) = *sky() else { return };
    if let Some(since) = s.ending {
        if now.duration_since(since) > Duration::from_millis(EASE_BACK as u64 + 300) {
            stop(m);
        }
        return;
    }
    if now.duration_since(s.started) > WATCHDOG {
        m.log("skycam: held too long; back to the game's camera");
        abort(m);
        return;
    }
    if let Some(sw) = s.switch.as_mut() {
        if sw.joined.is_none() && crate::net::joined() {
            sw.joined = Some(now);
        }
        // Joined, and no move came (as the save resource's): down here.
        let settled = sw
            .joined
            .is_some_and(|j| now.duration_since(j) >= SWITCH_SETTLE)
            && !crate::tp::busy();
        if (settled || now.duration_since(sw.asked) >= SWITCH_LIMIT)
            && let Some(at) = here(m)
        {
            *sky() = Some(s);
            land(m, at);
            return;
        }
    }
    if done(&s.phase, now.duration_since(s.since)) {
        match after(&s.phase, s.last) {
            Some(next) if next != s.phase => {
                s.phase = next;
                s.since = now;
            }
            Some(_) => {}
            None => {
                let waited = now.duration_since(s.since).saturating_sub(STEP * 3);
                let (standing, off) = ready_to_hand_back(m);
                if !(standing && off.is_some_and(|d| d <= NEAR_VIEW)) && waited < WAIT_GROUND {
                    // Hold the last shot.
                    *sky() = Some(s);
                    return;
                }
                m.log(&format!(
                    "skycam: back to the game's camera after waiting {} ms (standing {standing}, view {off:?} m from the player)",
                    waited.as_millis()
                ));
                s.ending = Some(now);
                *sky() = Some(s);
                with_ready(|| {
                    camera::render_script_cams(m, false, true, EASE_BACK, true, false, 0)
                });
                post("Out");
                return;
            }
        }
    }
    if matches!(s.phase, Phase::Hold { .. }) {
        if let Some(at) = s.land_at {
            drop_onto(&mut s, at, gameplay_heading(m), now);
        } else if s.back
            && !crate::tp::busy()
            && let Some(at) = here(m)
        {
            s.back = false;
            drop_onto(&mut s, xyz(at), gameplay_heading(m), now);
        }
    }
    let want = effect_wanted(&s.phase, now.duration_since(s.since));
    if want != s.effect {
        s.effect = want;
        if want {
            crate::switch_fx::play(m);
        } else {
            crate::switch_fx::stop(m);
        }
    }
    let t = now.duration_since(s.since);
    let heard = s
        .heard
        .filter(|(since, _)| *since == s.since)
        .map(|(_, h)| h);
    due(&s.phase, heard, t).for_each(post);
    s.heard = Some((s.since, t));
    let next = shot(&s.phase, now.duration_since(s.since), s.heading);
    apply(m, s.cam, next);
    s.last = next;
    *sky() = Some(s);
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Shot = Shot {
        pos: [10.0, 20.0, 31.5],
        pitch: -0.2,
        heading: 1.0,
    };
    const AT: [f32; 3] = [10.0, 22.0, 30.0];

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn rise() -> Phase {
        Phase::Rise {
            start: START,
            at: AT,
        }
    }

    #[test]
    fn the_climb_starts_at_the_players_view_and_ends_at_the_top() {
        assert_eq!(shot(&rise(), ms(0), 1.0), START);
        let first = shot(&rise(), EASE_UP, 1.0);
        assert_eq!(first.pos, [10.0, 22.0, 30.0 + STEPS[0]]);
        assert_eq!(first.pitch, DOWN);
        let top = shot(&rise(), EASE_UP + STEP * 2 + STEP / 2, 1.0);
        assert_eq!(top.pos, [10.0, 22.0, 30.0 + STEPS[2]]);
        assert!(done(&rise(), EASE_UP + STEP * 3) && !done(&rise(), EASE_UP + STEP * 2));
    }

    #[test]
    fn the_climb_moves_smoothly_and_only_cuts_between_steps() {
        let mut last = shot(&rise(), ms(0), 1.0);
        let mut cuts = 0;
        for i in 1..=((EASE_UP + STEP * 3).as_millis() as u64 / 16) {
            let now = shot(&rise(), ms(i * 16), 1.0);
            let jump = (now.pos[2] - last.pos[2]).abs();
            if jump > 20.0 {
                cuts += 1;
            } else {
                assert!(jump < 3.0, "a jump of {jump} m at {} ms", i * 16);
            }
            last = now;
        }
        assert_eq!(cuts, 2, "one cut to each higher step");
    }

    #[test]
    fn the_pan_ends_above_the_destination() {
        let to = [900.0, -400.0, 12.0];
        let pan = Phase::Travel {
            from: [10.0, 22.0, 630.0],
            to,
        };
        assert_eq!(shot(&pan, ms(0), 1.0).pos, [10.0, 22.0, 630.0]);
        assert_eq!(
            shot(&pan, TRAVEL, 1.0).pos,
            [900.0, -400.0, 12.0 + STEPS[2]]
        );
        assert!(done(&pan, TRAVEL));
    }

    #[test]
    fn the_drop_comes_down_a_step_at_a_time_onto_the_player() {
        let land = Phase::Land { at: AT };
        assert_eq!(shot(&land, ms(0), 2.0).pos[2], 30.0 + STEPS[2]);
        assert_eq!(shot(&land, STEP, 2.0).pos[2], 30.0 + STEPS[1]);
        let last = shot(&land, STEP * 2 + STEP / 2, 2.0);
        assert!((last.pos[2] - (30.0 + STEPS[0] * 0.95)).abs() < 0.5);
        assert_eq!(last.heading, 2.0);
        assert!(done(&land, STEP * 3) && !done(&land, STEP * 2));
        assert_eq!(after(&land, last), None, "a landing hands back");
    }

    #[test]
    fn the_top_holds_until_told_where_to_go() {
        let top = shot(&rise(), EASE_UP + STEP * 3, 1.0);
        let hold = after(&rise(), top).unwrap();
        assert_eq!(hold, Phase::Hold { at: top.pos });
        assert!(!done(&hold, Duration::from_secs(600)));
        assert_eq!(after(&hold, top), Some(hold));
    }

    #[test]
    fn the_camera_keeps_clear_of_where_a_trip_carries_the_player() {
        // tp.rs: HIGH 600 m, MID 200 m, LOW 80 m above the ground.
        for carried in [600.0_f32, 200.0, 80.0] {
            assert!(
                STEPS.iter().all(|h| (h - carried).abs() >= 35.0),
                "{carried}"
            );
        }
        // The player far below the top.
        const { assert!(STEPS[2] - 600.0 >= 300.0) };
    }

    #[test]
    fn the_effects_show_only_leaving_and_coming_back() {
        assert!(effect_wanted(&rise(), ms(0)) && effect_wanted(&rise(), EASE_UP));
        assert!(!effect_wanted(&rise(), EASE_UP + STEP));
        let pan = Phase::Travel { from: AT, to: AT };
        assert!(!effect_wanted(&pan, ms(0)) && !effect_wanted(&Phase::Hold { at: AT }, ms(0)));
        let land = Phase::Land { at: AT };
        assert!(!effect_wanted(&land, STEP) && effect_wanted(&land, STEP * 2 + ms(1)));
    }

    #[test]
    fn each_cue_is_heard_once_and_with_its_cut() {
        let all: Vec<_> = due(&rise(), None, EASE_UP + STEP * 3).collect();
        assert_eq!(all, ["In", "Hit_1", "Hit_2"]);
        assert_eq!(due(&rise(), None, ms(0)).collect::<Vec<_>>(), ["In"]);
        assert_eq!(due(&rise(), Some(ms(0)), EASE_UP + STEP - ms(1)).count(), 0);
        assert_eq!(
            due(&rise(), Some(EASE_UP), EASE_UP + STEP).collect::<Vec<_>>(),
            ["Hit_1"]
        );
        // A cue is where the shot cuts.
        let before = shot(&rise(), EASE_UP + STEP - ms(1), 1.0).pos[2];
        let after = shot(&rise(), EASE_UP + STEP, 1.0).pos[2];
        assert!(after - before > 20.0);
        let land = Phase::Land { at: AT };
        assert_eq!(
            due(&land, None, STEP * 3).collect::<Vec<_>>(),
            ["Hit_1", "Hit_2"]
        );
        assert_eq!(
            due(&Phase::Travel { from: AT, to: AT }, None, ms(0)).collect::<Vec<_>>(),
            ["Camera_Move"]
        );
    }

    #[test]
    fn the_view_turns_the_short_way_round() {
        use std::f32::consts::PI;
        let t = turn(PI - 0.1, -PI + 0.1, 0.5);
        assert!((t - PI).abs() < 1e-4, "{t}");
    }
}
