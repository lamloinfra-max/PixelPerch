//! Pure Pomodoro state machine and lightweight background sleeper.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::widgets::timer::now_ms;

const MINUTE_MS: u64 = 60_000;
const LOOK_MS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Focus,
    ShortBreak,
    LongBreak,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Focus => k!("Focus"),
            Phase::ShortBreak => k!("Short break"),
            Phase::LongBreak => k!("Long break"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RunState {
    #[default]
    Idle,
    Running { end: u64 },
    Paused { left: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Durations {
    pub focus: u32,
    pub short_break: u32,
    pub long_break: u32,
    pub cycles: u8,
}

impl Default for Durations {
    fn default() -> Self {
        Self { focus: 25, short_break: 5, long_break: 15, cycles: 4 }
    }
}

impl Durations {
    pub fn sanitized(self) -> Self {
        Self {
            focus: self.focus.clamp(1, 120),
            short_break: self.short_break.clamp(1, 60),
            long_break: self.long_break.clamp(1, 60),
            cycles: self.cycles.clamp(1, 8),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub focus: u32,
    pub short_break: u32,
    pub long_break: u32,
}

pub const PRESET_CLASSIC: Preset = Preset { focus: 25, short_break: 5, long_break: 15 };
pub const PRESET_DEEP: Preset = Preset { focus: 50, short_break: 10, long_break: 20 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletedSession {
    pub finished_phase: Phase,
    pub finished_minutes: u32,
    pub next_phase: Phase,
    pub next_minutes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pomodoro {
    pub phase: Phase,
    pub state: RunState,
    pub completed_in_cycle: u8,
    pub durations: Durations,
    pub run: u64,
    pub auto_start: bool,
}

impl Default for Pomodoro {
    fn default() -> Self {
        Self::new(Durations::default(), false)
    }
}

impl Pomodoro {
    pub fn new(durations: Durations, auto_start: bool) -> Self {
        Self {
            phase: Phase::Focus,
            state: RunState::Idle,
            completed_in_cycle: 0,
            durations: durations.sanitized(),
            run: 0,
            auto_start,
        }
    }

    pub fn phase_minutes(self, phase: Phase) -> u32 {
        match phase {
            Phase::Focus => self.durations.focus,
            Phase::ShortBreak => self.durations.short_break,
            Phase::LongBreak => self.durations.long_break,
        }
    }

    pub fn duration_ms(self) -> u64 {
        u64::from(self.phase_minutes(self.phase)) * MINUTE_MS
    }

    pub fn left(self, now: u64) -> u64 {
        match self.state {
            RunState::Idle => self.duration_ms(),
            RunState::Running { end } => end.saturating_sub(now),
            RunState::Paused { left } => left,
        }
    }

    pub fn fraction(self, now: u64) -> f32 {
        let total = self.duration_ms().max(1);
        (self.left(now) as f32 / total as f32).clamp(0.0, 1.0)
    }

    pub fn is_running(self) -> bool {
        matches!(self.state, RunState::Running { .. })
    }

    pub fn is_active(self) -> bool {
        matches!(self.state, RunState::Running { .. } | RunState::Paused { .. })
    }

    pub fn start_or_pause(self, now: u64) -> Self {
        match self.state {
            RunState::Idle => Self { state: RunState::Running { end: now + self.duration_ms() }, run: self.run + 1, ..self },
            RunState::Running { end } => Self { state: RunState::Paused { left: end.saturating_sub(now) }, run: self.run + 1, ..self },
            RunState::Paused { left } => Self { state: RunState::Running { end: now + left }, run: self.run + 1, ..self },
        }
    }

    pub fn reset(self) -> Self {
        Self { state: RunState::Idle, run: self.run + 1, ..self }
    }

    pub fn skip(self) -> Self {
        let (phase, completed_in_cycle) = match self.phase {
            Phase::Focus => (Phase::ShortBreak, self.completed_in_cycle),
            Phase::ShortBreak => (Phase::Focus, self.completed_in_cycle),
            Phase::LongBreak => (Phase::Focus, 0),
        };
        Self { phase, state: RunState::Idle, completed_in_cycle, run: self.run + 1, ..self }
    }

    pub fn apply_preset(self, preset: Preset) -> Self {
        let durations = Durations {
            focus: preset.focus,
            short_break: preset.short_break,
            long_break: preset.long_break,
            cycles: self.durations.cycles,
        }
        .sanitized();
        Self { durations, state: RunState::Idle, run: self.run + 1, ..self }
    }

    pub fn ended(self, run: u64, now: u64) -> Option<(Self, CompletedSession)> {
        if run != self.run || !self.is_running() {
            return None;
        }
        let finished_phase = self.phase;
        let finished_minutes = self.phase_minutes(finished_phase);
        let (next_phase, completed_in_cycle) = match finished_phase {
            Phase::Focus => {
                let done = self.completed_in_cycle.saturating_add(1);
                if done >= self.durations.cycles {
                    (Phase::LongBreak, done)
                } else {
                    (Phase::ShortBreak, done)
                }
            }
            Phase::ShortBreak => (Phase::Focus, self.completed_in_cycle),
            Phase::LongBreak => (Phase::Focus, 0),
        };
        let next_minutes = self.phase_minutes(next_phase);
        let next_ms = u64::from(next_minutes) * MINUTE_MS;
        let state = if self.auto_start { RunState::Running { end: now + next_ms } } else { RunState::Idle };
        let next = Self { phase: next_phase, state, completed_in_cycle, run: self.run + 1, ..self };
        Some((next, CompletedSession { finished_phase, finished_minutes, next_phase, next_minutes }))
    }
}

/// Cancellable background sleeper for a running Pomodoro timer.
/// Starting a new wait, pausing, or dropping wakes and ends any prior sleeper.
#[derive(Default)]
pub struct Sleeper {
    gate: Arc<(Mutex<u64>, Condvar)>,
}

impl Sleeper {
    pub fn cancel(&self) {
        let (lock, cvar) = &*self.gate;
        let mut generation = lock.lock().unwrap_or_else(|e| e.into_inner());
        *generation = generation.wrapping_add(1);
        cvar.notify_all();
    }

    pub fn sync(&self, p: Pomodoro, tx: EventSender) {
        let (lock, cvar) = &*self.gate;
        let my_gen = {
            let mut generation = lock.lock().unwrap_or_else(|e| e.into_inner());
            *generation = generation.wrapping_add(1);
            cvar.notify_all();
            *generation
        };
        let RunState::Running { end } = p.state else { return };
        let gate = Arc::clone(&self.gate);
        net::spawn("pomodoro", move || {
            let (lock, cvar) = &*gate;
            loop {
                let left = end.saturating_sub(now_ms());
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                if *guard != my_gen {
                    return;
                }
                if left == 0 {
                    drop(guard);
                    tx.send(AppEvent::PomodoroEnded(p.run));
                    return;
                }
                let (guard, _) = cvar.wait_timeout(guard, Duration::from_millis(left.min(LOOK_MS))).unwrap_or_else(|e| e.into_inner());
                if *guard != my_gen {
                    return;
                }
            }
        });
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_four_cycle_sequence_reaches_long_break_and_resets() {
        let mut p = Pomodoro::new(Durations::default(), false);
        for cycle in 1..=3 {
            p = p.start_or_pause(0);
            let (next, done) = p.ended(p.run, 25 * MINUTE_MS).unwrap();
            assert_eq!(done.finished_phase, Phase::Focus);
            assert_eq!(next.phase, Phase::ShortBreak);
            assert_eq!(next.completed_in_cycle, cycle);
            assert_eq!(next.state, RunState::Idle);

            p = next.start_or_pause(0);
            let (next, _) = p.ended(p.run, 5 * MINUTE_MS).unwrap();
            assert_eq!(next.phase, Phase::Focus);
            p = next;
        }
        // 4th focus -> LongBreak
        p = p.start_or_pause(0);
        let (next, done) = p.ended(p.run, 25 * MINUTE_MS).unwrap();
        assert_eq!(done.next_phase, Phase::LongBreak);
        assert_eq!(next.completed_in_cycle, 4);

        // LongBreak ends -> Focus with cycle counter reset to 0
        p = next.start_or_pause(0);
        let (next, _) = p.ended(p.run, 15 * MINUTE_MS).unwrap();
        assert_eq!(next.phase, Phase::Focus);
        assert_eq!(next.completed_in_cycle, 0);
    }

    #[test]
    fn auto_start_starts_next_phase_and_stale_run_is_ignored() {
        let mut p = Pomodoro::new(Durations::default(), true).start_or_pause(1_000);
        let stale_run = p.run;
        p = p.start_or_pause(61_000); // pause
        assert_eq!(p.left(900_000), 25 * MINUTE_MS - 60_000);
        assert!(p.ended(stale_run, 900_000).is_none());

        p = p.start_or_pause(900_000); // resume
        let (next, _) = p.ended(p.run, 2_400_000).unwrap();
        assert!(next.is_running());
        assert_eq!(next.phase, Phase::ShortBreak);
    }

    #[test]
    fn skip_and_preset_do_not_count_as_completed_focus() {
        let p = Pomodoro::default().skip();
        assert_eq!(p.phase, Phase::ShortBreak);
        assert_eq!(p.completed_in_cycle, 0);
        assert_eq!(p.state, RunState::Idle);

        let p2 = p.apply_preset(PRESET_DEEP);
        assert_eq!(p2.durations.focus, 50);
        assert_eq!(p2.durations.short_break, 10);
    }

    #[test]
    fn sleeper_cancel_stops_previous_waiter_without_sending_event() {
        use windows::Win32::Foundation::HWND;
        let (tx, rx) = EventSender::new(HWND::default());
        let sleeper = Sleeper::default();
        let running = Pomodoro::new(Durations::default(), false).start_or_pause(now_ms());
        sleeper.sync(running, tx.clone());
        let paused = running.start_or_pause(now_ms());
        sleeper.sync(paused, tx);
        // Generation bumped twice (once for start, once for pause); no stale end event fires.
        assert_eq!(*sleeper.gate.0.lock().unwrap(), 2);
        assert!(rx.try_recv().is_err());
    }
}
