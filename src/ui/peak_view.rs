//! Isolated GPUI Entity (`MediaPeakView`) for the 4-bar WASAPI audio visualizer (P2-02).
//! Updates at ~110ms while music plays WITHOUT invalidating or rebuilding the root `VoltDockView`!

use gpui::{Context, Hsla, IntoElement, Render, Window};

use crate::ui::gauges::audio_peak_bars_color;

pub struct MediaPeakView {
    pub peak: f32,
    pub playing: bool,
    pub bar_color: Hsla,
    pub height_px: f32,
}

impl MediaPeakView {
    pub fn new(bar_color: Hsla, height_px: f32) -> Self {
        Self {
            peak: 0.0,
            playing: false,
            bar_color,
            height_px,
        }
    }

    pub fn update_peak(&mut self, peak: f32, playing: bool, cx: &mut Context<Self>) {
        if (self.peak - peak).abs() >= 0.02 || self.playing != playing {
            self.peak = peak;
            self.playing = playing;
            cx.notify();
        }
    }

    pub fn set_style(&mut self, bar_color: Hsla, height_px: f32) {
        self.bar_color = bar_color;
        self.height_px = height_px;
    }
}

impl Render for MediaPeakView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        audio_peak_bars_color(self.peak, self.playing, self.height_px, self.bar_color)
    }
}
