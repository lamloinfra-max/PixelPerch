//! Next prayer calculation, countdown formatting, and background reminders.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::System::SystemInformation::GetLocalTime;

use super::News;
use super::api::DaySchedule;
use crate::calendar::dates::Day;
use crate::calendar::remind::now as now_abs_min;
use crate::calendar::words::DAY_MIN;
use crate::events::{AppEvent, EventSender};

const LOOK: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrayerKind {
    Imsak,
    Subuh,
    Terbit,
    Dzuhur,
    Ashar,
    Maghrib,
    Isya,
}

impl PrayerKind {
    pub const ALL: [PrayerKind; 7] = [
        PrayerKind::Imsak,
        PrayerKind::Subuh,
        PrayerKind::Terbit,
        PrayerKind::Dzuhur,
        PrayerKind::Ashar,
        PrayerKind::Maghrib,
        PrayerKind::Isya,
    ];

    pub fn is_obligatory(self) -> bool {
        matches!(self, PrayerKind::Subuh | PrayerKind::Dzuhur | PrayerKind::Ashar | PrayerKind::Maghrib | PrayerKind::Isya)
    }

    pub fn label(self) -> &'static str {
        match self {
            PrayerKind::Imsak => k!("Imsak"),
            PrayerKind::Subuh => k!("Subuh"),
            PrayerKind::Terbit => k!("Terbit"),
            PrayerKind::Dzuhur => k!("Dzuhur"),
            PrayerKind::Ashar => k!("Ashar"),
            PrayerKind::Maghrib => k!("Maghrib"),
            PrayerKind::Isya => k!("Isya"),
        }
    }

    pub fn time_in(self, d: &DaySchedule) -> u16 {
        match self {
            PrayerKind::Imsak => d.imsak,
            PrayerKind::Subuh => d.subuh,
            PrayerKind::Terbit => d.terbit,
            PrayerKind::Dzuhur => d.dzuhur,
            PrayerKind::Ashar => d.ashar,
            PrayerKind::Maghrib => d.maghrib,
            PrayerKind::Isya => d.isya,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NextPrayer {
    pub kind: PrayerKind,
    pub at_min: u16,
    pub remaining_sec: u32,
    pub tomorrow: bool,
}

pub fn now_seconds_today() -> u32 {
    let t = unsafe { GetLocalTime() };
    u32::from(t.wHour) * 3600 + u32::from(t.wMinute) * 60 + u32::from(t.wSecond)
}

pub fn next_prayer(today: &DaySchedule, tomorrow: Option<&DaySchedule>, now_sec: u32) -> Option<NextPrayer> {
    for kind in PrayerKind::ALL {
        if !kind.is_obligatory() {
            continue;
        }
        let at_min = kind.time_in(today);
        let at_sec = u32::from(at_min) * 60;
        if at_sec > now_sec {
            return Some(NextPrayer { kind, at_min, remaining_sec: at_sec - now_sec, tomorrow: false });
        }
    }
    let next_subuh = tomorrow.map(|d| d.subuh).unwrap_or(today.subuh);
    let remaining_sec = (86_400u32.saturating_sub(now_sec)) + u32::from(next_subuh) * 60;
    Some(NextPrayer { kind: PrayerKind::Subuh, at_min: next_subuh, remaining_sec, tomorrow: true })
}

pub fn format_countdown(sec: u32) -> String {
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrayerAlert {
    pub kind: PrayerKind,
    pub before_min: u16,
    pub at_min: u16,
}

#[derive(Default)]
pub struct ReminderTracker {
    fired: Vec<(Day, PrayerKind, bool)>,
}

impl ReminderTracker {
    pub fn has_fired(&self, today: Day, kind: PrayerKind, before: bool) -> bool {
        self.fired.contains(&(today, kind, before))
    }

    pub fn take_due(&mut self, today: Day, schedule: &DaySchedule, now_min: u16, remind_before_min: u16) -> Vec<PrayerAlert> {
        self.fired.retain(|(d, _, _)| *d == today);
        let mut out = Vec::new();
        for kind in PrayerKind::ALL {
            if !kind.is_obligatory() {
                continue;
            }
            let at_min = kind.time_in(schedule);
            if remind_before_min > 0 && at_min >= remind_before_min {
                let target = at_min - remind_before_min;
                if now_min >= target && now_min <= target + 1 && !self.fired.contains(&(today, kind, true)) {
                    self.fired.push((today, kind, true));
                    out.push(PrayerAlert { kind, before_min: remind_before_min, at_min });
                }
            }
            if now_min >= at_min && now_min <= at_min + 1 && !self.fired.contains(&(today, kind, false)) {
                self.fired.push((today, kind, false));
                out.push(PrayerAlert { kind, before_min: 0, at_min });
            }
        }
        out
    }
}

pub fn next_alert_at(
    today: Day,
    today_sched: &DaySchedule,
    tomorrow_sched: Option<&DaySchedule>,
    now_min: u16,
    remind_before_min: u16,
    tracker: &ReminderTracker,
) -> i64 {
    let mut best: Option<i64> = None;
    let mut consider = |abs_min: i64| {
        best = Some(match best {
            Some(cur) => cur.min(abs_min),
            None => abs_min,
        });
    };
    let today_base = today.number() * DAY_MIN;
    for kind in PrayerKind::ALL {
        if !kind.is_obligatory() {
            continue;
        }
        let at_min = kind.time_in(today_sched);
        if remind_before_min > 0 && at_min >= remind_before_min {
            let target = at_min - remind_before_min;
            if !tracker.has_fired(today, kind, true) && target + 1 >= now_min {
                consider(today_base + i64::from(target));
            }
        }
        if !tracker.has_fired(today, kind, false) && at_min + 1 >= now_min {
            consider(today_base + i64::from(at_min));
        }
    }
    if let Some(at) = best {
        return at;
    }
    let tomorrow = Day::from_number(today.number() + 1);
    let tomorrow_base = tomorrow.number() * DAY_MIN;
    if let Some(ts) = tomorrow_sched {
        let min = if remind_before_min > 0 && ts.subuh >= remind_before_min {
            ts.subuh - remind_before_min
        } else {
            ts.subuh
        };
        tomorrow_base + i64::from(min)
    } else {
        tomorrow_base + 1
    }
}

#[derive(Default)]
pub struct Waiter {
    counter: Arc<AtomicU64>,
    target: Option<i64>,
    running: bool,
}

impl Waiter {
    fn arm(&mut self, target: Option<i64>, spawn: impl FnOnce(Arc<AtomicU64>, u64) -> std::io::Result<()>) {
        let run_id = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        match spawn(Arc::clone(&self.counter), run_id) {
            Ok(()) => {
                self.running = true;
                self.target = target;
            }
            Err(e) => {
                crate::log::debug(&format!("prayer waiter spawn failed: {e}"));
                self.running = false;
                self.target = None;
            }
        }
    }

    pub fn schedule_at(&mut self, at_min: i64, tx: &EventSender) {
        if self.running && self.target == Some(at_min) {
            return;
        }
        let tx = tx.clone();
        self.arm(Some(at_min), move |counter, run_id| {
            std::thread::Builder::new().name("prayer-remind".into()).spawn(move || {
                while counter.load(Ordering::SeqCst) == run_id {
                    if at_min - now_abs_min() <= 0 {
                        tx.send(AppEvent::Prayer(News::Tick));
                        return;
                    }
                    let t = unsafe { GetLocalTime() };
                    let to_min = Duration::from_millis(crate::taskbar::clock::ms_to_next_minute(t.wSecond, t.wMilliseconds).into());
                    std::thread::sleep(to_min.min(LOOK));
                }
            })?;
            Ok(())
        });
    }

    pub fn schedule_retry(&mut self, after: Duration, tx: &EventSender) {
        let tx = tx.clone();
        self.arm(None, move |counter, run_id| {
            std::thread::Builder::new().name("prayer-remind".into()).spawn(move || {
                let mut left = after;
                while counter.load(Ordering::SeqCst) == run_id {
                    if left.is_zero() {
                        tx.send(AppEvent::Prayer(News::Tick));
                        return;
                    }
                    let step = left.min(LOOK);
                    std::thread::sleep(step);
                    left = left.saturating_sub(step);
                }
            })?;
            Ok(())
        });
    }

    pub fn stop(&mut self) {
        if self.running {
            self.counter.fetch_add(1, Ordering::SeqCst);
            self.running = false;
            self.target = None;
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_day() -> DaySchedule {
        DaySchedule {
            date: "2026-12-26".into(),
            imsak: 4 * 60 + 5,
            subuh: 4 * 60 + 15,
            terbit: 5 * 60 + 34,
            dzuhur: 11 * 60 + 55,
            ashar: 15 * 60 + 20,
            maghrib: 18 * 60 + 8,
            isya: 19 * 60 + 23,
        }
    }

    #[test]
    fn next_prayer_picks_upcoming_and_wraps_to_tomorrow() {
        let s = sample_day();
        let next = next_prayer(&s, None, 4 * 3600).unwrap();
        assert_eq!(next.kind, PrayerKind::Subuh);
        assert_eq!(next.remaining_sec, 15 * 60);
        assert!(!next.tomorrow);

        let after_isya = next_prayer(&s, None, 20 * 3600).unwrap();
        assert_eq!(after_isya.kind, PrayerKind::Subuh);
        assert!(after_isya.tomorrow);
        assert_eq!(format_countdown(3661), "01:01:01");
    }

    #[test]
    fn reminder_tracker_fires_before_and_at_time_once() {
        let s = sample_day();
        let today = Day { year: 2026, month: 12, day: 26 };
        let mut t = ReminderTracker::default();

        // 10 min before Subuh (04:05) -> fires once
        let a1 = t.take_due(today, &s, 4 * 60 + 5, 10);
        assert_eq!(a1.len(), 1);
        assert_eq!(a1[0].kind, PrayerKind::Subuh);
        assert_eq!(a1[0].before_min, 10);
        assert!(t.take_due(today, &s, 4 * 60 + 5, 10).is_empty());

        // Exact Subuh (04:15) -> fires once
        let a2 = t.take_due(today, &s, 4 * 60 + 15, 10);
        assert_eq!(a2.len(), 1);
        assert_eq!(a2[0].before_min, 0);

        // Imsak and Terbit never fire
        assert!(t.take_due(today, &s, 5 * 60 + 34, 0).is_empty());
    }

    #[test]
    fn next_alert_at_picks_upcoming_and_rolls_to_tomorrow() {
        let s = sample_day();
        let today = Day { year: 2026, month: 12, day: 26 };
        let tomorrow = Day::from_number(today.number() + 1);
        let mut t = ReminderTracker::default();

        // Before Subuh reminder (04:00) -> 04:05
        assert_eq!(next_alert_at(today, &s, Some(&s), 4 * 60, 10, &t), today.number() * DAY_MIN + 4 * 60 + 5);

        // After Subuh reminder fired -> exact Subuh (04:15)
        let _ = t.take_due(today, &s, 4 * 60 + 5, 10);
        assert_eq!(next_alert_at(today, &s, Some(&s), 4 * 60 + 6, 10, &t), today.number() * DAY_MIN + 4 * 60 + 15);

        // After Isya with tomorrow cached -> tomorrow Subuh reminder (04:05)
        assert_eq!(next_alert_at(today, &s, Some(&s), 20 * 60, 10, &t), tomorrow.number() * DAY_MIN + 4 * 60 + 5);

        // After Isya without tomorrow cached -> tomorrow 00:01
        assert_eq!(next_alert_at(today, &s, None, 20 * 60, 10, &t), tomorrow.number() * DAY_MIN + 1);
    }

    #[test]
    fn two_waiters_have_independent_generation_counters() {
        let mut a = Waiter::default();
        let mut b = Waiter::default();
        let mut a_id = 0;
        let mut a_counter = None;
        a.arm(Some(100), |c, id| {
            a_id = id;
            a_counter = Some(c);
            Ok(())
        });
        b.arm(Some(200), |_, _| Ok(()));
        // Scheduling b must not invalidate a's generation counter.
        assert_eq!(a_counter.as_ref().unwrap().load(Ordering::SeqCst), a_id);
        assert!(a.running && b.running);
    }

    #[test]
    fn failed_thread_spawn_does_not_mark_waiter_running() {
        let mut w = Waiter::default();
        w.arm(Some(123), |_, _| Err(std::io::Error::other("spawn refused")));
        assert!(!w.running);
        assert_eq!(w.target, None);
    }
}
