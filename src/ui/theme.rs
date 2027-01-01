//! Authentic 6-Layer Apple Liquid Glass optical theme tokens & D3D11 canvas surface renderer.
//! - True translucent chromatic-boosted 4-quadrant live desktop refraction (`saturate 1.55x–1.72x`)
//! - Upper curved liquid meniscus reflection + cool bottom-right prismatic edge dispersion
//! - Dual Fresnel specular inner/outer glass bevel + 440ms interactive diagonal liquid glint
//! - Smooth premultiplied linear-light RGBA interpolation across EVERY token simultaneously
//!   (zero binary `dark_ink` mid-transition flips, zero `contrast_guard` white/black strobe!)

use gpui::{
    BorderStyle, Bounds, BoxShadow, Corners, Edges, Hsla, Pixels, Rgba, Window, linear_color_stop,
    linear_gradient, point, px, quad,
};

use crate::model::BackdropSnapshot;
use crate::prefs::{ResolvedGlassTone, ThemeMode};
use crate::telemetry_ui::{
    GlassOpticalRecipe, HealthTier, battery_tier_color_u32, compute_glass_recipe,
    resolve_glass_tone, wcag_contrast_ratio,
};

pub fn rgb_u8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: a.clamp(0.0, 1.0),
    }
    .into()
}

pub fn hex_alpha(hex: u32, a: f32) -> Hsla {
    let r = ((hex >> 16) & 0xFF) as u8;
    let g = ((hex >> 8) & 0xFF) as u8;
    let b = (hex & 0xFF) as u8;
    rgb_u8(r, g, b, a)
}

pub fn rgb_f32(c: [f32; 3], a: f32) -> Hsla {
    Rgba {
        r: (c[0] / 255.0).clamp(0.0, 1.0),
        g: (c[1] / 255.0).clamp(0.0, 1.0),
        b: (c[2] / 255.0).clamp(0.0, 1.0),
        a: a.clamp(0.0, 1.0),
    }
    .into()
}

pub fn rgb_triple(c: [u8; 3], a: f32) -> Hsla {
    rgb_u8(c[0], c[1], c[2], a)
}

/// Premultiplied linear-light sRGB interpolation: neutral luminous crossfade with zero hue spin!
pub fn lerp_hsla_rgba(a: Hsla, b: Hsla, t: f32) -> Hsla {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let a: Rgba = a.into();
    let b: Rgba = b.into();
    let wa = (1.0 - t) * a.a;
    let wb = t * b.a;
    let alpha = (wa + wb).clamp(0.0, 1.0);
    if alpha <= 1e-6 {
        return gpui::transparent_black();
    }
    let mix = |x: f32, y: f32| {
        let decode = |c: f32| {
            let c = c.clamp(0.0, 1.0);
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let linear = ((decode(x) * wa + decode(y) * wb) / alpha).clamp(0.0, 1.0);
        if linear <= 0.0031308 {
            linear * 12.92
        } else {
            (1.055 * linear.powf(1.0 / 2.4) - 0.055).clamp(0.0, 1.0)
        }
    };
    Rgba {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
        a: alpha,
    }
    .into()
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn lerp_rgb3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
    ]
}

fn max_rgba_diff(a: Hsla, b: Hsla) -> f32 {
    let ra: Rgba = a.into();
    let rb: Rgba = b.into();
    (ra.r - rb.r)
        .abs()
        .max((ra.g - rb.g).abs())
        .max((ra.b - rb.b).abs())
        .max((ra.a - rb.a).abs())
}

/// Luminance-preserving chromatic saturation boost mimicking CSS `backdrop-filter: saturate(...) brightness(...)`.
fn refract_channel(rgb: [f32; 3], saturation: f32, brightness: f32) -> [f32; 3] {
    let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    let boost = |ch: f32| -> f32 {
        let sat = luma + (ch - luma) * saturation;
        (sat * brightness).clamp(0.0, 255.0)
    };
    [boost(rgb[0]), boost(rgb[1]), boost(rgb[2])]
}

