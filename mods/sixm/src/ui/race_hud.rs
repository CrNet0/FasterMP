//! The race's numbers in the look of the game's own race HUD: PROGRESS and
//! its share in a slanted box, the place among the racers in a chequered
//! box edged in the racer's colour, and the race's clock under them, all
//! against the right edge.
//!
//! The type is Bahnschrift, Windows' own DIN face, at its boldest and most
//! condensed (its `wght` and `wdth` axes), read from the system's fonts
//! folder; nothing is shipped. Without it, egui's own face.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use sixm_egui::egui::{self, Align2, Color32, FontFamily, FontId, Pos2, Rect, Shape, Stroke, pos2, vec2};

/// The family the race's type is under, once it is loaded.
const FAMILY: &str = "sixm-race";
static LOADED: AtomicBool = AtomicBool::new(false);

/// The racer's colour: the bar at the place box's edge.
pub const PINK: Color32 = Color32::from_rgb(232, 92, 146);
const WHITE: Color32 = Color32::from_rgb(242, 242, 238);
const BOX: Color32 = Color32::from_rgba_premultiplied(30, 30, 36, 220);
const CHECK_DARK: Color32 = Color32::from_rgba_premultiplied(24, 24, 28, 225);
const CHECK_LIGHT: Color32 = Color32::from_rgba_premultiplied(44, 44, 50, 225);

/// What the HUD shows.
#[derive(Clone, Debug, PartialEq)]
pub struct RaceHud {
    /// How far along the track, 0 to 1.
    pub progress: f32,
    /// The racer's place, and how many race.
    pub place: u32,
    pub racers: u32,
    /// The race's clock, and whether it runs on from when it was given.
    pub ms: u64,
    pub running: bool,
    pub at: Instant,
}

impl RaceHud {
    /// The clock now.
    fn clock_ms(&self, now: Instant) -> u64 {
        if self.running {
            self.ms.saturating_add(now.saturating_duration_since(self.at).as_millis() as u64)
        } else {
            self.ms
        }
    }
}

/// `01:14.480`; past an hour, `1:01:14.480`.
pub fn clock(ms: u64) -> String {
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{ms:03}") } else { format!("{m:02}:{s:02}.{ms:03}") }
}

/// Loads the race's type into `context`, from the system's fonts folder.
/// Before the context's first pass: a family is there from its next.
pub fn load_font(context: &egui::Context) -> Result<(), String> {
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let path = std::path::Path::new(&windows).join("Fonts").join("bahnschrift.ttf");
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut data = egui::FontData::from_owned(bytes);
    data.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 700.0), (b"wdth", 75.0)]);
    context.add_font(egui::epaint::text::FontInsert::new(
        FAMILY,
        data,
        vec![egui::epaint::text::InsertFontFamily {
            family: FontFamily::Name(FAMILY.into()),
            priority: egui::epaint::text::FontPriority::Highest,
        }],
    ));
    LOADED.store(true, Ordering::Relaxed);
    Ok(())
}

fn font(size: f32) -> FontId {
    if LOADED.load(Ordering::Relaxed) {
        FontId::new(size, FontFamily::Name(FAMILY.into()))
    } else {
        FontId::proportional(size)
    }
}

/// Text with a soft shadow, placed by `align` at `at`; the rectangle it took.
fn text(painter: &egui::Painter, at: Pos2, align: Align2, s: &str, font: &FontId, colour: Color32) -> Rect {
    let shadow = (font.size * 0.04).max(1.0);
    painter.text(at + vec2(shadow, shadow), align, s, font.clone(), Color32::from_black_alpha(150));
    painter.text(at, align, s, font.clone(), colour)
}

/// A capital's height as a share of the font size (Bahnschrift's, and near
/// enough egui's own face's).
const CAP: f32 = 0.7;

/// How far to move text placed by a centred `Align2` so its capitals and
/// digits, rather than its whole line (with room under the baseline for
/// descenders), sit on the centre.
fn cap_shift(painter: &egui::Painter, s: &str, font: &FontId) -> f32 {
    let galley = painter.layout_no_wrap(s.to_owned(), font.clone(), WHITE);
    let Some(baseline) = galley.rows.first().and_then(|r| r.row.glyphs.first().map(|g| r.pos.y + g.pos.y)) else {
        return 0.0;
    };
    galley.size().y / 2.0 - baseline + CAP * font.size / 2.0
}

/// Text centred on `at` by its capitals' height (aligned left, right or
/// centred across by `align`).
fn centred(painter: &egui::Painter, at: Pos2, align: Align2, s: &str, font: &FontId, colour: Color32) -> Rect {
    text(painter, at + vec2(0.0, cap_shift(painter, s, font)), align, s, font, colour)
}

/// The HUD's rectangles for a screen `screen` points in size: the label's
/// box, the place box and the clock's line, laid out from the bottom right.
struct Layout {
    unit: f32,
    progress: Rect,
    place: Rect,
    clock: Rect,
}

/// The clock's type size, and the height its line takes, in units.
const CLOCK_SIZE: f32 = 76.0;
const CLOCK_LINE: f32 = 92.0;

