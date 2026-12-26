//! Aladhan API client for coordinate-based prayer schedules (Kemenag RI, method=20).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::News;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::net::{Net, spawn};
use crate::widgets::weather::{self, Trouble as WeatherTrouble};

/// Prayer times for a single day, in minutes since midnight (0..1440).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaySchedule {
    pub date: String,
    pub imsak: u16,
    pub subuh: u16,
    pub terbit: u16,
    pub dzuhur: u16,
    pub ashar: u16,
    pub maghrib: u16,
    pub isya: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthSchedule {
    pub city_id: String,
    pub city_name: String,
    pub year: i32,
    pub month: u8,
    pub days: Vec<DaySchedule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    NotFound,
    Offline,
}

pub fn place_key(place: &str) -> String {
    place.trim().to_ascii_lowercase()
}

pub fn parse_hhmm(s: &str) -> Option<u16> {
    let time_part = s.split(|c: char| c.is_whitespace() || c == '(').next()?.trim();
    let mut parts = time_part.split(':');
    let h: u16 = parts.next()?.parse().ok()?;
    let m: u16 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h >= 24 || m >= 60 {
        return None;
    }
    Some(h * 60 + m)
}

pub fn format_hhmm(min: u16) -> String {
    let h = (min / 60) % 24;
    let m = min % 60;
    format!("{h:02}:{m:02}")
}

