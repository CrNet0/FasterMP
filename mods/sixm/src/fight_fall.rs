//! Legacy Impact is a proposal only. Confirm local body, swing, life and damage.
use super::*;
use larp_net::ImpactKind;
use std::collections::BTreeMap;

pub(crate) fn push(delta: [f32;3]) -> Option<[f32;3]> {
    if !delta.iter().all(|v| v.is_finite()) { return None; }
    let [x,y,z] = delta;
    // Ignore vertical launches and falls. Preserve only bounded planar motion.
    if z.abs() > 3.0 { return None; }
    let length = x.hypot(y);
    if !length.is_finite() { return None; }
    let scale = 2.0 / length.max(2.0);
    Some([x*scale,y*scale,0.0])
}

#[derive(Default,Debug)]
pub(crate) struct Observation {
    previous: Option<(Guid, u64, Instant, Vector3, bool)>,
}

impl Observation {
    pub(crate) fn sample(&mut self, m:&Mod, ped:Guid, action:Option<u64>, eligible:bool) -> Option<[f32;3]> {
        let before = self.previous.take();
        let id = action.filter(|_| eligible)?;
        let me = game::player_ped(m)?;
        if world::melee_target(m,me) != Some(ped)
            || world::is_falling(m,ped) || world::is_in_air(m,ped) { return None; }
        let velocity = world::velocity_read(m,ped)?;
        let down = world::is_ragdoll(m,ped);
        self.previous = Some((ped,id,Instant::now(),velocity,down));
        let (body, prior, time, v, was_down) = before?;
        if body!=ped || prior!=id || time.elapsed()>Duration::from_millis(150) || was_down || !down
            || !world::damaged_by(m,ped,me) { return None; }
        push([velocity.x-v.x,velocity.y-v.y,velocity.z-v.z])
    }
}


#[derive(Default)]
struct Gate {
    body: Option<Guid>,
    since: Option<Instant>,
    last: Option<Instant>,
    senders: BTreeMap<u32,Instant>,
    swings: BTreeMap<u32,(Guid,Instant)>,
}

impl Gate {
    fn ready(&self, from:u32, now:Instant) -> bool {
        let age = |t| now.saturating_duration_since(t);
        self.since.is_some_and(|t| age(t) >= Duration::from_secs(2))
            && self.last.is_none_or(|t| age(t) >= Duration::from_secs(1))
            && self.senders.get(&from).is_none_or(|&t| age(t) >= Duration::from_secs(3))
    }
    fn reserve(&mut self, from:u32, now:Instant) -> bool {
        if !self.ready(from,now) { return false; }
        self.last = Some(now);
        self.senders.retain(|_,t| now.saturating_duration_since(*t) < Duration::from_secs(3));
        self.senders.insert(from,now);
        true
    }
}

fn gate() -> std::sync::MutexGuard<'static,Gate> {
    static GATE: std::sync::LazyLock<Mutex<Gate>> = std::sync::LazyLock::new(Default::default);
    GATE.lock().unwrap_or_else(|e|e.into_inner())
}

pub(crate) fn reset(body: Option<Guid>) {
    *gate() = Gate { body, since:body.map(|_|Instant::now()), ..Default::default() };
}

pub(crate) fn swing(from:u32, actor:Option<Guid>) {
    let now = Instant::now();
    let mut g=gate();
    g.swings.retain(|_,(_,t)| now.saturating_duration_since(*t) <= Duration::from_secs(1));
    g.swings.remove(&from);
    if let Some(ped)=actor {
        g.swings.insert(from,(ped,now));
    }
}

fn gameplay(m:&Mod, player:Guid) -> bool {
    // In story mode too: there are servers for it. A scene of its own is not.
    !crate::scene::alone() && world::screen_faded_in(m)
        && m.call(n::IS_GAMEPLAY_CAM_RENDERING,&Args::new()).is_some_and(|r|r.bool())
        && game::player_ped(m)==Some(player) && game::in_any_vehicle(m,player)==Some(false)
        && !world::is_in_air(m, player)
}