#[derive(Debug, Clone, Copy)]
pub struct GlassTheme {
    pub tone: ResolvedGlassTone,
    /// Continuous glass polarity (`0.0` = Dark Obsidian Glass, `1.0` = Light Liquid Glass).
    pub tone_blend: f32,
    /// Continuous ink polarity (`0.0` = White ink on dark glass, `1.0` = Dark ink on light glass).
    pub ink_blend: f32,
    pub recipe: GlassOpticalRecipe,
    pub dark_ink: bool,
    pub complexity: f32,

    pub quad_tl: [f32; 3],
    pub quad_tr: [f32; 3],
    pub quad_bl: [f32; 3],
    pub quad_br: [f32; 3],
    pub tint_rgb: [f32; 3],
    pub tint_alpha: f32,
    pub brightness: f32,

    pub ink: Hsla,
    pub ink_muted: Hsla,
    pub ink_subtle: Hsla,

    pub surface_solid: Hsla,
    pub card: Hsla,
    pub card_hover: Hsla,
    pub hero_top: Hsla,
    pub hero_bottom: Hsla,
    pub well: Hsla,
    pub hairline: Hsla,
    pub divider: Hsla,
    pub rim_outer_tl: Hsla,
    pub rim_outer_br: Hsla,
    pub rim_inner_tl: Hsla,

    /// Vivid graphic accent tokens (rings, pixel bars, icons)
    pub good: Hsla,
    pub good_soft: Hsla,
    pub warn: Hsla,
    pub warn_soft: Hsla,
    pub crit: Hsla,
    pub crit_soft: Hsla,
    pub charge: Hsla,
    pub charge_bright: Hsla,
    pub charge_soft: Hsla,
    pub ext: Hsla,
    pub ext_soft: Hsla,

    /// High-contrast WCAG AA+/AAA text tokens
    pub good_text: Hsla,
    pub warn_text: Hsla,
    pub crit_text: Hsla,
    pub charge_text: Hsla,
    pub ext_text: Hsla,

    pub ecg_stroke: Hsla,
    pub ecg_peak: Hsla,
    pub ecg_glow: Hsla,
    pub ecg_ink: Hsla,
    pub ecg_dot: Hsla,
}

