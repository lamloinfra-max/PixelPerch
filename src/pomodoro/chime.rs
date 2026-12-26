//! Synthesized Pomodoro completion chime with temporary per-app music ducking
//! so the alert is clearly heard over playing media.

use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_SYNC};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION;
use windows::core::PCWSTR;

use crate::controls::audio::Audio;
use crate::net;

#[derive(Clone, Debug)]
struct SessionEntry {
    id: usize,
    key: String,
    level: f32,
    muted: bool,
    active: bool,
}

const SAMPLE_RATE: u32 = 22_050;
const DUCK_FACTOR: f32 = 0.25;
const DUCK_MAX_LEVEL: f32 = 0.15;
const DUCK_MIN_LEVEL: f32 = 0.05;
const RESTORE_EPS: f32 = 0.02;

static CHIME_LOCK: Mutex<()> = Mutex::new(());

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

fn play_with(
    self_exe: Option<&str>,
    mut sessions: impl FnMut() -> Vec<SessionEntry>,
    mut set_volume: impl FnMut(usize, f32) -> bool,
    mut sleep: impl FnMut(Duration),
    mut play_sound: impl FnMut(),
) {
    // Serialize chimes so a second chime never captures the first chime's ducked level as "original".
    let _guard = CHIME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut ducked: Vec<(usize, f32, f32)> = Vec::new();
    for s in sessions() {
        let is_self = self_exe.is_some_and(|me| s.key.eq_ignore_ascii_case(me));
        if !is_self && s.active && !s.muted && s.level > DUCK_MIN_LEVEL {
            let target = duck_level(s.level);
            if set_volume(s.id, target) {
                ducked.push((s.id, target, s.level));
            }
        }
    }
    if !ducked.is_empty() {
        sleep(Duration::from_millis(90));
    }

    play_sound();

    if !ducked.is_empty() {
        sleep(Duration::from_millis(120));
        let current = sessions();
        for (id, target, orig) in ducked {
            // Only restore if the user did not change or mute this session's volume during the chime.
            let unchanged = current
                .iter()
                .find(|s| s.id == id)
                .is_some_and(|s| !s.muted && (s.level - target).abs() <= RESTORE_EPS);
            if unchanged {
                let _ = set_volume(id, orig);
            }
        }
    }
}

/// Temporarily ducks active non-PixelPerch audio sessions, plays the chime,
/// and restores their previous volumes if the user hasn't changed them.
pub fn play(focus_ended: bool) {
    net::spawn("pomodoro-chime", move || {
        let audio = Audio::new().ok();
        let handles = audio.as_ref().map(Audio::session_handles).unwrap_or_default();
        let self_exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned());
        let wav = build_chime_wav(focus_ended);
        play_with(
            self_exe.as_deref(),
            || {
                handles
                    .iter()
                    .enumerate()
                    .filter_map(|(id, h)| {
                        let (level, muted) = h.current()?;
                        Some(SessionEntry { id, key: h.key.clone(), level, muted, active: h.active })
                    })
                    .collect()
            },
            |id, v| handles.get(id).is_some_and(|h| h.set_volume(v).is_ok()),
            std::thread::sleep,
            || {
                let played = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC) }.as_bool();
                if !played {
                    unsafe {
                        let _ = MessageBeep(MB_ICONINFORMATION);
                    }
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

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

    #[test]
    fn restore_skips_apps_whose_volume_changed_during_chime() {
        let state = Rc::new(RefCell::new(vec![
            SessionEntry { id: 0, key: "spotify.exe".into(), level: 0.80, muted: false, active: true },
            SessionEntry { id: 1, key: "browser.exe".into(), level: 0.40, muted: false, active: true },
        ]));

        let s1 = Rc::clone(&state);
        let s2 = Rc::clone(&state);
        let s3 = Rc::clone(&state);
        play_with(
            None,
            move || s1.borrow().clone(),
            move |id, v| {
                if let Some(s) = s2.borrow_mut().iter_mut().find(|s| s.id == id) {
                    s.level = v;
                }
                true
            },
            |_| {},
            move || {
                // User raises Spotify's volume manually while the chime plays.
                s3.borrow_mut()[0].level = 0.55;
            },
        );

        let final_state = state.borrow();
        assert!((final_state[0].level - 0.55).abs() < 1e-6, "user change must not be overwritten");
        assert!((final_state[1].level - 0.40).abs() < 1e-6, "unchanged session should be restored");
    }

    #[test]
    fn two_overlapping_chimes_restore_original_volume() {
        use std::sync::{Arc, mpsc};
        let state = Arc::new(Mutex::new(vec![SessionEntry {
            id: 0,
            key: "spotify.exe".into(),
            level: 0.80,
            muted: false,
            active: true,
        }]));
        let (started_tx, started_rx) = mpsc::channel();

        let run = |s: Arc<Mutex<Vec<SessionEntry>>>, notify: Option<mpsc::Sender<()>>| {
            let s1 = Arc::clone(&s);
            let s2 = Arc::clone(&s);
            play_with(
                None,
                move || s1.lock().unwrap().clone(),
                move |id, v| {
                    if let Some(entry) = s2.lock().unwrap().iter_mut().find(|e| e.id == id) {
                        entry.level = v;
                    }
                    true
                },
                |_| {},
                move || {
                    if let Some(tx) = &notify {
                        let _ = tx.send(());
                    }
                    std::thread::sleep(Duration::from_millis(40));
                },
            );
        };

        let s_t1 = Arc::clone(&state);
        let t1 = std::thread::spawn(move || run(s_t1, Some(started_tx)));
        started_rx.recv().unwrap();

        let s_t2 = Arc::clone(&state);
        let t2 = std::thread::spawn(move || run(s_t2, None));

        t1.join().unwrap();
        t2.join().unwrap();
        let final_level = state.lock().unwrap()[0].level;
        assert!((final_level - 0.80).abs() < 1e-6, "expected 0.80, got {final_level}");
    }

    #[test]
    fn separate_sessions_of_same_app_restore_their_own_volumes() {
        let state = Rc::new(RefCell::new(vec![
            SessionEntry { id: 0, key: "chrome.exe".into(), level: 0.80, muted: false, active: true },
            SessionEntry { id: 1, key: "chrome.exe".into(), level: 0.20, muted: false, active: true },
        ]));

        let s1 = Rc::clone(&state);
        let s2 = Rc::clone(&state);
        play_with(
            None,
            move || s1.borrow().clone(),
            move |id, v| {
                if let Some(s) = s2.borrow_mut().iter_mut().find(|s| s.id == id) {
                    s.level = v;
                }
                true
            },
            |_| {},
            || {},
        );

        let final_state = state.borrow();
        assert!((final_state[0].level - 0.80).abs() < 1e-6, "session 0 must restore to 0.80");
        assert!((final_state[1].level - 0.20).abs() < 1e-6, "session 1 must restore to 0.20, not 0.80");
    }
}
