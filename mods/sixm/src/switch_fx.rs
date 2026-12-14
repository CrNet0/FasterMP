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
/// Every effect off: stopping one by hash does not always end it.
const STOP_ALL_EFFECTS: u64 = 0xB39B_02DE_99A9_F5F2;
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
        let _ = m.call(STOP_ALL_EFFECTS, &Args::new());
    });
}

/// `skycam clear`: every screen effect off.
pub fn clear(m: &Mod) -> String {
    SHOWING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    stop_these(m, &effects());
    "every screen effect off".into()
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

/// The title's switch sound events: `(name, switch type, a second value)`.
/// Its switch code (title+0x264F650 on) posts "In", "close_range", "Out",
/// "Camera_Move", "Hit_1" and "Hit_2" through it; the name is hashed and
/// looked up among the audio events, the two values go with it ("switchtype"
/// is the first's name). 0 and -1 are what the code posts most.
const SOUND_EVENT: usize = 0x43D_E250;
const SOUND_EVENT_ENTRY: [u8; 15] = [
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xD8, 0x03, 0x00, 0x00,
];

/// Posts the switch's sound event `name`; false when the title's function
/// is not the one expected.
pub fn sound(name: &str, kind: i32, value: i32) -> bool {
    let Some(at) = crate::pool::title().map(|t| t + SOUND_EVENT) else {
        return false;
    };
    let mut entry = [0u8; 15];
    if !crate::pool::copy(at, &mut entry) || entry != SOUND_EVENT_ENTRY {
        return false;
    }
    let Ok(name) = std::ffi::CString::new(name) else {
        return false;
    };
    // SAFETY: the title's function, its entry checked just above, with the
    // arguments its own switch code passes it: a string, two 32-bit values.
    let post: extern "system" fn(*const std::ffi::c_char, i32, i32) =
        unsafe { std::mem::transmute(at) };
    crate::sky_cam::with_ready(|| post(name.as_ptr(), kind, value));
    true
}

/// `skycam sound <name> [type value]`.
pub fn sound_command(args: &[&str]) -> Result<String, String> {
    let name = args
        .first()
        .ok_or("skycam sound <In|Out|close_range|Camera_Move|Hit_1|Hit_2> [type value]")?;
    let kind = args
        .get(1)
        .map_or(Ok(0), |a| a.parse::<i32>())
        .map_err(|e| e.to_string())?;
    let value = args
        .get(2)
        .map_or(Ok(-1), |a| a.parse::<i32>())
        .map_err(|e| e.to_string())?;
    if sound(name, kind, value) {
        Ok(format!("sound event {name} ({kind}, {value}) posted"))
    } else {
        Err("the sound event function is not where it was expected".into())
    }
}