impl GlassTheme {
    pub fn resolve(
        mode: ThemeMode,
        backdrop: &BackdropSnapshot,
        prev_tone: Option<ResolvedGlassTone>,
        has_sampled: bool,
    ) -> Self {
        let backend_rec = if has_sampled {
            Some(backdrop.recommended_tone.as_str())
        } else {
            None
        };
        let tone = resolve_glass_tone(mode, backdrop.luminance, prev_tone, backend_rec);
        let tone_blend = if tone == ResolvedGlassTone::Light {
            1.0
        } else {
            0.0
        };
        let recipe = compute_glass_recipe(tone, backdrop.complexity);
        // Lock ink polarity strictly to the Schmitt-hysteresis + anti-flap protected `tone`
        // so mid-tone or dynamic wallpapers NEVER chatter text white<->black independently of glass tone!
        let dark_ink = tone == ResolvedGlassTone::Light;
        let ink_blend = if dark_ink { 1.0 } else { 0.0 };

        // Authentic translucent Apple Liquid Glass card substrates:
        // let refracted ambient desktop hues glow gracefully behind the frosted cards!
        let (
            surface_solid,
            card,
            card_hover,
            hero_top,
            hero_bottom,
            well,
            hairline,
            divider,
            rim_outer_tl,
            rim_outer_br,
            rim_inner_tl,
        ) = if dark_ink {
            (
                hex_alpha(0xFAFBFD, 0.96),
                rgb_u8(255, 255, 255, 0.50),
                rgb_u8(255, 255, 255, 0.72),
                rgb_u8(255, 255, 255, 0.60),
                rgb_u8(242, 247, 255, 0.44),
                rgb_u8(18, 26, 44, 0.085),
                rgb_u8(18, 26, 44, 0.14),
                rgb_u8(18, 26, 44, 0.10),
                rgb_u8(255, 255, 255, 0.94),
                rgb_u8(188, 222, 255, 0.74),
                rgb_u8(255, 255, 255, 0.68),
            )
        } else {
            (
                hex_alpha(0x161820, 0.96),
                rgb_u8(20, 24, 36, 0.46),
                rgb_u8(255, 255, 255, 0.14),
                rgb_u8(34, 40, 56, 0.50),
                rgb_u8(16, 20, 32, 0.52),
                rgb_u8(10, 14, 22, 0.40),
                rgb_u8(255, 255, 255, 0.18),
                rgb_u8(255, 255, 255, 0.12),
                rgb_u8(255, 255, 255, 0.52),
                rgb_u8(152, 208, 255, 0.34),
                rgb_u8(255, 255, 255, 0.26),
            )
        };

        let (ink, ink_muted, ink_subtle) = if dark_ink {
            (
                rgb_u8(8, 11, 18, 1.0),
                rgb_u8(26, 34, 50, 1.0),
                rgb_u8(54, 64, 84, 1.0),
            )
        } else {
            (
                rgb_u8(248, 250, 255, 1.0),
                rgb_u8(216, 224, 238, 1.0),
                rgb_u8(170, 182, 202, 1.0),
            )
        };

        let (
            good,
            good_soft,
            warn,
            warn_soft,
            crit,
            crit_soft,
            charge,
            charge_bright,
            charge_soft,
            ext,
            ext_soft,
            good_text,
            warn_text,
            crit_text,
            charge_text,
            ext_text,
            ecg_stroke,
            ecg_peak,
            ecg_glow,
            ecg_ink,
            ecg_dot,
        ) = if dark_ink {
            (
                hex_alpha(0x0FA95C, 1.0),
                hex_alpha(0x0FA95C, 0.17),
                hex_alpha(0xC97A00, 1.0),
                hex_alpha(0xD49200, 0.19),
                hex_alpha(0xD92038, 1.0),
                hex_alpha(0xE02438, 0.18),
                hex_alpha(0x0A9978, 1.0),
                hex_alpha(0x14BA94, 1.0),
                hex_alpha(0x0A9978, 0.18),
                hex_alpha(0x475A8C, 1.0),
                hex_alpha(0x475A8C, 0.16),
                hex_alpha(0x004D26, 1.0),
                hex_alpha(0x6E3E00, 1.0),
                hex_alpha(0x9A0E22, 1.0),
                hex_alpha(0x004D39, 1.0),
                hex_alpha(0x1E2F66, 1.0),
                rgb_u8(216, 58, 82, 0.34),
                rgb_u8(228, 66, 90, 0.72),
                rgb_u8(224, 72, 96, 0.14),
                rgb_u8(202, 52, 76, 0.22),
                rgb_u8(212, 62, 84, 0.12),
            )
        } else {
            (
                hex_alpha(0x2EE58A, 1.0),
                hex_alpha(0x2EE58A, 0.18),
                hex_alpha(0xF5C438, 1.0),
                hex_alpha(0xF5C438, 0.20),
                hex_alpha(0xFF4D5A, 1.0),
                hex_alpha(0xFF4D5A, 0.24),
                hex_alpha(0x2BE4B8, 1.0),
                hex_alpha(0x88FFE6, 1.0),
                hex_alpha(0x2BE4B8, 0.20),
                hex_alpha(0x9CB4E8, 1.0),
                hex_alpha(0x9CB4E8, 0.18),
                hex_alpha(0x7CF7B8, 1.0),
                hex_alpha(0xFFE074, 1.0),
                hex_alpha(0xFF9EA6, 1.0),
                hex_alpha(0x7AF7D8, 1.0),
                hex_alpha(0xC6DAFF, 1.0),
                rgb_u8(255, 124, 142, 0.44),
                rgb_u8(255, 166, 178, 0.88),
                rgb_u8(255, 104, 128, 0.18),
                rgb_u8(255, 138, 156, 0.26),
                rgb_u8(255, 126, 144, 0.13),
            )
        };

        let to_f3 = |c: [u8; 3]| [c[0] as f32, c[1] as f32, c[2] as f32];

        Self {
            tone,
            tone_blend,
            ink_blend,
            recipe,
            dark_ink,
            complexity: backdrop.complexity,
            quad_tl: to_f3(backdrop.quad_tl),
            quad_tr: to_f3(backdrop.quad_tr),
            quad_bl: to_f3(backdrop.quad_bl),
            quad_br: to_f3(backdrop.quad_br),
            tint_rgb: to_f3(recipe.tint_rgb),
            tint_alpha: recipe.tint_alpha,
            brightness: recipe.brightness,
            ink,
            ink_muted,
            ink_subtle,
            surface_solid,
            card,
            card_hover,
            hero_top,
            hero_bottom,
            well,
            hairline,
            divider,
            rim_outer_tl,
            rim_outer_br,
            rim_inner_tl,
            good,
            good_soft,
            warn,
            warn_soft,
            crit,
            crit_soft,
            charge,
            charge_bright,
            charge_soft,
            ext,
            ext_soft,
            good_text,
            warn_text,
            crit_text,
            charge_text,
            ext_text,
            ecg_stroke,
            ecg_peak,
            ecg_glow,
            ecg_ink,
            ecg_dot,
        }
    }

