//! `/tp <player>`: puts you beside another player.
//!
//! Arriving somewhere far at once makes the game load it all while still
//! holding where you were, which often crashed it. So the trip is in stages,
//! held still: high above where you are (the ground there is let go), then
//! high above where you are going (it loads from far, a little at a time),
//! then down. Others' puppets, cars and people are not made meanwhile.
//!
//! A driver takes the car along and everyone in it: their game goes on
//! sharing where the car is, and each rider's game takes its own copy the
//! same way ([`follow`]). A rider who asks for themself gets out first: the
//! car is not theirs to move.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Guid, Mod, Vector3, game, natives as n};

use larp_net::{Client, View};

use crate::{net, world};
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

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// A rider leaves the car where it is, and only then sets off.
    GettingOut,
    /// With the driver's car, as their game has it ([`follow::Trip`]).
    Following,
    Leaving,
    Above,
    Landing,
    Settling,
}

struct Held {
    entity: Guid,
    to: Vector3,
    stage: Stage,
    since: Instant,
    /// We ride in it: whose car it is, and their trip.
    ride: Option<(Whose, follow::Trip)>,
}

/// Whose states say where the car we ride in is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Whose {
    /// A shared car, and its owner.
    Shared { id: u32, owner: u32 },
    /// A car only its driver's own states speak of.
    Player(u32),
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

fn held() -> std::sync::MutexGuard<'static, Option<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn freeze(m: &Mod, entity: Guid, on: bool) {
    m.call(n::FREEZE_ENTITY_POSITION, &Args::new().guid(entity).bool(on));
}

/// Whether a teleport is under way.
pub fn busy() -> bool {
    held().is_some()
}

/// Lets go at once (the mod is going).
pub fn stop(m: &Mod) {
    if let Some(h) = held().take()
        && !matches!(h.stage, Stage::Settling | Stage::GettingOut)
    {
        world::set_coords(m, h.entity, h.to);
        freeze(m, h.entity, false);
    }
}

fn high(at: Vector3) -> Vector3 {
    Vector3::new(at.x, at.y, at.z + HIGH)
}

