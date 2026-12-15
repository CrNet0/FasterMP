//! VM-owned invitations, and admins moving players (`tp`, at once: the
//! server's owner can turn that off). Always take roles before the admission
//! lock.
use super::{BTreeMap, Duration, Handle, Hub, Instant, Peer, ServerMsg, hub};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct Status { pub free: bool, since: Option<Instant>, time: u32, far: [Option<(u32,u32)>;2] }
impl Status {
    pub fn reset(&mut self) { self.since = None; self.far = [None;2]; }
    // Keep the previous broadcast too: the latest can still be in flight.
    pub fn broadcast(&mut self, seq: u32) {
        if self.since.is_some() { self.far = [Some((self.time,seq)),self.far[0]]; }
    }
    pub fn sample(&mut self, time: u32, flags: u16) {
        self.time = time;
        if flags & crate::proto::flags::DEAD != 0 { self.reset(); }
        else { self.since.get_or_insert_with(Instant::now); }
    }
}

impl Handle {
    pub fn role_changed(&self, key: &str) {
        for p in hub(&self.hub).peers.values_mut().filter(|p| p.info.key == key) { p.mobility.reset(); }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pair { admin: u32, sessions: [u64; 2], since: [Instant; 2] }
struct Entry { pair: Pair, code: String, at: Instant }
impl Entry {
    fn matches(&self, pair: Pair, ttl: u64) -> bool { self.pair == pair && self.at.elapsed() < Duration::from_secs(ttl) }
}
#[derive(Default)]
pub struct Moves { invites: BTreeMap<u32, Entry>, group: Option<Group> }

// VM-owned: stopping/reloading moderation drops the queue and its timer.
/// The most slots a game lays out (`GROUP_SLOTS` in sixm's `tp_target`).
const GROUP_LIMIT: usize = 250;
/// 32 a second: a full server is sent in a few seconds.
const GROUP_BATCH: usize = 16;
const GROUP_INTERVAL: Duration = Duration::from_millis(500);
/// Before the first batch: long enough that everyone in the zone was sent the
/// target's place since the group began (once in `FAR_EVERY`, 1 s), so each
/// game can check the centre it is given against where it sees the target.
const GROUP_SETTLE: Duration = Duration::from_secs(1);
#[derive(PartialEq, Eq)]
struct Life { session: u64, since: Instant }
fn life(p: &Peer) -> Option<Life> {
    ready(p).then_some(Life { session: p.session, since: p.mobility.since? })
}
struct Group {
    admin: u32,
    admin_session: u64,
    target: u32,
    target_session: u64,
    /// Where the target was when the group began: the one centre everybody's
    /// slot is laid out around.
    origin: [f32;3],
    /// Other admins are moved too (`--force`).
    force: bool,
    pending: std::collections::VecDeque<(u32, Life, usize)>,
    next: Instant,
    requested: usize,
    skipped: usize,
}
impl Group {
    // False means discard this queue, including on cancellation between batches.
    // An admin's move goes on while the admin and the target are here: moving,
    // dying or a late update of theirs doesn't stop it, everyone still goes to
    // `origin`.
    fn advance(&mut self, now: Instant, enabled: bool, admin: bool, target: bool,
               mut send: impl FnMut(u32, Life, usize) -> bool) -> bool {
        if !enabled || !admin || !target {
            return false;
        }
        if now >= self.next {
            for _ in 0..GROUP_BATCH {
                let Some((id, expected, slot)) = self.pending.pop_front() else { break; };
                if send(id, expected, slot) { self.requested += 1; } else { self.skipped += 1; }
            }
            self.next = now + GROUP_INTERVAL;
        }
        !self.pending.is_empty()
    }
}

fn group_text(requested: usize, skipped: usize, stopped: bool) -> String {
    format!("{}Move requests sent: {requested}; not sent: {skipped}. Arrival is not confirmed.",
        if stopped { "Group stopped. " } else { "" })
}

/// Whether `p` is connected and in main Free Roam.
fn here(p: &Peer) -> bool {
    p.announced && p.conn.close_reason().is_none() && p.zone == 0
}

/// Whether a group goes on for its admin or its destination, as now seen
/// (`session`, [`here`]): the same connection as when it began, still in main
/// free roam. Neither needs to be alive or to have sent their place lately.
fn stays(seen: Option<(u64, bool)>, session: u64) -> bool {
    seen.is_some_and(|(now, here)| now == session && here)
}

/// Whether `p` is in, alive in main Free Roam and sending where they are.
fn ready(p: &Peer) -> bool {
    here(p)
        && p.mobility.free
        && p.mobility.since.is_some()
        && p.raw_pose
            .is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(2))
}

/// `force` lets `id` be an admin too.
fn pair(h: &Hub, roles: &HashSet<String>, admin: u32, id: u32, force: bool) -> Option<Pair> {
    let (a,b) = (h.peers.get(&admin)?, h.peers.get(&id)?);
    if admin == id || !crate::server::is_admin(roles, &a.info.key, a.fluxer.as_ref())
        || (!force && crate::server::is_admin(roles, &b.info.key, b.fluxer.as_ref())) { return None }
    for p in [a,b] {
        if !ready(p) { return None }
    }
    Some(Pair { admin, sessions: [a.session,b.session], since: [a.mobility.since?,b.mobility.since?] })
}

/// The states of `p` to name: the latest, and the last two everyone was sent.
fn anchors(p: &Peer) -> [Option<(u32,u32)>;3] {
    [p.last_state_seq.map(|n| (p.mobility.time,n)),p.mobility.far[0],p.mobility.far[1]]
}

/// What a group's request names: the slot and the centre, as `5 1.5 -20 3`.
fn group_code(slot: usize, [x, y, z]: [f32;3]) -> String { format!("{slot} {x} {y} {z}") }

fn dispatch(p: &Peer, other: &Peer, op: &str, code: &str, anchors: [Option<(u32,u32)>;3]) -> bool {
    p.tx.send(ServerMsg::Event { name: "moderation:move".into(), args: vec![
        op.into(), code.into(), p.mobility.time.into(), other.info.id.into(), serde_json::json!(anchors),
    ] }).is_ok()
}

impl Moves {
    pub fn start_group(&mut self, server: &Handle, roles: &HashSet<String>,
        (session, queued): (Option<u64>, Instant), src: u32, target: u32, force: bool) -> String {
        if self.group.is_some() { return "A group move is already running.".into(); }
        let h = hub(&server.hub);
        let Some(a) = h.peers.get(&src).filter(|a|
            session == Some(a.session) && crate::server::is_admin(roles, &a.info.key, a.fluxer.as_ref()))
        else { return "Admin access required.".into(); };
        let Some(admin_life) = life(a).filter(|a| a.since <= queued && queued.elapsed() < Duration::from_secs(2))
        else { return "Enter main Free Roam and try again.".into(); };
        let Some((target_life, origin)) = h.peers.get(&target)
            .and_then(|p| Some((life(p)?, p.raw_pose?.0)))
        else { return "The destination must be alive in main Free Roam.".into(); };
        let mut pending: std::collections::VecDeque<_> = h.peers.iter().filter_map(|(&id, p)| {
            if id == src || id == target || (!force && crate::server::is_admin(roles, &p.info.key, p.fluxer.as_ref())) {
                return None;
            }
            Some((id, life(p)?, 0))
        }).collect();
        if pending.is_empty() { return "Nobody else is ready in main Free Roam.".into(); }
        if pending.len() > GROUP_LIMIT { return "Group is too large; use individual moves.".into(); }
        pending.make_contiguous().sort_unstable_by_key(|p| p.0);
        for (slot, entry) in pending.iter_mut().enumerate() { entry.2 = slot; }
        self.group = Some(Group { admin: src, admin_session: admin_life.session, target,
            target_session: target_life.session, origin, force, pending,
            next: Instant::now() + GROUP_SETTLE, requested: 0, skipped: 0 });
        "Group move queued; arrival is not confirmed.".into()
    }

