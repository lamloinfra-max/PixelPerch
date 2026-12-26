//! Local 30-day Pomodoro focus history (`data\pomodoro.json`) and pure
//! analytics calculations.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::calendar::dates::Day;
use crate::kept;

const MAX_DAYS: usize = 30;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DayLog {
    pub date: String,
    pub sessions: u32,
    pub minutes: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct History {
    pub days: Vec<DayLog>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayPoint {
    pub day: Day,
    pub sessions: u32,
    pub minutes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Analytics {
    pub today_sessions: u32,
    pub today_minutes: u32,
    pub total_sessions: u32,
    pub total_minutes: u32,
    pub streak_days: u32,
    pub points: Vec<DayPoint>,
}

fn day_key(day: Day) -> String {
    format!("{:04}-{:02}-{:02}", day.year, day.month, day.day)
}

pub fn format_duration(minutes: u32) -> String {
    let h = minutes / 60;
    let m = minutes % 60;
    if h == 0 {
        format!("{m}m")
    } else if m == 0 {
        format!("{h}h")
    } else {
        format!("{h}h {m}m")
    }
}

pub fn heatmap_level(sessions: u32, daily_goal: u32) -> u8 {
    if sessions == 0 {
        return 0;
    }
    let goal = daily_goal.max(1);
    if sessions >= goal {
        return 4;
    }
    let ratio = sessions as f32 / goal as f32;
    if ratio >= 0.75 {
        3
    } else if ratio >= 0.40 {
        2
    } else {
        1
    }
}

/// Short English weekday name; 1970-01-01 (`number() == 0`) was Thursday.
pub fn weekday_short(day: Day) -> &'static str {
    const NAMES: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    NAMES[day.number().rem_euclid(7) as usize]
}

impl History {
    pub fn load(path: &Path) -> Self {
        kept::load::<History>(path)
    }

    pub fn try_load(path: &Path) -> io::Result<Option<Self>> {
        kept::try_load::<History>(path)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        kept::save(path, self)
    }

    pub fn record_focus(&mut self, day: Day, minutes: u32) {
        let key = day_key(day);
        if let Some(entry) = self.days.iter_mut().find(|d| d.date == key) {
            entry.sessions += 1;
            entry.minutes += minutes;
        } else {
            self.days.push(DayLog { date: key, sessions: 1, minutes });
            self.days.sort_by(|a, b| a.date.cmp(&b.date));
            if self.days.len() > MAX_DAYS {
                let extra = self.days.len() - MAX_DAYS;
                self.days.drain(0..extra);
            }
        }
    }

    pub fn today_stats(&self, day: Day) -> (u32, u32) {
        let key = day_key(day);
        self.days.iter().find(|d| d.date == key).map_or((0, 0), |d| (d.sessions, d.minutes))
    }

    pub fn analytics(&self, today: Day, range_days: usize) -> Analytics {
        let n = range_days.max(1) as i64;
        let today_num = today.number();
        let mut points = Vec::with_capacity(range_days.max(1));
        let mut total_sessions = 0;
        let mut total_minutes = 0;

        for offset in (0..n).rev() {
            let day = Day::from_number(today_num - offset);
            let (sessions, minutes) = self.today_stats(day);
            total_sessions += sessions;
            total_minutes += minutes;
            points.push(DayPoint { day, sessions, minutes });
        }

        let (today_sessions, today_minutes) = self.today_stats(today);

        // Streak counts backward from today; if today has 0 sessions, start from yesterday
        // so an active streak isn't broken before today's first session.
        let mut streak_days = 0;
        let mut check = if today_sessions > 0 { today_num } else { today_num - 1 };
        for _ in 0..=MAX_DAYS {
            let (s, _) = self.today_stats(Day::from_number(check));
            if s == 0 {
                break;
            }
            streak_days += 1;
            check -= 1;
        }

        Analytics { today_sessions, today_minutes, total_sessions, total_minutes, streak_days, points }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_same_day_and_caps_at_30_days() {
        let mut h = History::default();
        let d0 = Day { year: 2026, month: 12, day: 1 };
        for i in 0..35 {
            h.record_focus(Day::from_number(d0.number() + i), 25);
        }
        assert_eq!(h.days.len(), MAX_DAYS);
        assert_eq!(h.today_stats(d0), (0, 0));

        let last = Day::from_number(d0.number() + 34);
        h.record_focus(last, 50);
        assert_eq!(h.today_stats(last), (2, 75));
    }

    #[test]
    fn analytics_computes_totals_streak_and_helpers() {
        let mut h = History::default();
        let today = Day { year: 2026, month: 12, day: 7 }; // Monday
        assert_eq!(weekday_short(today), "Mon");
        assert_eq!(format_duration(0), "0m");
        assert_eq!(format_duration(50), "50m");
        assert_eq!(format_duration(120), "2h");
        assert_eq!(format_duration(225), "3h 45m");
        assert_eq!(heatmap_level(0, 4), 0);
        assert_eq!(heatmap_level(1, 4), 1);
        assert_eq!(heatmap_level(2, 4), 2);
        assert_eq!(heatmap_level(3, 4), 3);
        assert_eq!(heatmap_level(4, 4), 4);

        let yest = Day::from_number(today.number() - 1);
        let two_ago = Day::from_number(today.number() - 2);
        h.record_focus(two_ago, 25);
        h.record_focus(yest, 25);
        h.record_focus(yest, 25);

        // Today has 0 sessions, streak should still be 2 from yesterday.
        let a = h.analytics(today, 7);
        assert_eq!(a.points.len(), 7);
        assert_eq!(a.today_sessions, 0);
        assert_eq!(a.total_sessions, 3);
        assert_eq!(a.total_minutes, 75);
        assert_eq!(a.streak_days, 2);

        h.record_focus(today, 25);
        let a2 = h.analytics(today, 30);
        assert_eq!(a2.points.len(), 30);
        assert_eq!(a2.streak_days, 3);
    }
}
