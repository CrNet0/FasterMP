//! Scale HTML, not the child window, composition surface or pointer coordinates.

/// CSS pixels already include WebView2's raster scale. Fit the same 1080p
/// layout as egui in the *client*, independent of the game's render target.
fn menu_zoom((w, h): (i32, i32), raster: f64, overlay: bool) -> Option<f64> {
    if w <= 0 || h <= 0 || !raster.is_finite() || raster <= 0.0 {
        return None;
    }
    let fit = (f64::from(w) / 1920.0).min(f64::from(h) / 1080.0);
    // Let responsive overlays use their CSS font minima at 720p. Below that,
    // keep fitting a 1280x720 viewport so even the console can still page.
    // The full directory retains its 1080p two-column layout in both hosts.
    let scale = if overlay {
        let compact = (f64::from(w) / 1280.0).min(f64::from(h) / 720.0);
        fit.max(compact.min(1.0))
    } else {
        fit
    };
    Some((scale / raster).clamp(0.25, 5.0))
}

#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Controller3,
};

#[cfg(windows)]
pub struct MenuScale {
    controller: ICoreWebView2Controller3,
    overlay: bool,
    last: Option<f64>,
}

#[cfg(windows)]
impl MenuScale {
    pub fn new(controller: &ICoreWebView2Controller, overlay: bool) -> Option<Self> {
        use windows::core::Interface;
        // Older runtimes without RasterizationScale retain their usual zoom.
        Some(Self {
            controller: controller.cast().ok()?,
            overlay,
            last: None,
        })
    }

    pub fn update(&mut self, client: (i32, i32)) {
        // Monitor scale can change without a resize. Use the controller's
        // own scale, not a guess based on the game's DPI awareness.
        let mut raster = 0.0;
        // SAFETY: both calls run on the controller's owning STA.
        unsafe {
            if self.controller.RasterizationScale(&mut raster).is_ok()
                && let Some(zoom) = menu_zoom(client, raster, self.overlay)
                && self.last != Some(zoom)
                && self.controller.SetZoomFactor(zoom).is_ok()
            {
                self.last = Some(zoom);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::menu_zoom;

    #[test]
    fn layout_and_pointer_use_one_scale_at_each_monitor_dpi() {
        for (client, css) in [
            ((1280, 720), (1920.0, 1080.0)),
            ((1920, 1080), (1920.0, 1080.0)),
            ((2560, 1440), (1920.0, 1080.0)),
            ((3440, 1440), (2580.0, 1080.0)),
            ((3840, 2160), (1920.0, 1080.0)),
            ((1280, 800), (1920.0, 1200.0)),
        ] {
            for raster in [1.0, 1.5, 2.25] {
                let scale = raster * menu_zoom(client, raster, false).unwrap();
                for (pixels, units) in [(client.0, css.0), (client.1, css.1)] {
                    let pixels = f64::from(pixels);
                    assert!((pixels / scale - units).abs() < 1e-6);
                    // A pointer near the far edge, in raw client pixels.
                    assert!((pixels * 0.95 / scale - units * 0.95).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn responsive_overlays_keep_their_font_floor_without_enlarging_the_console() {
        for (client, css) in [
            ((960, 480), (1440.0, 720.0)),
            ((1280, 720), (1280.0, 720.0)),
            ((1280, 800), (1280.0, 800.0)),
            ((1920, 1080), (1920.0, 1080.0)),
            ((2560, 1440), (1920.0, 1080.0)),
            ((3440, 1440), (2580.0, 1080.0)),
            ((3840, 2160), (1920.0, 1080.0)),
        ] {
            for raster in [1.0, 1.5, 2.25] {
                let scale = raster * menu_zoom(client, raster, true).unwrap();
                assert!((f64::from(client.0) / scale - css.0).abs() < 1e-6);
                assert!((f64::from(client.1 / 4) / scale - css.1 / 4.0).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn no_zoom_for_a_minimized_window_or_invalid_scale() {
        assert_eq!(menu_zoom((0, 1080), 1.5, true), None);
        assert_eq!(menu_zoom((1920, 0), 1.0, false), None);
        assert_eq!(menu_zoom((1920, 1080), 0.0, true), None);
        assert_eq!(menu_zoom((1920, 1080), f64::NAN, false), None);
    }
}