    /// Silky, flicker-free premultiplied linear-light interpolation across ALL tokens simultaneously.
    /// Zero binary `if dark_ink` snaps mid-flight!
    pub fn lerp_toward(&self, target: &Self, t: f32) -> Self {
        let tc = t.clamp(0.0, 1.0);
        if tc >= 1.0 {
            return *target;
        }
        let ink_blend = lerp_f32(self.ink_blend, target.ink_blend, tc);
        Self {
            tone: target.tone,
            tone_blend: lerp_f32(self.tone_blend, target.tone_blend, tc),
            ink_blend,
            recipe: target.recipe,
            dark_ink: ink_blend >= 0.5,
            complexity: lerp_f32(self.complexity, target.complexity, tc),
            quad_tl: lerp_rgb3(self.quad_tl, target.quad_tl, tc),
            quad_tr: lerp_rgb3(self.quad_tr, target.quad_tr, tc),
            quad_bl: lerp_rgb3(self.quad_bl, target.quad_bl, tc),
            quad_br: lerp_rgb3(self.quad_br, target.quad_br, tc),
            tint_rgb: lerp_rgb3(self.tint_rgb, target.tint_rgb, tc),
            tint_alpha: lerp_f32(self.tint_alpha, target.tint_alpha, tc),
            brightness: lerp_f32(self.brightness, target.brightness, tc),
            ink: lerp_hsla_rgba(self.ink, target.ink, tc),
            ink_muted: lerp_hsla_rgba(self.ink_muted, target.ink_muted, tc),
            ink_subtle: lerp_hsla_rgba(self.ink_subtle, target.ink_subtle, tc),
            surface_solid: lerp_hsla_rgba(self.surface_solid, target.surface_solid, tc),
            card: lerp_hsla_rgba(self.card, target.card, tc),
            card_hover: lerp_hsla_rgba(self.card_hover, target.card_hover, tc),
            hero_top: lerp_hsla_rgba(self.hero_top, target.hero_top, tc),
            hero_bottom: lerp_hsla_rgba(self.hero_bottom, target.hero_bottom, tc),
            well: lerp_hsla_rgba(self.well, target.well, tc),
            hairline: lerp_hsla_rgba(self.hairline, target.hairline, tc),
            divider: lerp_hsla_rgba(self.divider, target.divider, tc),
            rim_outer_tl: lerp_hsla_rgba(self.rim_outer_tl, target.rim_outer_tl, tc),
            rim_outer_br: lerp_hsla_rgba(self.rim_outer_br, target.rim_outer_br, tc),
            rim_inner_tl: lerp_hsla_rgba(self.rim_inner_tl, target.rim_inner_tl, tc),
            good: lerp_hsla_rgba(self.good, target.good, tc),
            good_soft: lerp_hsla_rgba(self.good_soft, target.good_soft, tc),
            warn: lerp_hsla_rgba(self.warn, target.warn, tc),
            warn_soft: lerp_hsla_rgba(self.warn_soft, target.warn_soft, tc),
            crit: lerp_hsla_rgba(self.crit, target.crit, tc),
            crit_soft: lerp_hsla_rgba(self.crit_soft, target.crit_soft, tc),
            charge: lerp_hsla_rgba(self.charge, target.charge, tc),
            charge_bright: lerp_hsla_rgba(self.charge_bright, target.charge_bright, tc),
            charge_soft: lerp_hsla_rgba(self.charge_soft, target.charge_soft, tc),
            ext: lerp_hsla_rgba(self.ext, target.ext, tc),
            ext_soft: lerp_hsla_rgba(self.ext_soft, target.ext_soft, tc),
            good_text: lerp_hsla_rgba(self.good_text, target.good_text, tc),
            warn_text: lerp_hsla_rgba(self.warn_text, target.warn_text, tc),
            crit_text: lerp_hsla_rgba(self.crit_text, target.crit_text, tc),
            charge_text: lerp_hsla_rgba(self.charge_text, target.charge_text, tc),
            ext_text: lerp_hsla_rgba(self.ext_text, target.ext_text, tc),
            ecg_stroke: lerp_hsla_rgba(self.ecg_stroke, target.ecg_stroke, tc),
            ecg_peak: lerp_hsla_rgba(self.ecg_peak, target.ecg_peak, tc),
            ecg_glow: lerp_hsla_rgba(self.ecg_glow, target.ecg_glow, tc),
            ecg_ink: lerp_hsla_rgba(self.ecg_ink, target.ecg_ink, tc),
            ecg_dot: lerp_hsla_rgba(self.ecg_dot, target.ecg_dot, tc),
        }
    }

