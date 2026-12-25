//! Local monthly cache for prayer schedules (`data\prayer-cache.json`).

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::api::{DaySchedule, MonthSchedule};
use crate::calendar::dates::Day;
use crate::kept;

const MAX_MONTHS: usize = 6;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cache {
    pub months: Vec<MonthSchedule>,
}

impl Cache {
    pub fn load(path: &Path) -> Self {
        kept::load::<Cache>(path)
    }

    pub fn save(&self, path: &Path) {
        if let Err(e) = kept::save(path, self) {
            crate::log::debug(&format!("prayer cache save failed: {e}"));
        }
    }

    pub fn month(&self, city_id: &str, year: i32, month: u8) -> Option<&MonthSchedule> {
        self.months.iter().find(|m| m.city_id == city_id && m.year == year && m.month == month)
    }

    pub fn day(&self, city_id: &str, day: Day) -> Option<&DaySchedule> {
        let m = self.month(city_id, day.year, day.month)?;
        let target = format!("{:04}-{:02}-{:02}", day.year, day.month, day.day);
        m.days.iter().find(|d| d.date == target)
    }

    pub fn put(&mut self, sched: MonthSchedule) {
        if let Some(pos) = self.months.iter().position(|m| m.city_id == sched.city_id && m.year == sched.year && m.month == sched.month) {
            self.months.remove(pos);
        } else if self.months.len() >= MAX_MONTHS {
            self.months.remove(0);
        }
        self.months.push(sched);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_month(city_id: &str, year: i32, month: u8) -> MonthSchedule {
        MonthSchedule {
            city_id: city_id.into(),
            city_name: "KOTA JAKARTA".into(),
            year,
            month,
            days: vec![DaySchedule {
                date: format!("{year:04}-{month:02}-01"),
                imsak: 245,
                subuh: 255,
                terbit: 334,
                dzuhur: 715,
                ashar: 920,
                maghrib: 1088,
                isya: 1163,
            }],
        }
    }

    #[test]
    fn cache_stores_replaces_and_evicts_oldest() {
        let mut c = Cache::default();
        for m in 1..=7 {
            c.put(sample_month("1301", 2026, m));
        }
        assert_eq!(c.months.len(), MAX_MONTHS);
        assert!(c.month("1301", 2026, 1).is_none());
        assert!(c.month("1301", 2026, 7).is_some());

        let d = Day { year: 2026, month: 7, day: 1 };
        assert_eq!(c.day("1301", d).unwrap().subuh, 255);
    }
}