/// Converts Aladhan `"DD-MM-YYYY"` into ISO `"YYYY-MM-DD"`.
pub fn parse_aladhan_date(s: &str) -> Option<String> {
    let mut it = s.trim().split('-');
    let d: u8 = it.next()?.parse().ok()?;
    let m: u8 = it.next()?.parse().ok()?;
    let y: i32 = it.next()?.parse().ok()?;
    if it.next().is_some() || !(1..=31).contains(&d) || !(1..=12).contains(&m) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

fn parse_day_entry(v: &Value) -> Option<DaySchedule> {
    let date_str = v.get("date")?.get("gregorian")?.get("date")?.as_str()?;
    let date = parse_aladhan_date(date_str)?;
    let timings = v.get("timings")?;
    let time = |k| timings.get(k).and_then(Value::as_str).and_then(parse_hhmm);
    Some(DaySchedule {
        date,
        imsak: time("Imsak")?,
        subuh: time("Fajr")?,
        terbit: time("Sunrise")?,
        dzuhur: time("Dhuhr")?,
        ashar: time("Asr")?,
        maghrib: time("Maghrib")?,
        isya: time("Isha")?,
    })
}

pub fn parse_aladhan_month_value(v: &Value, place_key: &str, display_name: &str, year: i32, month: u8) -> Result<MonthSchedule, Trouble> {
    if v.get("code").and_then(Value::as_i64) != Some(200) {
        return Err(Trouble::NotFound);
    }
    let arr = v.get("data").and_then(Value::as_array).ok_or(Trouble::NotFound)?;
    let days: Vec<DaySchedule> = arr.iter().map(parse_day_entry).collect::<Option<Vec<_>>>().ok_or(Trouble::NotFound)?;
    if days.is_empty() {
        return Err(Trouble::NotFound);
    }
    Ok(MonthSchedule {
        city_id: place_key.to_string(),
        city_name: display_name.to_string(),
        year,
        month,
        days,
    })
}

pub fn parse_aladhan_month(json: &str, place_key: &str, display_name: &str, year: i32, month: u8) -> Result<MonthSchedule, Trouble> {
    let v: Value = serde_json::from_str(json).map_err(|_| Trouble::NotFound)?;
    parse_aladhan_month_value(&v, place_key, display_name, year, month)
}

pub fn fetch_month(place: String, year: i32, month: u8, tx: EventSender) {
    spawn("prayer-month", move || {
        let answer = (|| {
            let net = Net::new().map_err(|e| {
                log::debug(&format!("prayer net init failed: {e}"));
                Trouble::Offline
            })?;
            let (resolved_name, lat, lon) = match weather::locate_place(&net, &place) {
                Ok(Ok(loc)) => loc,
                Ok(Err(WeatherTrouble::NoSuchPlace)) => return Err(Trouble::NotFound),
                Ok(Err(WeatherTrouble::Offline)) | Err(_) => return Err(Trouble::Offline),
            };
            let url = format!("https://api.aladhan.com/v1/calendar/{year}/{month}?latitude={lat:.4}&longitude={lon:.4}&method=20");
            let v = net.json(&url).map_err(|e| {
                log::debug(&format!("prayer month fetch failed: {e}"));
                Trouble::Offline
            })?;
            match v {
                Some(val) => parse_aladhan_month_value(&val, &place_key(&place), &resolved_name, year, month),
                None => Err(Trouble::NotFound),
            }
        })();
        tx.send(AppEvent::Prayer(News::Month { place, year, month, answer }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_hhmm_handles_timezone_suffix() {
        assert_eq!(parse_hhmm("04:23"), Some(263));
        assert_eq!(parse_hhmm("04:38 (+07:00)"), Some(278));
        assert_eq!(parse_hhmm("18:42 (WIB)"), Some(1122));
        assert_eq!(format_hhmm(263), "04:23");
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("bad"), None);
    }

    #[test]
    fn parse_aladhan_date_converts_dd_mm_yyyy_to_iso() {
        assert_eq!(parse_aladhan_date("01-06-2026").as_deref(), Some("2026-06-01"));
        assert_eq!(parse_aladhan_date("26-12-2026").as_deref(), Some("2026-12-26"));
        assert_eq!(parse_aladhan_date("bad"), None);
    }

    #[test]
    fn parse_aladhan_month_extracts_days_and_handles_errors() {
        let json = r#"{
            "code": 200,
            "status": "OK",
            "data": [
                {
                    "timings": {
                        "Imsak": "04:05 (+07:00)",
                        "Fajr": "04:15 (+07:00)",
                        "Sunrise": "05:34 (+07:00)",
                        "Dhuhr": "11:55 (+07:00)",
                        "Asr": "15:20 (+07:00)",
                        "Maghrib": "18:08 (+07:00)",
                        "Isha": "19:23 (+07:00)"
                    },
                    "date": {
                        "gregorian": { "date": "26-12-2026" }
                    }
                }
            ]
        }"#;
        let sched = parse_aladhan_month(json, "jakarta, indonesia", "Jakarta", 2026, 12).unwrap();
        assert_eq!(sched.city_id, "jakarta, indonesia");
        assert_eq!(sched.city_name, "Jakarta");
        assert_eq!(sched.days.len(), 1);
        assert_eq!(sched.days[0].date, "2026-12-26");
        assert_eq!(sched.days[0].subuh, 4 * 60 + 15);
        assert_eq!(sched.days[0].isya, 19 * 60 + 23);

        assert_eq!(parse_aladhan_month(r#"{"code":400}"#, "x", "X", 2026, 12), Err(Trouble::NotFound));
        assert_eq!(parse_aladhan_month("not json", "x", "X", 2026, 12), Err(Trouble::NotFound));

        // One malformed day entry rejects the whole month instead of returning a gap.
        let partial = r#"{
            "code": 200,
            "data": [
                {
                    "timings": { "Imsak": "04:05", "Fajr": "04:15", "Sunrise": "05:34", "Dhuhr": "11:55", "Asr": "15:20", "Maghrib": "18:08", "Isha": "19:23" },
                    "date": { "gregorian": { "date": "26-12-2026" } }
                },
                {
                    "timings": { "Imsak": "04:05", "Fajr": "04:15", "Sunrise": "05:34", "Dhuhr": "11:55", "Asr": "15:20", "Maghrib": "18:08" },
                    "date": { "gregorian": { "date": "27-12-2026" } }
                }
            ]
        }"#;
        assert_eq!(parse_aladhan_month(partial, "x", "X", 2026, 12), Err(Trouble::NotFound));
    }
}
