pub mod device;
pub mod image;
pub mod island;
pub mod lost;
pub mod shoulder;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

use crate::config::Rgba;

/// Tint opacity for glass when Windows draws no blur behind it.
const GLASS_NO_BLUR_ALPHA: u8 = 0xAC;

/// Windows' "Transparency effects" switch (Settings > Personalisation >
/// Colours). When it is off, Windows draws every blur as a flat colour.
pub fn transparency_enabled() -> bool {
    let mut v = 1u32;
    let mut len = size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut len),
        )
    };
    r.is_err() || v != 0
}

/// Whether Windows blurs what is behind a window of ours. It takes the
/// transparency effects and Windows 11, which draws that blur; Windows 10
/// draws none, whatever its settings say.
pub fn blur_behind() -> bool {
    blur_behind_on(transparency_enabled(), crate::winver::build())
}

fn blur_behind_on(transparency: bool, build: u32) -> bool {
    transparency && build >= crate::winver::WINDOWS_11
}

/// The glass tint to use. With Windows' transparency effects off there is no
/// blur behind it, nor on Windows 10, so the tint gets denser to keep text
/// readable, unless the user chose how dense it is.
pub fn glass_tint(tint: Rgba, as_is: bool) -> Rgba {
    if as_is { tint } else { Rgba(tint.0, tint.1, tint.2, tint.3.max(GLASS_NO_BLUR_ALPHA)) }
}

/// Maximum saturation and brightness for the music-tinted surface so white
/// text and the accent bar always keep high contrast.
const SURFACE_MAX_S: f32 = 0.42;
const SURFACE_VALUE: f32 = 0.18;
/// Minimum perceived lightness (0..=255) for the music accent on a dark surface.
const ACCENT_LIGHT: f32 = 150.0;

fn hsv_rgba(h: f32, s: f32, v: f32, a: u8) -> Rgba {
    let (r, g, b) = image::hsv_to_rgb(h, s, v);
    let to8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba(to8(r), to8(g), to8(b), a)
}

fn lightness(c: Rgba) -> f32 {
    0.299 * f32::from(c.0) + 0.587 * f32::from(c.1) + 0.114 * f32::from(c.2)
}

/// The island's surface tint while music plays: dark and low-saturation in
/// the music's hue, keeping `base`'s opacity.
pub fn music_tint(base: Rgba, music: Rgba) -> Rgba {
    let (h, s, _) = image::rgb_to_hsv(f32::from(music.0) / 255.0, f32::from(music.1) / 255.0, f32::from(music.2) / 255.0);
    hsv_rgba(h, s.min(SURFACE_MAX_S), SURFACE_VALUE, base.3)
}

/// A readable accent derived from the music's dominant cover colour.
pub fn music_accent(music: Rgba) -> Rgba {
    let (h, s, v) = image::rgb_to_hsv(f32::from(music.0) / 255.0, f32::from(music.1) / 255.0, f32::from(music.2) / 255.0);
    if s < 0.05 {
        return Rgba(0xE4, 0xE4, 0xEA, 0xFF);
    }
    let start_s = s.clamp(0.45, 0.85);
    let val = v.max(0.92);
    (0..)
        .map(|i| hsv_rgba(h, (start_s - 0.05 * i as f32).max(0.0), val, 0xFF))
        .find(|c| lightness(*c) >= ACCENT_LIGHT)
        .unwrap_or(Rgba(0xFF, 0xFF, 0xFF, 0xFF))
}

/// Adapts `theme` to the playing music's cover colour: dark, low-saturation
/// surface (`tint`), bright contrasting `accent`, and light text.
pub fn music_theme(theme: crate::config::Theme, music: Rgba) -> crate::config::Theme {
    let dark = crate::config::Theme::default();
    crate::config::Theme {
        tint: music_tint(theme.tint, music),
        accent: music_accent(music),
        text: dark.text,
        subtext: dark.subtext,
        ..theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_11_blurs_and_only_with_transparency_on() {
        assert!(blur_behind_on(true, 22000) && blur_behind_on(true, 26100));
        assert!(!blur_behind_on(true, 19044), "Windows 10 draws no blur behind a window of ours, whatever its settings say");
        assert!(!blur_behind_on(false, 22631));
    }

    #[test]
    fn music_leans_the_tint_towards_its_colour_and_keeps_the_glass() {
        let base = Rgba(0x10, 0x10, 0x10, 0x99);
        let red = Rgba(0xF0, 0x20, 0x20, 0xFF);
        let t = music_tint(base, red);
        assert_eq!(t.3, base.3, "as see-through as before");
        assert!(t.0 > base.0 && t.0 < red.0 && t.1 > base.1 && t.1 < red.1 && t.2 > base.2 && t.2 < red.2, "{t:?}");
        // Red stays the strongest.
        assert!(t.0 > t.1 && t.0 > t.2);
        // White music (no picture) gives a dark grey, never bright white.
        let w = music_tint(base, Rgba(0xFF, 0xFF, 0xFF, 0xFF));
        assert!(w.0 < 0x40 && w.0 == w.1 && w.1 == w.2, "{w:?}");
    }

    #[test]
    fn music_surface_stays_dark_and_accent_stays_bright_for_every_hue() {
        let base = Rgba(0x1C, 0x1C, 0x1E, 0xB8);
        for h in (0..360).step_by(15) {
            let cover = hsv_rgba(h as f32, 1.0, 1.0, 0xFF);
            let surf = music_tint(base, cover);
            let acc = music_accent(cover);
            assert!(lightness(surf) < 55.0, "hue {h} surface too bright: {surf:?}");
            assert!(lightness(acc) >= ACCENT_LIGHT, "hue {h} accent too dark: {acc:?}");
        }
    }

    #[test]
    fn tint_gets_denser_without_blur() {
        let t = Rgba(0x1C, 0x1C, 0x1E, 0x99);
        assert_eq!(glass_tint(t, true), t);
        assert_eq!(glass_tint(t, false), Rgba(0x1C, 0x1C, 0x1E, GLASS_NO_BLUR_ALPHA));
        assert_eq!(glass_tint(Rgba(1, 2, 3, 0xFF), false).3, 0xFF);
    }
}
pub mod picture;
