//! The title's own screen effect of its character switch (a blur and a
//! tint), for the sky camera ([`crate::sky_cam`]).
//!
//! Found by recording (`fxtrace`) the natives the story's scripts call as a
//! switch begins: it plays the effect [`SWITCH_EFFECT`] by hash (and slows
//! time to a tenth for a moment). Checked in game 2026-12-14: played this
//! way it shows, and it stays until stopped. Like the script cameras, it is
//! played with the title's ready byte set ([`crate::sky_cam::with_ready`]).

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Mod};

/// The effect played as the story's switch begins.
const SWITCH_EFFECT: u32 = 0x9BF2_2E99;
/// Play and stop an effect by its hash (`i`).
const PLAY_EFFECT: u64 = 0x4750_A74C_6472_A2B3;
const STOP_EFFECT: u64 = 0xABE5_4678_528B_3DD5;
/// `skycam fx` shows it this long.
const SHOW: Duration = Duration::from_secs(4);

static SHOWING: Mutex<Option<Instant>> = Mutex::new(None);

/// The switch's effect on (again, from its start).
pub fn play(m: &Mod) {
    crate::sky_cam::with_ready(|| {
        let _ = m.call(STOP_EFFECT, &Args::new().uint(SWITCH_EFFECT));
        let _ = m.call(PLAY_EFFECT, &Args::new().uint(SWITCH_EFFECT));
    });
}

/// The switch's effect off.
pub fn stop(m: &Mod) {
    crate::sky_cam::with_ready(|| m.call(STOP_EFFECT, &Args::new().uint(SWITCH_EFFECT)));
}

/// `skycam fx`: the effect for a few seconds, here.
pub fn command(m: &Mod) -> Result<String, String> {
    play(m);
    *SHOWING.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    Ok(format!("the switch's effect for {} s", SHOW.as_secs()))
}

pub fn tick(m: &Mod) {
    let mut showing = SHOWING.lock().unwrap_or_else(PoisonError::into_inner);
    if showing.is_some_and(|at| at.elapsed() >= SHOW) {
        *showing = None;
        if !crate::sky_cam::up() {
            stop(m);
        }
    }
}
