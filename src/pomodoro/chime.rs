//! Synthesized Pomodoro completion chime with temporary per-app music ducking
//! so the alert is clearly heard over playing media.

use std::time::Duration;

use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_SYNC};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION;
use windows::core::PCWSTR;

use crate::controls::audio::Audio;
use crate::net;

const SAMPLE_RATE: u32 = 22_050;
const DUCK_FACTOR: f32 = 0.25;
const DUCK_MAX_LEVEL: f32 = 0.15;
const DUCK_MIN_LEVEL: f32 = 0.05;

/// Synthesizes a 16-bit mono PCM WAV chime in memory (ascending when Focus
/// finishes, gentle descending when Break finishes).
pub fn build_chime_wav(focus_ended: bool) -> Vec<u8> {
    let notes: &[(f32, f32)] = if focus_ended {
        &[(523.25, 0.0), (659.25, 0.18), (783.99, 0.36)]
    } else {
        &[(783.99, 0.0), (659.25, 0.20)]
    };
    let total_sec = if focus_ended { 0.90 } else { 0.70 };
    let total_samples = (SAMPLE_RATE as f32 * total_sec) as usize;
    let data_bytes = (total_samples * 2) as u32;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..total_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let mut sum = 0.0f32;
        for &(freq, start) in notes {
            let dt = t - start;
            if dt >= 0.0 {
                let attack = (dt / 0.012).min(1.0);
                let decay = (-dt * 5.2).exp();
                // Fundamental + soft 2nd harmonic for a bell-like chime.
                let tone = (std::f32::consts::TAU * freq * dt).sin() + 0.25 * (std::f32::consts::TAU * freq * 2.0 * dt).sin();
                sum += tone * attack * decay * 0.35;
            }
        }
        let s = (sum.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

fn duck_level(current: f32) -> f32 {
    (current * DUCK_FACTOR).min(DUCK_MAX_LEVEL)
}

/// Temporarily ducks active non-PixelPerch audio sessions, plays the chime,
/// and restores their previous volumes.
pub fn play(focus_ended: bool) {
    net::spawn("pomodoro-chime", move || {
        let audio = Audio::new().ok();
        let self_exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned());
        let mut ducked: Vec<(String, f32)> = Vec::new();

        if let Some(a) = &audio {
            for app in a.apps() {
                let is_self = self_exe.as_ref().is_some_and(|me| app.key.eq_ignore_ascii_case(me));
                if !is_self && app.active && !app.muted && app.level > DUCK_MIN_LEVEL {
                    let target = duck_level(app.level);
                    if a.set_app_volume(&app.key, target).is_ok() {
                        ducked.push((app.key, app.level));
                    }
                }
            }
            if !ducked.is_empty() {
                std::thread::sleep(Duration::from_millis(90));
            }
        }

        let wav = build_chime_wav(focus_ended);
        let played = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC) }.as_bool();
        if !played {
            unsafe {
                let _ = MessageBeep(MB_ICONINFORMATION);
            }
        }

        if let Some(a) = &audio && !ducked.is_empty() {
            std::thread::sleep(Duration::from_millis(120));
            for (key, orig) in ducked {
                let _ = a.set_app_volume(&key, orig);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_wav_has_valid_riff_header_and_nonzero_audio() {
        let wav = build_chime_wav(true);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert!(wav.len() > 44);
        assert!(wav[44..].iter().any(|&b| b != 0));
    }

    #[test]
    fn duck_level_lowers_loud_apps_without_muting() {
        assert!((duck_level(0.80) - 0.15).abs() < 1e-6);
        assert!((duck_level(0.40) - 0.10).abs() < 1e-6);
    }
}