fn layout(screen: Rect) -> Layout {
    // Sized to the screen's height, as the game's own HUD is.
    let unit = (screen.height() / 1080.0).max(0.5);
    let right = screen.right() - (screen.width() * 0.03).max(16.0);
    let bottom = screen.top() + screen.height() * 0.9;
    // The clock's line is as tall as its type lays out (76 points' worth),
    // so its digits never reach up into the place box.
    let clock = Rect::from_min_max(pos2(right - 300.0 * unit, bottom - CLOCK_LINE * unit), pos2(right, bottom));
    let place = Rect::from_min_max(
        pos2(right - 136.0 * unit, clock.top() - 8.0 * unit - 64.0 * unit),
        pos2(right, clock.top() - 8.0 * unit),
    );
    let progress = Rect::from_min_max(
        pos2(right - 104.0 * unit, place.top() - 18.0 * unit - 36.0 * unit),
        pos2(right, place.top() - 18.0 * unit),
    );
    Layout { unit, progress, place, clock }
}

/// A box with its left edge leaning right at the top, as the game's are.
fn slanted(painter: &egui::Painter, r: Rect, lean: f32, fill: Color32) {
    let points = vec![
        pos2(r.left() + lean, r.top()),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ];
    painter.add(Shape::convex_polygon(points, fill, Stroke::NONE));
}

/// A chequered box: squares of `cell` in two dark greys.
fn chequered(painter: &egui::Painter, r: Rect, cell: f32) {
    let painter = painter.with_clip_rect(r);
    let (columns, rows) = ((r.width() / cell).ceil() as i32, (r.height() / cell).ceil() as i32);
    for row in 0..rows {
        for column in 0..columns {
            let at = pos2(r.left() + column as f32 * cell, r.top() + row as f32 * cell);
            let colour = if (row + column) % 2 == 0 { CHECK_DARK } else { CHECK_LIGHT };
            painter.rect_filled(Rect::from_min_size(at, vec2(cell, cell)), 0.0, colour);
        }
    }
}

/// Draws `hud` at the bottom right of the screen.
pub fn paint(ui: &egui::Ui, hud: &RaceHud) {
    let painter = ui.painter();
    let l = layout(ui.max_rect());
    let u = l.unit;

    // PROGRESS, and its share in a slanted box.
    slanted(painter, l.progress, 9.0 * u, BOX);
    let share = format!("{:.0}%", (hud.progress.clamp(0.0, 1.0) * 100.0).floor());
    centred(painter, l.progress.center() + vec2(4.0 * u, 0.0), Align2::CENTER_CENTER, &share, &font(30.0 * u), WHITE);
    centred(
        painter,
        pos2(l.progress.left() - 14.0 * u, l.progress.center().y),
        Align2::RIGHT_CENTER,
        "PROGRESS",
        &font(40.0 * u),
        WHITE,
    );

    // The place, in a chequered box edged in the racer's colour.
    chequered(painter, l.place, 22.0 * u);
    let edge = Rect::from_min_max(pos2(l.place.right() - 5.0 * u, l.place.top()), l.place.right_bottom());
    painter.rect_filled(edge, 0.0, PINK);
    let place = format!("{} / {}", hud.place.max(1), hud.racers.max(hud.place).max(1));
    centred(painter, l.place.center() - vec2(2.5 * u, 0.0), Align2::CENTER_CENTER, &place, &font(56.0 * u), WHITE);

    // The clock, its laid-out top just under the place box.
    let reading = clock(hud.clock_ms(Instant::now()));
    let size = painter.layout_no_wrap(reading.clone(), font(CLOCK_SIZE * u), WHITE).size();
    let top = (l.clock.bottom() - size.y).max(l.place.bottom() + 2.0 * u);
    text(painter, pos2(l.clock.right(), top), Align2::RIGHT_TOP, &reading, &font(CLOCK_SIZE * u), WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_reads_as_the_games() {
        assert_eq!(clock(74_480), "01:14.480");
        assert_eq!(clock(0), "00:00.000");
        assert_eq!(clock(3_661_005), "1:01:01.005");
    }

    #[test]
    fn a_running_clock_goes_on_from_when_it_was_given() {
        let at = Instant::now();
        let mut hud = RaceHud { progress: 0.5, place: 1, racers: 2, ms: 1000, running: true, at };
        assert_eq!(hud.clock_ms(at + std::time::Duration::from_millis(250)), 1250);
        hud.running = false;
        assert_eq!(hud.clock_ms(at + std::time::Duration::from_millis(250)), 1000);
    }

    #[test]
    fn the_hud_keeps_to_the_bottom_right_and_does_not_overlap() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let l = layout(screen);
        for r in [l.progress, l.place, l.clock] {
            assert!(screen.contains_rect(r), "{r:?}");
            assert!(r.left() > screen.width() * 0.5);
        }
        assert!(l.progress.bottom() <= l.place.top());
        assert!(l.place.bottom() <= l.clock.top());
    }
}