    pub fn max_visual_diff(&self, other: &Self) -> f32 {
        let rgb_diff = |a: [f32; 3], b: [f32; 3]| -> f32 {
            ((a[0] - b[0]).abs() / 255.0)
                .max((a[1] - b[1]).abs() / 255.0)
                .max((a[2] - b[2]).abs() / 255.0)
        };
        (self.tone_blend - other.tone_blend)
            .abs()
            .max((self.ink_blend - other.ink_blend).abs())
            .max((self.tint_alpha - other.tint_alpha).abs())
            .max((self.complexity - other.complexity).abs())
            .max(rgb_diff(self.quad_tl, other.quad_tl))
            .max(rgb_diff(self.quad_tr, other.quad_tr))
            .max(rgb_diff(self.quad_bl, other.quad_bl))
            .max(rgb_diff(self.quad_br, other.quad_br))
            .max(rgb_diff(self.tint_rgb, other.tint_rgb))
            .max(max_rgba_diff(self.ink, other.ink))
            .max(max_rgba_diff(self.card, other.card))
            .max(max_rgba_diff(self.good_text, other.good_text))
    }

    pub fn primary_ink_rgb(&self) -> [u8; 3] {
        let c: Rgba = self.ink.into();
        [
            (c.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.b * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    }

    fn composited_quadrants_at_veil(&self, veil_alpha: f32) -> [[u8; 3]; 4] {
        let t_light = self.tone_blend.clamp(0.0, 1.0);
        let sat = lerp_f32(1.55, 1.72, t_light);
        let brt = self.brightness;
        let base_a = (lerp_f32(0.54, 0.44, t_light) + self.complexity * 0.12).min(0.68);
        let cross_a = base_a * 0.40;
        let top_glaze_a = lerp_f32(0.18, 0.46, t_light);
        let disp_a = lerp_f32(0.16, 0.26, t_light);
        let disp_rgb = [
            lerp_f32(100.0, 138.0, t_light),
            lerp_f32(178.0, 202.0, t_light),
            255.0,
        ];

        let rtl = refract_channel(self.quad_tl, sat, brt);
        let rtr = refract_channel(self.quad_tr, sat, brt);
        let rbl = refract_channel(self.quad_bl, sat, brt);
        let rbr = refract_channel(self.quad_br, sat, brt);
        let mid_diag2 = [
            (rbl[0] + rtr[0]) * 0.5,
            (rbl[1] + rtr[1]) * 0.5,
            (rbl[2] + rtr[2]) * 0.5,
        ];
        let mid_diag1 = [
            (rtl[0] + rbr[0]) * 0.5,
            (rtl[1] + rbr[1]) * 0.5,
            (rtl[2] + rbr[2]) * 0.5,
        ];

        let eval_corner =
            |raw_bg: [f32; 3], g1: [f32; 3], g2: [f32; 3], glaze: f32, disp: f32| -> [u8; 3] {
                std::array::from_fn(|i| {
                    // DirectComposition composites translucent quads over raw desktop pixel `raw_bg`
                    let c1 = raw_bg[i] * (1.0 - base_a) + g1[i] * base_a;
                    let c2 = c1 * (1.0 - cross_a) + g2[i] * cross_a;
                    let c3 = c2 * (1.0 - veil_alpha) + self.tint_rgb[i] * veil_alpha;
                    let c4 = c3 * (1.0 - glaze) + 255.0 * glaze;
                    let c5 = c4 * (1.0 - disp) + disp_rgb[i] * disp;
                    c5.round().clamp(0.0, 255.0) as u8
                })
            };

        [
            eval_corner(self.quad_tl, rtl, mid_diag2, top_glaze_a, 0.0),
            eval_corner(self.quad_tr, mid_diag1, rtr, top_glaze_a, 0.0),
            eval_corner(self.quad_bl, mid_diag1, rbl, 0.0, 0.0),
            eval_corner(self.quad_br, rbr, mid_diag2, 0.0, disp_a),
        ]
    }

    /// Actual composited corner RGBs of the 6-layer Liquid Glass surface over the 4 desktop quadrants.
    pub fn composited_quadrant_rgbs(&self) -> [[u8; 3]; 4] {
        self.composited_quadrants_at_veil(self.effective_veil())
    }

    /// Honest effective frost veil alpha actually painted in Layer 2.
    /// Keeps ultra-translucent Apple Liquid Glass (`0.20..0.46`) on harmonious desktops, and
    /// automatically raises frost veil ONLY when needed so every quadrant meets WCAG AA (`>= 4.5:1`)
    /// even on half-black/half-white split screens or manual Obsidian/Porcelain overrides!
    pub fn effective_veil(&self) -> f32 {
        let base_veil = (self.tint_alpha + 0.06 + self.complexity * 0.10).min(0.46);
        let ink_rgb = self.primary_ink_rgb();
        let passes = |v: f32| -> bool {
            self.composited_quadrants_at_veil(v)
                .into_iter()
                .all(|bg| wcag_contrast_ratio(ink_rgb, bg) >= 4.55)
        };
        if passes(base_veil) {
            return base_veil;
        }
        let mut lo = base_veil;
        let mut hi = 0.88_f32;
        for _ in 0..12 {
            let mid = (lo + hi) * 0.5;
            if passes(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    }

    /// Smoothly interpolated high-contrast NATIVE badge `(bg, fg)` (zero binary flip!).
    pub fn native_badge(&self) -> (Hsla, Hsla) {
        let bg = lerp_hsla_rgba(
            hex_alpha(0x0B422F, 0.88),
            hex_alpha(0xC6EADB, 0.92),
            self.ink_blend,
        );
        let fg = lerp_hsla_rgba(
            hex_alpha(0x9AFFCC, 1.0),
            hex_alpha(0x003D23, 1.0),
            self.ink_blend,
        );
        (bg, fg)
    }

    pub fn health_color(&self, tier: HealthTier) -> Hsla {
        match tier {
            HealthTier::Charge => self.charge,
            HealthTier::Crit => self.crit,
            HealthTier::Warn => self.warn,
            HealthTier::Ext => self.ext,
            HealthTier::Sleep => self.ink_subtle,
            HealthTier::Good => self.good,
        }
    }

    pub fn health_text_color(&self, tier: HealthTier) -> Hsla {
        match tier {
            HealthTier::Charge => self.charge_text,
            HealthTier::Crit => self.crit_text,
            HealthTier::Warn => self.warn_text,
            HealthTier::Ext => self.ext_text,
            HealthTier::Sleep => self.ink_subtle,
            HealthTier::Good => self.good_text,
        }
    }

    pub fn health_soft(&self, tier: HealthTier) -> Hsla {
        match tier {
            HealthTier::Charge => self.charge_soft,
            HealthTier::Crit => self.crit_soft,
            HealthTier::Warn => self.warn_soft,
            HealthTier::Ext => self.ext_soft,
            HealthTier::Sleep => self.well,
            HealthTier::Good => self.good_soft,
        }
    }

    pub fn tier_battery_color(&self, percent: u8) -> Hsla {
        let dark_c = hex_alpha(battery_tier_color_u32(percent, false), 1.0);
        let light_c = hex_alpha(battery_tier_color_u32(percent, true), 1.0);
        lerp_hsla_rgba(dark_c, light_c, self.ink_blend)
    }

    /// P2-08: Crisp elevation shadow strictly bounded inside the 10–12px outer window padding
    /// so shadows decay smoothly to alpha=0 with ZERO hard cut at the HWND rectangle edge!
    pub fn surface_shadow(&self, is_deck: bool) -> Vec<BoxShadow> {
        let t = self.tone_blend;
        let c1 = lerp_hsla_rgba(
            rgb_u8(0, 0, 0, 0.26),
            rgb_u8(16, 24, 40, if is_deck { 0.10 } else { 0.08 }),
            t,
        );
        let c2 = lerp_hsla_rgba(
            rgb_u8(0, 0, 0, if is_deck { 0.40 } else { 0.34 }),
            rgb_u8(16, 24, 40, if is_deck { 0.15 } else { 0.12 }),
            t,
        );
        vec![
            BoxShadow {
                color: c1,
                offset: point(px(0.0), px(1.5)),
                blur_radius: px(if is_deck { 4.5 } else { 3.5 }),
                spread_radius: px(-1.0),
                inset: false,
            },
            BoxShadow {
                color: c2,
                offset: point(px(0.0), px(if is_deck { 3.5 } else { 2.5 })),
                blur_radius: px(if is_deck { 7.5 } else { 6.0 }),
                spread_radius: px(-2.0),
                inset: false,
            },
        ]
    }
}

/// Paints the authentic 6-layer Apple Liquid Glass optical stack via D3D11 quads:
/// 1. Luminance-preserving chromatic-boosted (`saturate 1.55x–1.72x`) 4-quadrant translucent live refraction
/// 2. Adaptive crystalline frost veil (22%–52%, visibly glassy — NEVER 99% opaque matte plastic!)
/// 3. Upper curved liquid meniscus highlight + subtle bottom-right sapphire chromatic dispersion
/// 4. Optional interactive diagonal specular glint (`sheen_progress` in `0.0..1.0`)
/// 5. Dual Fresnel specular glass rim (delicate outer hairline + luminous 1px inner bevel)
pub fn paint_liquid_glass_surface(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    theme: &GlassTheme,
    ghost_blend: f32,
    sheen_progress: Option<f32>,
    window: &mut Window,
) {
    let corners = Corners::all(radius);
    let alpha_mul = lerp_f32(1.0, 0.62, ghost_blend.clamp(0.0, 1.0));
    let t_light = theme.tone_blend.clamp(0.0, 1.0);

    // Layer 1: Chromatic-boosted translucent 4-quadrant desktop refraction
    let sat = lerp_f32(1.55, 1.72, t_light);
    let brt = theme.brightness;
    let tl = refract_channel(theme.quad_tl, sat, brt);
    let tr = refract_channel(theme.quad_tr, sat, brt);
    let bl = refract_channel(theme.quad_bl, sat, brt);
    let br = refract_channel(theme.quad_br, sat, brt);

    // Genuine Apple Liquid Glass translucency (~0.46–0.66), letting live desktop light breathe softly!
    let base_alpha =
        (lerp_f32(0.54, 0.44, t_light) + theme.complexity * 0.12).min(0.68) * alpha_mul;

    window.paint_quad(quad(
        bounds,
        corners,
        linear_gradient(
            135.0,
            linear_color_stop(rgb_f32(tl, base_alpha), 0.0),
            linear_color_stop(rgb_f32(br, base_alpha), 1.0),
        ),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));

    window.paint_quad(quad(
        bounds,
        corners,
        linear_gradient(
            45.0,
            linear_color_stop(rgb_f32(bl, base_alpha * 0.40), 0.0),
            linear_color_stop(rgb_f32(tr, base_alpha * 0.40), 1.0),
        ),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));

    // Layer 2: Adaptive liquid frost veil
    let veil_alpha = theme.effective_veil() * alpha_mul;
    window.paint_quad(quad(
        bounds,
        corners,
        rgb_f32(theme.tint_rgb, veil_alpha),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));

    // Layer 3a: Curved upper liquid meniscus glaze (top 44% specular glass reflection)
    let top_glaze = rgb_u8(255, 255, 255, lerp_f32(0.18, 0.46, t_light) * alpha_mul);
    window.paint_quad(quad(
        bounds,
        corners,
        linear_gradient(
            180.0,
            linear_color_stop(top_glaze, 0.0),
            linear_color_stop(gpui::transparent_black(), 0.44),
        ),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));

    // Layer 3b: Subtle bottom-right cool sapphire chromatic lens dispersion
    let dispersion = lerp_hsla_rgba(
        rgb_u8(100, 178, 255, 0.16 * alpha_mul),
        rgb_u8(138, 202, 255, 0.26 * alpha_mul),
        t_light,
    );
    window.paint_quad(quad(
        bounds,
        corners,
        linear_gradient(
            325.0,
            linear_color_stop(dispersion, 0.0),
            linear_color_stop(gpui::transparent_black(), 0.46),
        ),
        Edges::all(px(0.0)),
        gpui::transparent_black(),
        BorderStyle::Solid,
    ));

    // Layer 4: Delicate bell-curved top-left crystal highlight (never fills window solid white!)
    let mut rim_boost = 0.0_f32;
    if let Some(p) = sheen_progress {
        let bell = (p.clamp(0.0, 1.0) * std::f32::consts::PI).sin();
        if bell > 0.01 {
            rim_boost = 0.14 * bell;
            let glint = rgb_u8(
                255,
                255,
                255,
                lerp_f32(0.09, 0.16, t_light) * bell * alpha_mul,
            );
            window.paint_quad(quad(
                bounds,
                corners,
                linear_gradient(
                    140.0,
                    linear_color_stop(glint, 0.0),
                    linear_color_stop(gpui::transparent_black(), 0.38),
                ),
                Edges::all(px(0.0)),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
        }
    }

    // Layer 5a: Delicate outer contrast hairline
    let edge_contrast = lerp_hsla_rgba(
        rgb_u8(255, 255, 255, 0.24 * alpha_mul),
        rgb_u8(24, 34, 56, 0.14 * alpha_mul),
        t_light,
    );
    window.paint_quad(quad(
        bounds,
        corners,
        gpui::transparent_black(),
        Edges::all(px(1.0)),
        edge_contrast,
        BorderStyle::Solid,
    ));

    // Layer 5b: Luminous recessed 1px inner Fresnel specular bevel
    let inset = px(1.0);
    if bounds.size.width > inset * 4.0 && bounds.size.height > inset * 4.0 {
        let inner = Bounds {
            origin: point(bounds.origin.x + inset, bounds.origin.y + inset),
            size: gpui::size(
                bounds.size.width - inset * 2.0,
                bounds.size.height - inset * 2.0,
            ),
        };
        let inner_r = px((f32::from(radius) - 1.0).max(2.0));
        window.paint_quad(quad(
            inner,
            Corners::all(inner_r),
            gpui::transparent_black(),
            Edges::all(px(1.0)),
            theme
                .rim_outer_tl
                .opacity((alpha_mul * (0.86 + rim_boost)).min(1.0)),
            BorderStyle::Solid,
        ));
    }
}