pub(crate) fn before(m:&Mod, ped:Guid, from:u32, source:Option<Guid>, hit:&Impact) -> Option<i32> {
    if hit.kind != ImpactKind::Melee {return None}
    let (actor,at) = gate().swings.remove(&from)?;
    if !falls() || !hit.ragdoll || hit.damage <= 0 || !hit.at.iter().all(|x|x.is_finite())
        || hit.impulse[2] != 0.0 || !(hit.impulse[0].hypot(hit.impulse[1]) <= 2.001)
        || source!=Some(actor) || at.elapsed()>Duration::from_secs(1)
        || !gameplay(m,ped) || !world::can_take_task(m,ped)
        || !world::exists(m,actor) || game::in_any_vehicle(m,actor)!=Some(false)
        || !world::health(m,actor).is_some_and(|h|h>0) { return None; }
    // Corroborate the ordered cue with a current local actor. Do not
    // start physics merely on a remote ragdoll flag or a stale swing.
    if !world::in_melee_action(m, actor) && crate::pose::assignment(from,actor,Some(at)) != Some(true) {return None;}
    let a=game::coords(m,actor)?;
    let b=game::coords(m,ped)?;
    let contact=Vector3::new(hit.at[0],hit.at[1],hit.at[2]);
    if !(a.distance(b)<=4.0 && b.distance(contact)<=4.0) {return None;}
    let hp=game::health(m,ped)?;
    if life_sample(m,ped,Some(hp))!=Some(false) {return None;}
    let g=gate();
    (g.body==Some(ped) && g.ready(from,Instant::now())).then_some(hp)
}

pub(crate) fn after(m:&Mod, ped:Guid, from:u32, hit:&Impact, before:Option<i32>) -> &'static str {
    let Some(before)=before else {return "ev=fall refused reason=eligibility"};
    let hp=game::health(m,ped);
    if life_sample(m,ped,hp)!=Some(false) || !hp.is_some_and(|v|v<before)
        || !gameplay(m,ped) || !falls() {return "ev=fall refused reason=no-live-loss";}
    let Some(delta)=push(hit.impulse) else {return "ev=fall refused reason=motion"};
    let Some(v)=world::velocity_read(m,ped) else {return "ev=fall refused reason=velocity"};
    let down=world::is_ragdoll(m,ped);
    if !down && !world::can_take_task(m,ped) { return "ev=fall refused reason=busy"; }
    {
        let mut g=gate();
        if g.body!=Some(ped) || !g.reserve(from,Instant::now()) {return "ev=fall refused reason=limit";}
    }
    if !down && !world::trigger_nm_ragdoll(m,ped,crate::takeoff::RAGDOLL_INITIAL_MIN_MS,crate::takeoff::RAGDOLL_INITIAL_MAX_MS) {
        return "ev=fall refused reason=title";
    }
    if delta != [0.;3] {
        let _ = world::set_velocity(m,ped,Vector3::new(v.x+delta[0],v.y+delta[1],v.z));
    }
    if down {"ev=fall taken reason=already-down"} else {"ev=fall taken reason=validated"}
}

#[test]
fn respawn_and_per_sender_limits_are_inclusive() {
    let t=Instant::now();
    let mut g=Gate{since:Some(t),..Default::default()};
    let s=Duration::from_secs;
    assert!(!g.reserve(1,t+s(1)));
    assert!(g.reserve(1,t+s(2)));
    assert!(!g.reserve(2,t+s(2)));
    assert!(g.reserve(2,t+s(3)));
    assert!(!g.reserve(1,t+s(4)));
    assert!(g.reserve(1,t+s(5)));
    assert!(!Gate::default().ready(1,t+s(20)));
}

#[test]
fn fall_only_uses_finite_bounded_horizontal_motion() {
    assert_eq!(push([f32::NAN,0.,0.]),None);
    assert_eq!(push([0.,0.,-6.]),None);
    assert_eq!(push([10.,0.,1.]),Some([2.,0.,0.]));
    assert_eq!(push([0.,0.,0.]),Some([0.;3]));
}