    pub fn step_group(&mut self, server: &Handle, roles: &HashSet<String>, enabled: bool) -> bool {
        let Some(mut g) = self.group.take() else { return false; };
        let h = hub(&server.hub);
        let admin = h.peers.get(&g.admin).filter(|p| p.session == g.admin_session);
        let destination = h.peers.get(&g.target).filter(|p| stays(Some((p.session, here(p))), g.target_session));
        let authorised = admin.is_some_and(|a| stays(Some((a.session, here(a))), g.admin_session)
            && crate::server::is_admin(roles, &a.info.key, a.fluxer.as_ref()));
        let (centre, force) = (g.origin, g.force);
        if g.advance(Instant::now(), enabled, authorised, destination.is_some(),
            |id, expected, slot| {
                h.peers.get(&id).is_some_and(|p| life(p).as_ref() == Some(&expected)
                    && (force || !crate::server::is_admin(roles, &p.info.key, p.fluxer.as_ref()))
                    && destination.is_some_and(|to| dispatch(p, to, "summon_group", &group_code(slot, centre), anchors(to))))
            })
        {
            self.group = Some(g);
            return true;
        }
        if let Some(p) = admin {
            let _ = p.tx.send(ServerMsg::Notice {
                text: group_text(g.requested, g.skipped + g.pending.len(), !g.pending.is_empty()),
            });
        }
        false
    }

