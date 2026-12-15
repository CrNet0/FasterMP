//! A whole-session log of how running, fighting and shooting look between
//! players: measure before changing anything.
//!
//! The flight recorder keeps 20 s at four samples a second: enough to say a
//! car was left behind, too coarse for a punch (300 ms) or an automatic
//! weapon (a shot every 60 to 100 ms). This writes every line to a file for
//! as long as it is on, nothing is thrown away:
//!
//! - `tx`: each state of ours as it is sent (20 a second);
//! - `me`: our own body each frame while another player is near;
//! - `shot`: each frame our weapon fires;
//! - `rx`: each state of another player as it arrives, with the gap since the
//!   one before;
//! - `pup`: each frame of a nearby player's copy: where it is, where it was
//!   told to be, what it is doing;
//! - `shot_play`, `swing_tx`, `swing_rx`, `swing_play`, `swing_drop`,
//!   `fight_clear`, `hit_tx`, `hit_rx`, `snap`: the events, as they happen;
//! - `net`: once a second, the round trips and the frame rate.
//!
//! Every line starts with our own clock (ms), the one our states carry as
//! `time`. So `t=` in another game's `rx` line of us is the first number of
//! our `tx` line, and two games' logs of one fight can be laid side by side.
//!
//! Off unless asked for: `pvplog on` in the console (kept for the next start
//! by a `sixm-pvp-log.txt` beside the logs), `pvplog off`. The lines have
//! game-world numbers and player ids only: no names, paths or addresses.
//! Nothing here writes to the game.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A copy is logged each frame within this of us (m), and no oftener than
/// [`FRAME`]: at most 125 lines a second a player. (Not a frame's length at
/// 60 a second: two ticks a hair under it apart left out every other one.)
pub const NEAR: f32 = 80.0;
const FRAME: Duration = Duration::from_millis(8);
/// The file is flushed this often, and closed for good at this size.
const FLUSH: Duration = Duration::from_secs(1);
const MOST_BYTES: u64 = 96 * 1024 * 1024;

/// 0: not read yet, 1: off, 2: on.
static ON: AtomicU8 = AtomicU8::new(0);
/// A copy was near within the last second: our own frames are worth a line.
static COMPANY: AtomicBool = AtomicBool::new(false);

/// A player's states that have had their line: the counts of the last few,
/// and the newest with when it came.
struct Seen {
    id: u32,
    seqs: VecDeque<u32>,
    last: Option<(u32, Instant)>,
}

struct Log {
    file: Option<BufWriter<File>>,
    refused: bool,
    bytes: u64,
    flushed: Option<Instant>,
    /// When a player's copy last had its line, and the newest state of theirs
    /// that has had one.
    frames: Vec<(u32, Instant)>,
    seen: Vec<Seen>,
    me: Option<Instant>,
    company: Option<Instant>,
    /// Frames since the last `net` line, and when that was.
    ticks: u32,
    said: Option<Instant>,
}

static LOG: Mutex<Log> = Mutex::new(Log { file: None, refused: false, bytes: 0, flushed: None, frames: Vec::new(), seen: Vec::new(), me: None, company: None, ticks: 0, said: None });

fn log() -> std::sync::MutexGuard<'static, Log> {
    LOG.lock().unwrap_or_else(PoisonError::into_inner)
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("larp").join("logs"))
}

fn marker() -> Option<PathBuf> {
    Some(dir()?.join("sixm-pvp-log.txt"))
}