/// Goes to the player named by `who`: an id (`2`, `#2`) or the start of a name.
pub fn go(m: &Mod, who: &str) -> Result<String, String> {
    let v = net::view().ok_or("not connected")?;
    let id = target::resolve(who,v.id,v.players.values().map(|p|(p.id,p.name.as_str())))?;
    let player = v.players.get(&id).ok_or("That player is no longer visible.")?;
    let (s, received) = v.states.get(&id).ok_or("Player is visible, but no position has arrived yet.")?;
    if busy() { return Err("still teleporting".into()); }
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

/// Sets off to `to`.
fn start(m: &Mod, to: Vector3, what: &str) -> Result<(), String> {
    if busy() {
        return Err("still teleporting".into());
    }
    let me = game::player_ped(m).ok_or("no player")?;
    // A driver takes the car along, and everyone in it; a rider leaves it.
    let car = world::vehicle_of(m, me);
    let driven = car.filter(|&car| crate::ride::we_drive(m, net::view().as_ref(), me, car));
    let from = game::coords(m, driven.unwrap_or(me)).ok_or("no position")?;
    if driven.is_none() && game::in_any_vehicle(m, me) != Some(false) {
        world::stop(m, me).ok_or("the teleport failed")?;
        *held() = Some(Held { entity: me, to, stage: Stage::GettingOut, since: Instant::now(), ride: None });
        m.log(&format!("tp: out of the car, then to {what} at {to}"));
        return Ok(());
    }
    let h = depart(m, driven.unwrap_or(me), from, to)?;
    *held() = Some(h);
    m.log(&format!("tp: to {what} at {to}, {:.0} m away", from.distance(to)));
    Ok(())
}

/// The first stage of the trip of `entity` (us on foot, or the car we drive).
fn depart(m: &Mod, entity: Guid, from: Vector3, to: Vector3) -> Result<Held, String> {
    let (stage, first) = if from.distance(to) < NEAR { (Stage::Landing, to) } else { (Stage::Leaving, high(from)) };
    world::set_coords(m, entity, first).ok_or("the teleport failed")?;
    freeze(m, entity, true);
    // Puppets go before the ground under them does; they are made again after.
    // Those in the car with us come along.
    if stage == Stage::Leaving {
        crate::puppets::purge_streamed_but(m, Some(entity));
    }
    Ok(Held { entity, to, stage, since: Instant::now(), ride: None })
}

fn v3(p: [f32; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

/// The newest state of the car `whose` speaks of; None when it is no longer
/// theirs.
fn car_state(view: &View, whose: Whose) -> Option<Option<follow::Seen>> {
    match whose {
        Whose::Shared { id, owner } => {
            view.objects.get(&id).filter(|o| o.owner == owner)?;
            Some(view.object_states.get(&id).and_then(|(s, _)| follow::Seen::new(s)))
        }
        Whose::Player(id) => {
            let (s, _) = view.states.get(&id).filter(|_| view.players.contains_key(&id))?;
            // On foot they have no car to speak of.
            (s.flags & larp_net::flags::DRIVER != 0).then(|| follow::Seen::new(s))
        }
    }
}

/// The car we ride in, and what was last heard of it.
static RIDDEN: Mutex<Option<(Guid, Whose, follow::Seen)>> = Mutex::new(None);

/// Every tick while joined and not under way ourselves: when the car we ride
/// in was put somewhere else by its driver's game, ours goes there too.
/// Otherwise our copy stayed behind with us in it, and there were two.
pub fn watch(m: &Mod, view: &View) {
    let ridden = (|| {
        let me = game::player_ped(m)?;
        let car = world::vehicle_of(m, me)?;
        let whose = match crate::objects::object_id_for_vehicle(car) {
            Some(id) => Whose::Shared { id, owner: view.objects.get(&id)?.owner },
            None => Whose::Player(crate::puppets::player_of_car(car)?),
        };
        if matches!(whose, Whose::Shared { owner, .. } if Some(owner) == view.id) {
            return None;
        }
        Some((me, car, whose, car_state(view, whose)??))
    })();
    let mut last = RIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((me, car, whose, seen)) = ridden else {
        *last = None;
        return;
    };
    let before = last.replace((car, whose, seen));
    drop(last);
    let Some((_, _, before)) = before.filter(|b| b.0 == car && b.1 == whose) else { return };
    if !follow::jumped(&before, &seen) || crate::ride::we_drive(m, Some(view), me, car) {
        return;
    }
    let Some(from) = game::coords(m, car) else { return };
    // Looked at afresh when the trip is over.
    *RIDDEN.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let trip = follow::Trip::new([from.x, from.y, from.z], before, seen, Instant::now());
    freeze(m, car, true);
    if trip.far() {
        crate::puppets::purge_streamed_but(m, Some(car));
    }
    m.log(&format!("tp: our driver's car ({whose:?}) was put at {}, {:.0} m away: going along", v3(seen.pos), from.distance(v3(seen.pos))));
    crate::stats::event(format!("ev=tp_along far={}", u8::from(trip.far())));
    *held() = Some(Held { entity: car, to: v3(trip.refuge()), stage: Stage::Following, since: Instant::now(), ride: Some((whose, trip)) });
}

/// Every tick while joined and under way: the one car that goes on being
/// shared. A driver's is sent all the way, or the server has it where it was
/// and gives it to whoever sits in it there; a rider's is steered again as
/// soon as it is let go.
pub fn underway(m: &Mod, client: &Client) {
    let mut view = client.view();
    let (entity, stage, whose) = {
        let mut held = held();
        let Some(h) = held.as_mut() else { return };
        if h.stage == Stage::Following
            && let Some((whose, trip)) = h.ride.as_mut()
        {
            match car_state(&view, *whose) {
                Some(Some(seen)) => trip.hear(seen, Instant::now()),
                Some(None) => {}
                None => trip.lose(),
            }
        }
        (h.entity, h.stage, h.ride.as_ref().map(|(w, _)| *w))
    };
    // Not with the trip locked: steering asks whether we are busy.
    match whose {
        None => {
            if let Some(id) = crate::objects::object_id_for_vehicle(entity)
                && view.objects.get(&id).is_some_and(|o| Some(o.owner) == view.id)
            {
                crate::objects::tick_one(m, client, &view, id);
            }
        }
        Some(whose) if stage == Stage::Settling && world::exists(m, entity) => {
            let driver = match whose {
                Whose::Shared { id, owner } => {
                    crate::objects::tick_one(m, client, &view, id);
                    owner
                }
                Whose::Player(id) => id,
            };
            let shared = crate::objects::vehicles(&view);
            view.history.retain(|id, _| *id == driver);
            let _ = crate::puppets::tick(m, &view, world::PLAYER_MODEL_FALLBACK, &shared);
        }
        Some(_) => {}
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
    let out = held().as_ref().filter(|h| h.stage == Stage::GettingOut).map(|h| (h.entity, h.to, h.since));
    if let Some((me, to, since)) = out {
        get_out(m, me, to, since);
        return;
    }
    let mut held = held();
    let Some(h) = held.as_mut() else { return };
    if h.stage == Stage::Following {
        follow_on(m, h);
        return;
    }
    if matches!(h.stage, Stage::Above | Stage::Landing) {
        m.call(n::REQUEST_COLLISION_AT_COORD, &Args::new().vector(h.to));
    }
    let wait = match h.stage {
        Stage::GettingOut | Stage::Following => return,
        Stage::Leaving => LEAVE,
        Stage::Above => APPROACH,
        Stage::Landing => LAND,
        Stage::Settling => SETTLE,
    };
    if h.since.elapsed() < wait {
        return;
    }
    h.since = Instant::now();
    match h.stage {
        Stage::GettingOut | Stage::Following => {}
        Stage::Leaving => {
            world::set_coords(m, h.entity, high(h.to));
            h.stage = Stage::Above;
        }
        Stage::Above => {
            world::set_coords(m, h.entity, h.to);
            h.stage = Stage::Landing;
        }
        Stage::Landing => {
            world::set_coords(m, h.entity, h.to);
            freeze(m, h.entity, false);
            h.stage = Stage::Settling;
            m.log("tp: there");
        }
        Stage::Settling => *held = None,
    }
}

/// A rider on their way out of the car: off on their own once they are.
fn get_out(m: &Mod, me: Guid, to: Vector3, since: Instant) {
    let next = match game::in_any_vehicle(m, me) {
        Some(false) => game::coords(m, me).ok_or_else(|| "no position".to_owned()).and_then(|from| depart(m, me, from, to)),
        // Nothing has been moved: they stay where they sit.
        _ if since.elapsed() >= GET_OUT => Err("couldn't get out of the car".to_owned()),
        _ => {
            world::stop(m, me);
            return;
        }
    };
    match next {
        Ok(next) => *held() = Some(next),
        Err(e) => {
            *held() = None;
            crate::ui::notify(&m, &e, 4000);
        }
    }
}

/// Our copy of the driver's car, where their trip has it now.
fn follow_on(m: &Mod, h: &mut Held) {
    let Some((_, trip)) = h.ride.as_ref() else { return };
    let refuge = v3(trip.refuge());
    h.to = refuge;
    // Out of the car on the way (or the car taken from under us): the rest of
    // the trip is our own, held the same way.
    if let Some(me) = game::player_ped(m)
        && game::in_any_vehicle(m, me) == Some(false)
    {
        freeze(m, h.entity, false);
        freeze(m, me, true);
        world::set_coords(m, me, refuge);
        *h = Held { entity: me, to: refuge, stage: Stage::Landing, since: Instant::now(), ride: None };
        return;
    }
    match trip.step(Instant::now()) {
        follow::Step::Hold(at) => {
            m.call(n::REQUEST_COLLISION_AT_COORD, &Args::new().vector(refuge));
            let at = v3(at);
            // Put there, it rests a little above the place asked for.
            if game::coords(m, h.entity).is_none_or(|c| c.distance(at) > 2.0) {
                world::set_coords(m, h.entity, at);
            }
        }
        follow::Step::Land(at) => {
            world::set_coords(m, h.entity, v3(at));
            freeze(m, h.entity, false);
            h.stage = Stage::Settling;
            h.since = Instant::now();
            m.log("tp: there, with our driver");
        }
        follow::Step::Back(at) => {
            world::set_coords(m, h.entity, v3(at));
            h.stage = Stage::Landing;
            h.since = Instant::now();
            h.ride = None;
            m.log("tp: our driver was lost on the way: back where we were");
        }
    }
}
