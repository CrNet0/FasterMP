//! /tp: local streaming stages are private. A seated driver publishes one
//! stationary ground pose until a verified landing. A rider follows a single
//! correction of the exact shared car, never another player's airborne pose.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Guid, Mod, Vector3, game, natives as n, script::entity};
use larp_net::{Client, PlayerState, View, flags};

use crate::{net, objects, world};
#[path = "tp_target.rs"]
mod target;
#[path = "tp_follow.rs"]
mod follow;

/// How high above the ground the trip goes (m).
const HIGH: f32 = 600.0;
/// How long above where we were, above where we go, and set down there
/// before we are let go.
const LEAVE: Duration = Duration::from_secs(3);
const APPROACH: Duration = Duration::from_secs(5);
const LAND: Duration = Duration::from_millis(2500);
/// After landing, how long before others' things are made again.
const SETTLE: Duration = Duration::from_secs(6);
/// A trip shorter than this (m) goes straight there.
const NEAR: f32 = 150.0;
/// A rider who is not out of the car by then stays in it.
const GET_OUT: Duration = Duration::from_secs(2);


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seat {
    car: Guid,
    id: u32,
    owner: u32,
    epoch: u32,
    model: u64,
    seat: i8,
}

impl Seat {
    fn read(m: &Mod, view: &View, me: Guid) -> Option<Self> {
        let car = world::vehicle_of(m, me)?;
        let id = objects::object_id_for_vehicle(car)?;
        let o = view.objects.get(&id)?;
        let seat = world::seat_of(m, me, car)?;
        if o.kind != larp_net::ObjectKind::Vehicle || world::model_of(m, car) != Some(o.model)
            || !alive(m, car) || !authority(view.id, o.owner, seat) { return None; }
        if seat >= 0 {
            let (d, at) = view.states.get(&o.owner)?;
            if !view.players.contains_key(&o.owner) || at.elapsed() >= Duration::from_secs(2)
                || d.seat_parent != id || d.vehicle != o.model || d.seat != -1
                || d.flags & (flags::DRIVER | flags::DEAD) != flags::DRIVER { return None; }
        }
        Some(Self { car, id, owner: o.owner, epoch: o.owner_epoch, model: o.model, seat })
    }
}

fn authority(me: Option<u32>, owner: u32, seat: i8) -> bool {
    me.is_some_and(|me| (seat == -1 && me == owner) || (seat >= 0 && me != owner))
}

fn alive(m: &Mod, g: Guid) -> bool {
    world::exists(m, g) && m.call(n::IS_ENTITY_DEAD, &Args::new().guid(g)).is_some_and(|r| !r.bool())
}

#[derive(Clone, Copy, PartialEq)]
enum Stage { Leaving, Above, Landing, Returning, Settling }

#[derive(Clone, Copy)]
struct Body { guid: Guid, model: u64 }

#[derive(Clone, Copy)]
struct Held {
    me: Guid,
    body: Body,
    seat: Option<Seat>,
    // Only departures have a public placeholder. A follower never publishes a car.
    public: Option<PlayerState>,
    from: Vector3,
    to: Vector3,
    clearance: f32,
    adjusted: bool,
    stage: Stage,
    started: Instant,
    since: Instant,
    released: bool,
    detached: Option<Body>,
    rescued: bool,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);
static EXIT: Mutex<Option<(Guid, Guid, Vector3, Instant)>> = Mutex::new(None);
static RIDDEN: Mutex<Option<(Seat, follow::Seen)>> = Mutex::new(None);

fn held() -> std::sync::MutexGuard<'static, Option<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn busy() -> bool {
    held().is_some() || EXIT.lock().unwrap_or_else(PoisonError::into_inner).is_some()
}

fn freeze(m: &Mod, g: Guid, on: bool) -> bool {
    m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(g).bool(on)).is_some()
        && entity::is_entity_frozen(m, g) == Some(on)
}