pub fn on() -> bool {
    // A test run must not write into the logs folder of whoever runs it.
    if cfg!(test) {
        return false;
    }
    match ON.load(Ordering::Relaxed) {
        0 => {
            let on = marker().is_some_and(|p| p.exists());
            ON.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        v => v == 2,
    }
}

/// Our clock now (ms): the one our states carry.
fn ms() -> u32 {
    crate::net::sample_clock()
}

/// Our clock at `at`.
pub fn ms_at(at: Instant) -> i64 {
    i64::from(ms()) - at.elapsed().as_millis() as i64
}

/// `pvplog on|off`, or how it stands.
pub fn command(words: &[&str]) -> Result<String, String> {
    match words.first().copied() {
        Some("on") => {
            ON.store(2, Ordering::Relaxed);
            let kept = marker().is_some_and(|p| std::fs::write(p, "on\n").is_ok());
            line("note", "pvplog on");
            Ok(format!("pvplog on{}: {}", if kept { " (and at the next start)" } else { "" }, status()))
        }
        Some("off") => {
            line("note", "pvplog off");
            ON.store(1, Ordering::Relaxed);
            if let Some(p) = marker() {
                let _ = std::fs::remove_file(p);
            }
            let mut l = log();
            if let Some(f) = l.file.as_mut() {
                let _ = f.flush();
            }
            l.file = None;
            l.refused = false;
            Ok("pvplog off".into())
        }
        None => Ok(format!("pvplog {}: {}", if on() { "on" } else { "off" }, status())),
        _ => Err("pvplog on|off".into()),
    }
}

fn status() -> String {
    let l = log();
    match (&l.file, l.refused) {
        (Some(_), _) => format!("{} KB written to sixm-pvp-*.txt in the logs folder", l.bytes / 1024),
        (None, true) => "the file could not be made".into(),
        (None, false) => "no line yet (lines come while connected)".into(),
    }
}

/// One line: our clock, what it is, the rest.
pub fn line(kind: &str, text: &str) {
    if !on() {
        return;
    }
    let mut l = log();
    write_line(&mut l, kind, text);
}

fn write_line(l: &mut Log, kind: &str, text: &str) {
    if l.refused || l.bytes > MOST_BYTES {
        return;
    }
    if l.file.is_none() {
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let made = dir().and_then(|d| {
            std::fs::create_dir_all(&d).ok()?;
            File::create(d.join(format!("sixm-pvp-{}.txt", wall.as_secs()))).ok()
        });
        let Some(f) = made else {
            l.refused = true;
            return;
        };
        let mut f = BufWriter::with_capacity(64 * 1024, f);
        let head = format!("{} start unix_ms={} build={} v=1\n", ms(), wall.as_millis(), crate::update::BUILD);
        l.bytes = head.len() as u64;
        let _ = f.write_all(head.as_bytes());
        l.file = Some(f);
    }
    let Some(f) = l.file.as_mut() else { return };
    let now = ms();
    if writeln!(f, "{now} {kind} {text}").is_err() {
        l.file = None;
        l.refused = true;
        return;
    }
    l.bytes += text.len() as u64 + kind.len() as u64 + 12;
    if l.flushed.is_none_or(|at| at.elapsed() >= FLUSH) {
        l.flushed = Some(Instant::now());
        if let Some(f) = l.file.as_mut() {
            let _ = f.flush();
        }
    }
}

fn p3(v: [f32; 3]) -> String {
    format!("{:.2},{:.2},{:.2}", v[0], v[1], v[2])
}

/// A state's own fields, the same in `tx` and `rx`.
fn state_text(s: &larp_net::PlayerState) -> String {
    let mut out = format!(
        "seq={} t={} pos={} hd={:.1} spd={:.2} vel={} fl={:x} hp={} wpn={:x}",
        s.seq, s.time, p3(s.pos), s.heading, s.speed, p3(s.velocity), s.flags, s.health, s.weapon & 0xffff_ffff
    );
    if s.vehicle != 0 {
        let _ = write!(out, " veh={:x} seat={}", s.vehicle & 0xffff_ffff, s.seat);
    } else if s.aim != [0.0; 3] {
        let _ = write!(out, " aim={}", p3(s.aim));
    }
    out
}

/// Our state as it goes out.
pub fn sent(s: &larp_net::PlayerState, bypass: bool) {
    if !on() {
        return;
    }
    let mut text = state_text(s);
    if bypass {
        text.push_str(" early=1");
    }
    line("tx", &text);
}

/// The states of `id` that have come since the last call, oldest first.
pub fn received(id: u32, history: &std::collections::VecDeque<(larp_net::PlayerState, Instant)>) {
    if !on() {
        return;
    }
    let mut l = log();
    let i = match l.seen.iter().position(|k| k.id == id) {
        Some(i) => i,
        None => {
            l.seen.push(Seen { id, seqs: VecDeque::new(), last: None });
            l.seen.len() - 1
        }
    };
    for (s, at) in history {
        // The history holds its last twenty: one whose count is not among the
        // last 64 written is new (a late one that came out of turn too).
        if l.seen[i].seqs.contains(&s.seq) {
            continue;
        }
        let (gap, step) = l.seen[i].last.map_or((-1, 0), |(seq, was)| {
            (at.saturating_duration_since(was).as_millis() as i64, i64::from(s.seq) - i64::from(seq))
        });
        let text = format!("id={id} at={} gap={gap} step={step} {}", ms_at(*at), state_text(s));
        write_line(&mut l, "rx", &text);
        let k = &mut l.seen[i];
        k.seqs.push_back(s.seq);
        if k.seqs.len() > 64 {
            k.seqs.pop_front();
        }
        k.last = Some((s.seq, *at));
    }
    l.seen.retain(|k| k.last.is_none_or(|(_, at)| at.elapsed() < Duration::from_secs(60)));
}

/// Whether the copy of `id`, `away` m from us, gets a line this frame.
pub fn frame_due(id: u32, away: Option<f32>) -> bool {
    if !on() || away.is_none_or(|d| d > NEAR) {
        return false;
    }
    let now = Instant::now();
    let mut l = log();
    l.company = Some(now);
    COMPANY.store(true, Ordering::Relaxed);
    match l.frames.iter_mut().find(|(who, _)| *who == id) {
        Some((_, at)) if now.saturating_duration_since(*at) < FRAME => false,
        Some((_, at)) => {
            *at = now;
            true
        }
        None => {
            l.frames.push((id, now));
            l.frames.retain(|(_, at)| now.saturating_duration_since(*at) < Duration::from_secs(60));
            true
        }
    }
}

/// Whether our own body gets its line this frame: only in company.
pub fn me_due() -> bool {
    if !on() || !COMPANY.load(Ordering::Relaxed) {
        return false;
    }
    let now = Instant::now();
    let mut l = log();
    if l.company.is_none_or(|at| now.saturating_duration_since(at) > Duration::from_secs(1)) {
        COMPANY.store(false, Ordering::Relaxed);
        return false;
    }
    if l.me.is_some_and(|at| now.saturating_duration_since(at) < FRAME) {
        return false;
    }
    l.me = Some(now);
    true
}

/// Once a frame while connected: the `net` line when a second has gone.
/// `text` is only asked for then.
pub fn second(text: impl FnOnce() -> String) {
    if !on() {
        return;
    }
    let mut l = log();
    l.ticks += 1;
    let now = Instant::now();
    let Some(was) = l.said else {
        l.said = Some(now);
        l.ticks = 0;
        return;
    };
    let took = now.saturating_duration_since(was);
    if took < Duration::from_secs(1) {
        return;
    }
    let fps = l.ticks as f32 / took.as_secs_f32();
    l.said = Some(now);
    l.ticks = 0;
    let text = format!("fps={fps:.0} {}", text());
    write_line(&mut l, "net", &text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_line_has_the_aim_on_foot_and_the_seat_in_a_car() {
        let mut s = larp_net::PlayerState { seq: 7, time: 1234, pos: [1.0, 2.0, 3.0], heading: 90.0, speed: 2.5, flags: 0x601, health: 180, ..Default::default() };
        s.aim = [10.0, 20.0, 30.0];
        s.weapon = 0x1_362c_337e;
        assert_eq!(state_text(&s), "seq=7 t=1234 pos=1.00,2.00,3.00 hd=90.0 spd=2.50 vel=0.00,0.00,0.00 fl=601 hp=180 wpn=362c337e aim=10.00,20.00,30.00");
        s.vehicle = 0xabc;
        s.seat = -1;
        assert!(state_text(&s).ends_with("wpn=362c337e veh=abc seat=-1"));
    }
}
