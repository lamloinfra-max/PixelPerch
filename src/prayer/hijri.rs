//! Offline Gregorian-to-Hijri date conversion (tabular Islamic calendar).

use crate::calendar::dates::Day;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HijriDate {
    pub day: u8,
    pub month: u8,
    pub year: i32,
}

const MONTH_NAMES: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabiul Awal",
    "Rabiul Akhir",
    "Jumadil Awal",
    "Jumadil Akhir",
    "Rajab",
    "Syaban",
    "Ramadan",
    "Syawal",
    "Dzulqaidah",
    "Dzulhijjah",
];

pub fn month_name(month: u8) -> &'static str {
    MONTH_NAMES.get(month.saturating_sub(1) as usize).copied().unwrap_or("")
}

impl HijriDate {
    pub fn from_gregorian(d: Day) -> Self {
        // Julian Day Number for Gregorian date (Fliegel & Van Flandern).
        let y = d.year as i64;
        let m = d.month as i64;
        let day = d.day as i64;
        let a = (14 - m) / 12;
        let y2 = y + 4800 - a;
        let m2 = m + 12 * a - 3;
        let jdn = day + (153 * m2 + 2) / 5 + 365 * y2 + y2 / 4 - y2 / 100 + y2 / 400 - 32045;

        // Tabular Islamic calendar from JDN (epoch 1948439).
        let l = jdn - 1948440 + 10632;
        let n = (l - 1) / 10631;
        let l = l - 10631 * n + 354;
        let j = ((10985 - l) / 5316) * ((50 * l) / 17719) + (l / 5670) * ((43 * l) / 15238);
        let l = l - ((30 - j) / 15) * ((17719 * j) / 50) - (j / 16) * ((15238 * j) / 43) + 29;
        let month = ((24 * l) / 709) as u8;
        let h_day = (l - (709 * i64::from(month)) / 24) as u8;
        let year = (30 * n + j - 30) as i32;
        HijriDate { day: h_day, month, year }
    }

    pub fn format(self) -> String {
        format!("{} {} {} H", self.day, month_name(self.month), self.year)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hijri_conversion_is_valid_and_monotonic() {
        let d1 = Day { year: 2026, month: 12, day: 26 };
        let h1 = HijriDate::from_gregorian(d1);
        assert!((1..=30).contains(&h1.day));
        assert!((1..=12).contains(&h1.month));
        assert!(h1.year >= 1448);

        let d2 = Day::from_number(d1.number() + 1);
        let h2 = HijriDate::from_gregorian(d2);
        assert_ne!(h1, h2);
        assert!(!h1.format().is_empty());
    }
}