    pub fn run(&mut self, server: &Handle, roles: &HashSet<String>, (session,queued): (Option<u64>, Instant),
        src: u32, action: &str, other: u32, code: &str) -> String {
        self.invites.retain(|_,e| e.at.elapsed() < Duration::from_secs(30));
        let (admin,id) = if action == "acceptbring" { (other,src) } else { (src,other) };
        // A forced move (`tp`, code `<to> force`) moves an admin too.
        let (code, force) = match code.strip_suffix(" force") {
            Some(to) if action == "tp" => (to, true),
            _ => (code, false),
        };
        let h = hub(&server.hub);
        let Some(p) = pair(&h, roles, admin, id, force) else {
            let admin_there =
                action == "tp" && admin != id && pair(&h, roles, admin, id, true).is_some();
            return if admin_there {
                "That player is an admin. Add --force to move them.".into()
            } else {
                "Check the player number. Both players must be alive in main Free Roam with one admin.".into()
            };
        };
        if session != Some(h.peers[&src].session) || queued.elapsed() >= Duration::from_secs(2)
            || p.since.iter().any(|t| *t > queued) { return "Please try again.".into() }
        let (a,b) = (&h.peers[&admin], &h.peers[&id]);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let sent = match action {
            "bring" => {
                let e = Entry { pair: p, code: NEXT.fetch_add(1, Ordering::Relaxed).to_string(), at: Instant::now() };
                let text = format!("An admin invited you over. Type /acceptbring #{admin} {} to go, or ignore to stay.", e.code);
                self.invites.insert(id,e);
                b.tx.send(ServerMsg::Notice { text }).is_ok()
            }
            "acceptbring" => {
                if !self.invites.get(&id).is_some_and(|e| e.matches(p,30) && e.at <= queued && e.code == code) {
                    return "No matching invitation. Ask for a new one.".into()
                }
                self.invites.remove(&id);
                dispatch(b,a,"bring",code,anchors(a))
            }
            "goto" => {
                let _ = b.tx.send(ServerMsg::Notice { text: "An admin requested to visit you.".into() });
                dispatch(a,b,"goto","",anchors(b))
            }
            // Moved at once, to `code`'s player (the admin, or anyone ready).
            "tp" => {
                let Some(to) = code
                    .parse::<u32>()
                    .ok()
                    .filter(|to| *to != id)
                    .and_then(|to| h.peers.get(&to))
                    .filter(|p| ready(p))
                else {
                    return "The player to go to must be alive in main Free Roam.".into();
                };
                dispatch(b, to, "summon", "", anchors(to))
            }
            _ => false,
        };
        drop(h);
        (server.log)(format!("#{src} {action} #{other}: queued={sent}"));
        match (sent, action) {
            (true, "tp") => "Move request sent. Arrival is not confirmed.".into(),
            (true, _) => "Request sent.".into(),
            _ => "Request not sent.".into(),
        }
    }
}

#[test]
fn exact_life_and_connection() {
    let now = Instant::now();
    let p = Pair { admin: 1, sessions: [2,3], since: [now;2] };
    let e = Entry { pair:p, code:"4".into(), at:now };
    assert!(e.matches(p,5));
    assert!(!e.matches(Pair { sessions:[2,4], ..p },5));
    assert!(!e.matches(Pair { since:[now + Duration::from_secs(1);2], ..p },5));
    assert!(!e.matches(p,0));
    let mut s = Status::default(); s.sample(0,0);
    s.broadcast(9); s.sample(1000,0); s.broadcast(29); s.sample(1050,0);
    assert_eq!(s.far,[Some((1000,29)),Some((0,9))]);
    s.sample(1,crate::proto::flags::DEAD);
    assert!(s.since.is_none() && s.far == [None;2]);
}

#[test]
fn group_report_distinguishes_dispatch_from_arrival_and_cancellation() {
    assert_eq!(group_text(2, 3, true), "Group stopped. Move requests sent: 2; not sent: 3. Arrival is not confirmed.");
}

#[test]
fn group_limits_each_batch_and_checks_cancellation_even_before_the_next_tick() {
    let now = Instant::now();
    let life = |session| Life { session, since: now };
    let mut g = Group {
        admin: 1, admin_session: 1, target: 2, target_session: 2, origin: [0.; 3], force: false,
        pending: (0..2 * GROUP_BATCH as u32 + 1).map(|i| (3 + i, life(3 + u64::from(i)), i as usize)).collect(),
        next: now, requested: 0, skipped: 0,
    };
    let mut slots = Vec::new();
    assert!(g.advance(now, true, true, true, |_, _, slot| {
        slots.push(slot);
        slot == 0
    }));
    assert_eq!(slots, (0..GROUP_BATCH).collect::<Vec<_>>());
    assert_eq!(
        (g.requested, g.skipped, g.pending.len()),
        (1, GROUP_BATCH - 1, GROUP_BATCH + 1)
    );
    let early = now + Duration::from_millis(499);
    let never = |_, _, _| -> bool { panic!("unexpected dispatch") };
    assert!(g.advance(early, true, true, true, never));
    assert!(!g.advance(early, false, true, true, never));
    assert!(!g.advance(early, true, false, true, never));
    assert!(!g.advance(early, true, true, false, never));
    assert!(g.advance(now + GROUP_INTERVAL, true, true, true, |_, _, _| true));
    assert_eq!(g.pending.len(), 1);
}

#[test]
fn a_group_stops_when_its_admin_or_destination_leaves_main_free_roam() {
    let now = Instant::now();
    let life = |session| Life {
        session,
        since: now,
    };
    let mut g = Group {
        admin: 1,
        admin_session: 1,
        target: 2,
        target_session: 2,
        origin: [0.; 3],
        force: false,
        pending: (0..2 * GROUP_BATCH as u32)
            .map(|i| (3 + i, life(3 + u64::from(i)), i as usize))
            .collect(),
        next: now,
        requested: 0,
        skipped: 0,
    };
    let (here, elsewhere) = (|s| Some((s, true)), |s| Some((s, false)));
    assert!(stays(here(1), 1));
    assert!(!stays(here(9), 1), "reconnected");
    assert!(!stays(None, 1), "gone");
    // A first batch, then the admin goes to a race while the destination stays.
    assert!(g.advance(
        now,
        true,
        stays(here(1), 1),
        stays(here(2), 2),
        |_, _, _| true
    ));
    let never = |_, _, _| -> bool { panic!("unexpected dispatch") };
    let later = now + GROUP_INTERVAL;
    assert!(!g.advance(
        later,
        true,
        stays(elsewhere(1), 1),
        stays(here(2), 2),
        never
    ));
    assert!(!g.advance(
        later,
        true,
        stays(here(1), 1),
        stays(elsewhere(2), 2),
        never
    ));
    assert_eq!(g.pending.len(), GROUP_BATCH);
}

#[test]
fn a_group_is_told_one_centre() {
    assert_eq!(group_code(5, [1.5, -20.0, 3.25]), "5 1.5 -20 3.25");
    assert!(GROUP_SETTLE >= crate::server::FAR_EVERY);
}