fn altitude(m: &Mod, g: Guid) -> Option<f32> {
    if entity::has_collision_loaded_around_entity(m, g) != Some(true) { return None; }
    m.call(n::GET_ENTITY_HEIGHT_ABOVE_GROUND, &Args::new().guid(g).bool(false))
        .map(|r| r.float()).filter(|h| h.is_finite() && *h >= -0.25)
}

fn high(at: Vector3) -> Vector3 {
    Vector3::new(at.x, at.y, at.z + HIGH)
}

fn v3(p: [f32; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

/// Goes to the player named by `who`: an id (`2`, `#2`) or the start of a name.
pub fn go(m: &Mod, who: &str) -> Result<String, String> {
    let v = net::view().ok_or("not connected")?;
    let id = target::resolve(who,v.id,v.players.values().map(|p|(p.id,p.name.as_str())))?;
    let player = v.players.get(&id).ok_or("That player is no longer visible.")?;
    let (s, received) = v.states.get(&id).ok_or("Player is visible, but no position has arrived yet.")?;
    if busy() { return Err("still teleporting".into()); }
    if s.flags & (flags::DEAD | flags::IN_AIR | flags::JUMPING | flags::RAGDOLL) != 0 {
        return Err("wait until they are on the ground".into());
    }
    // Clear of what they are in: a helicopter's rotor reaches past 2 m.
    let clearance = if s.flags & larp_net::flags::IN_VEHICLE == 0 {
        target::ON_FOOT
    } else if crate::flight::flies(m, s.vehicle) {
        target::BY_AIRCRAFT
    } else {
        target::BY_CAR
    };
    let [x,y,z]=target::destination(s.pos,received.elapsed(),clearance)?;
    let to=Vector3::new(x,y,z);
    start(m, to, &format!("#{}", player.id))?;
    Ok(format!("teleporting to {} (#{})", player.name, player.id))
}


fn start(m: &Mod, to: Vector3, what: &str) -> Result<(), String> {
    if busy() { return Err("still teleporting".into()); }
    let me = game::player_ped(m).ok_or("no player")?;
    crate::ride::clear_pending();
    *RIDDEN.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let mut seat = None;
    if game::in_any_vehicle(m, me) != Some(false) {
        let car = world::vehicle_of(m, me).ok_or("wait for a confirmed seat")?;
        let view = net::view().ok_or("not connected")?;
        let index = world::seat_of(m, me, car).ok_or("wait for a confirmed seat")?;
        if index >= 0 || !crate::ride::we_drive(m, Some(&view), me, car) {
            world::stop(m, me).ok_or("could not leave the car")?;
            *EXIT.lock().unwrap_or_else(PoisonError::into_inner) = Some((me, car, to, Instant::now()));
            return Ok(());
        }
        // A pending Take still needs normal net ticks and proximity.
        let exact = Seat::read(m, &view, me).filter(|s| s.car == car && s.seat == -1)
            .ok_or("wait for ownership of this shared car, then retry /tp")?;
        seat = Some(exact);
    }
    depart(m, me, seat, to)?;
    m.log(&format!("tp: to {what} at {to}"));
    Ok(())
}

fn stationary(mut s: PlayerState, time: u32) -> PlayerState {
    s.time = time;
    s.velocity = [0.; 3];
    s.speed = 0.;
    s.driver_inputs = None;
    s.flags &= flags::ENGINE | flags::DRIVER | flags::IN_VEHICLE;
    if s.vehicle == 0 { s.aim = [0.; 3]; } else { s.aim[1] = 0.; }
    s
}

fn depart(m: &Mod, me: Guid, seat: Option<Seat>, to: Vector3) -> Result<(), String> {
    let rider = seat.is_some_and(|s| s.seat >= 0);
    let g = seat.map_or(me, |s| s.car);
    let from = game::coords(m, g).ok_or("no position")?;
    let model = world::model_of(m, g).ok_or("no model")?;
    if !alive(m, me) || !alive(m, g) || !from.distance(to).is_finite()
        || ![to.x, to.y, to.z].iter().all(|c| c.abs() < 100_000.)
        || entity::is_entity_frozen(m, g) != Some(false) {
        return Err("cannot move safely".into());
    }
    let clearance = altitude(m, g).filter(|h| *h <= 2.0).ok_or("wait for loaded ground")?;
    let public = if rider { None } else {
        let s = net::player_state(m, 0, None).ok_or("no departure state")?;
        let same = match seat {
            Some(seat) => s.seat_parent == seat.id && s.vehicle == model && s.seat == -1,
            None => s.vehicle == 0 && game::in_any_vehicle(m, me) == Some(false),
        };
        if s.flags & flags::DEAD != 0 || !same { return Err("seat changed".into()); }
        Some(stationary(s, 0))
    };
    let far = from.distance(to) >= NEAR;
    let stage = if far && !rider { Stage::Leaving } else { Stage::Landing };
    let now = Instant::now();
    let mut h = Held { me, body: Body { guid: g, model }, seat, public, from, to, clearance,
        adjusted: false, stage, started: now, since: now, released: false, detached: None, rescued: false };
    // No stage starts without a positive freeze readback. A dispatch whose
    // readback failed may still need undoing at the verified origin.
    if !freeze(m, g, true) || !place(m, g, if stage == Stage::Leaving { high(from) } else { to }) {
        if !finish(m, &mut h, true) { *held() = Some(h); }
        return Err("could not confirm teleport; returning".into());
    }
    crate::ride::clear_pending();
    if far { crate::puppets::purge_streamed_but(m, seat.map(|s| s.car)); }
    *held() = Some(h);
    Ok(())
}

/// Called with NET held. Never take NET here or sample the streaming stages.
/// Outer None: ordinary sampling. Inner None: unsafe to publish this tick.
pub(crate) fn public_state(m: &Mod, time: u32, client: Option<&Client>) -> Option<Option<PlayerState>> {
    let h = (*held())?;
    if h.stage == Stage::Settling { return None; }
    if h.stage == Stage::Returning { return Some(None); }
    let s = stationary(h.public?, time);
    if game::player_ped(m) != Some(h.me) || !alive(m, h.me) { return Some(None); }
    if let Some(seat) = h.seat {
        let Some(c) = client else { return Some(None) };
        if Seat::read(m, &c.view(), h.me) != Some(seat) { return Some(None); }
        objects::hold_car(c, seat.id, s);
    }
    Some(Some(s))
}

/// Only the exact shared object has a ground-only stream on the previous
/// build. Its driver's player stream may show all the airborne stages.
pub fn watch(m: &Mod, view: &View) {
    let current = (|| {
        let me = game::player_ped(m)?;
        let seat = Seat::read(m, view, me).filter(|s| s.seat >= 0)?;
        let (s, at) = view.object_states.get(&seat.id)?;
        if s.vehicle != seat.model || crate::damage::wrecked(s)
            || !objects::current_motion(seat.id, seat.owner, seat.epoch, *at) { return None; }
        Some((me, seat, follow::Seen::new(s)?, *at))
    })();
    let mut last = RIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((me, seat, seen, at)) = current else { *last = None; return; };
    // Preserve a known baseline through a legacy driver's publication gap,
    // but never establish one from a stale sample on entry or handover.
    if at.elapsed() >= Duration::from_secs(2) {
        if last.is_some_and(|(old, _)| old != seat) { *last = None; }
        return;
    }
    let before = last.replace((seat, seen));
    if !before.is_some_and(|(old, a)| old == seat && follow::jumped(a, seen)) { return; }
    *last = None;
    drop(last);
    match depart(m, me, Some(seat), v3(seen.pos)) {
        Ok(()) => {
            m.log("tp: following a ground correction");
            crate::stats::event("ev=tp_along".into());
        }
        Err(e) => m.log(&format!("tp: follow refused: {e}")),
    }
}

/// NET is held. Only after release may ordinary steering and publication
/// resume for this car. Never hold HELD while steering.
pub fn underway(m: &Mod, client: &Client) {
    let Some(h) = *held() else { return };
    if h.stage != Stage::Settling { return; }
    let Some(seat) = h.seat else { return };
    let mut view = client.view();
    if game::player_ped(m) != Some(h.me) || Seat::read(m, &view, h.me) != Some(seat) { return; }
    objects::tick_one(m, client, &view, seat.id);
    if seat.seat >= 0 {
        let shared = objects::vehicles(&view);
        view.history.retain(|id, _| *id == seat.owner);
        let _ = crate::puppets::tick(m, &view, world::PLAYER_MODEL_FALLBACK, &shared);
    }
}

/// A place a server's script asked for, kept for [`tick`].
static PLACE: Mutex<Option<Vector3>> = Mutex::new(None);

pub fn ask_at(x: f32, y: f32, z: f32) {
    *PLACE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Vector3::new(x, y, z));
}

/// Whether a teleport is asked for or under way.
pub fn pending() -> bool {
    PLACE.lock().unwrap_or_else(PoisonError::into_inner).is_some() || busy()
}

/// A `/tp` typed in chat, kept for [`tick`].
static ASKED: Mutex<Option<String>> = Mutex::new(None);

/// Asks for [`go`] at the next tick: for a caller that holds the connection,
/// which `go` locks too (calling it there hung the game).
pub fn ask(who: &str) {
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = Some(who.to_owned());
}

/// Does an asked teleport, and moves one under way on.
pub fn tick(m: &Mod) {
    let asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(who) = asked {
        match go(m, &who) {
            Ok(done) => crate::ui::notify(&m, &done, 3000),
            Err(e) => crate::ui::notify(&m, &e, 4000),
        }
    }
    let place = PLACE.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(to) = place
        && let Err(e) = start(m, to, "a place")
    {
        crate::ui::notify(&m, &e, 4000);
    }
    let exit = EXIT.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some((me, car, to, since)) = exit {
        let result = if game::player_ped(m) != Some(me) || since.elapsed() >= GET_OUT {
            Err("could not confirm exit".to_owned())
        } else if game::in_any_vehicle(m, me) == Some(false) {
            depart(m, me, None, to)
        } else if world::vehicle_of(m, me) == Some(car) {
            world::stop(m, me);
            *EXIT.lock().unwrap_or_else(PoisonError::into_inner) = Some((me, car, to, since));
            return;
        } else {
            Err("seat changed".to_owned())
        };
        if let Err(e) = result { crate::ui::notify(m, &e, 4000); }
        return;
    }
    // No net::view under HELD. The net tick takes the locks the other way.
    let Some(mut h) = *held() else { return };
    let keep = advance(m, &mut h);
    *held() = keep.then_some(h);
}

fn valid(m: &Mod, h: &Held) -> bool {
    if game::player_ped(m) != Some(h.me) || !alive(m, h.me)
        || !alive(m, h.body.guid) || world::model_of(m, h.body.guid) != Some(h.body.model) {
        return false;
    }
    let Some(seat) = h.seat else { return game::in_any_vehicle(m, h.me) == Some(false) };
    let Some(v) = net::view() else { return false };
    if Seat::read(m, &v, h.me) != Some(seat) { return false; }
    seat.seat == -1 || v.object_states.get(&seat.id).is_some_and(|(s, t)|
        t.elapsed() < Duration::from_secs(2) && s.vehicle == seat.model && !crate::damage::wrecked(s))
}

fn expired(elapsed: Duration) -> bool { elapsed >= follow::LIMIT }

fn advance(m: &Mod, h: &mut Held) -> bool {
    if h.stage == Stage::Returning { return !finish(m, h, true); }
    if h.stage == Stage::Settling { return h.since.elapsed() < SETTLE && valid(m, h); }
    // A fresh packet never changes started. Recovery only retries release;
    // it cannot restart the trip or accept another destination.
    if expired(h.started.elapsed()) || !valid(m, h)
        || entity::is_entity_frozen(m, h.body.guid) != Some(true) {
        return !finish(m, h, true);
    }
    let elapsed = h.since.elapsed();
    if h.stage != Stage::Leaving { request(m, h.to); }
    let (next, at) = match h.stage {
        Stage::Leaving if elapsed >= LEAVE => (Stage::Above, high(h.to)),
        Stage::Above if elapsed >= APPROACH => (Stage::Landing, h.to),
        Stage::Landing if elapsed >= LAND => {
            if finish(m, h, false) {
                h.stage = Stage::Settling;
                h.since = Instant::now();
                m.log("tp: there, ground and release confirmed");
            }
            return true;
        }
        _ => return true,
    };
    if !place(m, h.body.guid, at) { return !finish(m, h, true); }
    h.stage = next;
    h.since = Instant::now();
    true
}

fn request(m: &Mod, at: Vector3) {
    m.call(n::REQUEST_COLLISION_AT_COORD, &Args::new().vector(at));
}

fn close(read: Option<Vector3>, target: Vector3) -> bool {
    read.is_some_and(|p| p.distance(target) <= 0.75)
}

fn place(m: &Mod, g: Guid, at: Vector3) -> bool {
    request(m, at);
    world::set_velocity(m, g, Vector3::default());
    world::set_coords_no_offset(m, g, at).is_some() && close(game::coords(m, g), at)
}

/// At an offset beside a player the road or beach isn't necessarily at the
/// player's height. Only correct small, loaded height errors; never guess a
/// distant floor from an aircraft, a falling target or a missing native.
fn corrected_z(z: f32, height: f32, clearance: f32) -> Option<f32> {
    let change = height - clearance;
    (change.abs() > 0.35 && change.abs() <= 5.).then_some(z - change)
}

fn can_release(near: bool, loaded_height: Option<f32>) -> bool {
    near && loaded_height.is_some_and(|h| (-0.25..=2.).contains(&h))
}

/// A disappearing handle is not a reason to write through a recycled one.
/// A failed native query is not evidence of disappearance.
fn release(m: &Mod, body: Body, to: Vector3) -> bool {
    let g = body.guid;
    match world::existence(m, g) {
        Some(false) => return true,
        None => return false,
        Some(true) => {}
    }
    match world::model_of(m, g) {
        Some(model) if model != body.model => return true,
        None => return false,
        _ => {}
    }
    request(m, to);
    if !close(game::coords(m, g), to) && !place(m, g, to) { return false; }
    if !can_release(close(game::coords(m, g), to), altitude(m, g)) { return false; }
    entity::is_entity_frozen(m, g) == Some(false) || freeze(m, g, false)
}

/// The only release path, also used for an interrupted move and unload.
/// Resolve the car and an ejected local ped independently: one success
/// must never discard a pending release for the other.
fn finish(m: &Mod, h: &mut Held, cancel: bool) -> bool {
    if h.stage == Stage::Settling { return true; }
    if cancel {
        if h.stage != Stage::Returning {
            m.log("tp: interrupted; returning to verified departure");
            h.stage = Stage::Returning;
        }
        h.to = h.from;
        if h.seat.is_some() && !h.rescued && h.detached.is_none() && game::player_ped(m) == Some(h.me)
            && game::in_any_vehicle(m, h.me) == Some(false) && alive(m, h.me)
            && let Some(model) = world::model_of(m, h.me)
        {
            h.detached = Some(Body { guid: h.me, model });
            let _ = freeze(m, h.me, true);
        }
    } else if !h.adjusted && close(game::coords(m, h.body.guid), h.to)
        && let Some(height) = altitude(m, h.body.guid)
        && let Some(z) = corrected_z(h.to.z, height, h.clearance)
    {
        h.to.z = z;
        h.adjusted = true;
        // Read back on a later tick, with collision confirmed at the new height.
        let _ = place(m, h.body.guid, h.to);
        return false;
    }
    if let Some(ped) = h.detached {
        let beside = Vector3::new(h.from.x + 3., h.from.y, h.from.z);
        let gone = world::existence(m, ped.guid) == Some(false)
            || world::model_of(m, ped.guid).is_some_and(|model| model != ped.model);
        if gone || (game::player_ped(m) == Some(ped.guid)
            && game::in_any_vehicle(m, ped.guid) == Some(false) && release(m, ped, beside)) {
            h.detached = None;
            h.rescued = true;
        }
    }
    if !h.released { h.released = release(m, h.body, h.to); }
    h.released && h.detached.is_none()
}

fn cancel(m: &Mod, unloading: bool) {
    *RIDDEN.lock().unwrap_or_else(PoisonError::into_inner) = None;
    *EXIT.lock().unwrap_or_else(PoisonError::into_inner) = None;
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = None;
    *PLACE.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let Some(mut h) = held().take() else { return };
    // At unload a verified, already-loaded landing is preferable to
    // starting another stream with no subsequent tick to complete it.
    if unloading && h.stage == Stage::Landing && valid(m, &h)
        && close(game::coords(m, h.body.guid), h.to) && finish(m, &mut h, false) { return; }
    if !finish(m, &mut h, true) {
        if unloading {
            m.log("tp: unload before safe release could be verified");
        } else {
            *held() = Some(h);
        }
    }
}

pub fn disconnected(m: &Mod) { cancel(m, false); }
pub fn stop(m: &Mod) { cancel(m, true); }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_driver_trip_before_the_exact_grant() {
        assert!(!authority(None, 1, -1));
        assert!(!authority(Some(2), 1, -1));
        assert!(authority(Some(1), 1, -1));
        assert!(!authority(Some(1), 1, 0));
        assert!(authority(Some(2), 1, 0));
        let seat = Seat { car: Guid::NONE, id: 5, model: 6, owner: 1, epoch: 2, seat: 0 };
        assert_ne!(seat, Seat { epoch: 3, ..seat });
        assert_ne!(seat, Seat { seat: 1, ..seat });
        assert_ne!(seat, Seat { id: 7, ..seat });
    }

    #[test]
    fn same_public_origin_fresh_clocks_and_a_hard_deadline() {
        let s = PlayerState { pos: [50., 25., 1.], vehicle: 7, seat_parent: 3, seat: -1,
            flags: flags::DRIVER | flags::IN_VEHICLE, speed: 42., velocity: [42., 0., 0.],
            ..Default::default() };
        for t in (0..=15000u32).step_by(50) {
            let frame = stationary(s, t);
            assert_eq!((frame.time, frame.pos, frame.seat_parent, frame.seat), (t, s.pos, 3, -1));
            assert_eq!((frame.velocity, frame.speed, frame.flags), ([0.; 3], 0., s.flags));
            assert_eq!(expired(Duration::from_millis(t.into())), t >= 15000);
        }
    }

    #[test]
    fn beach_height_refused_landing_and_missing_collision() {
        let target = Vector3::new(2., 5., 4.);
        assert_eq!(corrected_z(4., 4., 1.), Some(1.));
        assert_eq!(corrected_z(604., 604., 1.), None);
        assert!(!can_release(close(Some(high(target)), target), Some(1.)));
        assert!(!can_release(close(None, target), Some(1.)));
        assert!(!can_release(true, None));
        assert!(!can_release(true, Some(4.)));
        assert!(!can_release(true, Some(f32::NAN)));
        assert!(can_release(close(Some(target), target), Some(1.)));
    }
}
