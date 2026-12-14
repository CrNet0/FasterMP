//! The title's own screen effects of its character switch, for the sky
//! camera ([`crate::sky_cam`]): shown as the view leaves the player and as
//! it comes back down to them, never in between.
//!
//! Found by recording (`fxtrace`) the natives the story's scripts call as a
//! switch begins: it plays the effect `9bf22e99` (a blur) by hash. The
//! title's own switch code (title+0x265B60E) plays "SwitchHUDIn" too. Played
//! by hash, an effect shows until stopped (checked in game 2026-12-14).
//! Like the script cameras, they are played with the title's ready byte set
//! ([`crate::sky_cam::with_ready`]).

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_mod_api::{Args, Mod};

use crate::script_markers::joaat;

/// The story's switch's blur.
const BLUR: u32 = 0x9BF2_2E99;
/// Play and stop an effect by its hash (`i`).
const PLAY_EFFECT: u64 = 0x4750_A74C_6472_A2B3;
const STOP_EFFECT: u64 = 0xABE5_4678_528B_3DD5;
/// `skycam fx` shows them this long.
const SHOW: Duration = Duration::from_secs(4);

/// The effects of a switch.
fn effects() -> [u32; 2] {
    [BLUR, joaat("SwitchHUDIn")]
}

static SHOWING: Mutex<Option<(Instant, Vec<u32>)>> = Mutex::new(None);

fn play_these(m: &Mod, hashes: &[u32]) {
    crate::sky_cam::with_ready(|| {
        for &h in hashes {
            let _ = m.call(STOP_EFFECT, &Args::new().uint(h));
            let _ = m.call(PLAY_EFFECT, &Args::new().uint(h));
        }
    });
}

fn stop_these(m: &Mod, hashes: &[u32]) {
    crate::sky_cam::with_ready(|| {
        for &h in hashes {
            let _ = m.call(STOP_EFFECT, &Args::new().uint(h));
        }
    });
}

/// The switch's effects on (again, from their start).
pub fn play(m: &Mod) {
    play_these(m, &effects());
}

/// The switch's effects off.
pub fn stop(m: &Mod) {
    stop_these(m, &effects());
}

/// `skycam fx [name|0xhash …]`: effects for a few seconds, here: the
/// switch's, or those named.
pub fn command(m: &Mod, names: &[&str]) -> Result<String, String> {
    let hashes: Vec<u32> = if names.is_empty() {
        effects().to_vec()
    } else {
        names
            .iter()
            .map(|n| match n.strip_prefix("0x") {
                Some(hex) => u32::from_str_radix(hex, 16).map_err(|e| format!("{n}: {e}")),
                None => Ok(joaat(n)),
            })
            .collect::<Result<_, _>>()?
    };
    let mut showing = SHOWING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, was)) = showing.take() {
        stop_these(m, &was);
    }
    play_these(m, &hashes);
    let said: Vec<String> = hashes.iter().map(|h| format!("{h:08x}")).collect();
    *showing = Some((Instant::now(), hashes));
    Ok(format!(
        "effects {} for {} s",
        said.join(" "),
        SHOW.as_secs()
    ))
}

pub fn tick(m: &Mod) {
    let mut showing = SHOWING.lock().unwrap_or_else(PoisonError::into_inner);
    if showing.as_ref().is_some_and(|(at, _)| at.elapsed() >= SHOW)
        && let Some((_, was)) = showing.take()
    {
        stop_these(m, &was);
    }
}
