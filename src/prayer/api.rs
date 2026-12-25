//! MyQuran v2 API client for Indonesian prayer schedules (Kemenag RI).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::News;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::net::{Net, spawn, url_encode};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct City {
    pub id: String,
    pub name: String,
}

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

pub fn parse_hhmm(s: &str) -> Option<u16> {
    let mut parts = s.trim().split(':');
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

pub fn parse_cities_value(v: &Value) -> Result<Vec<City>, Trouble> {
    if v.get("status").and_then(Value::as_bool) != Some(true) {
        return Err(Trouble::NotFound);
    }
    let arr = v.get("data").and_then(Value::as_array).ok_or(Trouble::NotFound)?;
    let cities: Vec<City> = arr
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            let name = item.get("lokasi").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() || name.is_empty() { None } else { Some(City { id, name }) }
        })
        .collect();
    if cities.is_empty() { Err(Trouble::NotFound) } else { Ok(cities) }
}

pub fn parse_cities(json: &str) -> Result<Vec<City>, Trouble> {
    let v: Value = serde_json::from_str(json).map_err(|_| Trouble::NotFound)?;
    parse_cities_value(&v)
}

fn parse_day_entry(v: &Value) -> Option<DaySchedule> {
    let date = v.get("date").and_then(Value::as_str)?.trim().to_string();
    let time = |k| v.get(k).and_then(Value::as_str).and_then(parse_hhmm);
    Some(DaySchedule {
        date,
        imsak: time("imsak")?,
        subuh: time("subuh")?,
        terbit: time("terbit")?,
        dzuhur: time("dzuhur")?,
        ashar: time("ashar")?,
        maghrib: time("maghrib")?,
        isya: time("isya")?,
    })
}

pub fn parse_month_value(v: &Value, city_id: &str, city_name: &str, year: i32, month: u8) -> Result<MonthSchedule, Trouble> {
    if v.get("status").and_then(Value::as_bool) != Some(true) {
        return Err(Trouble::NotFound);
    }
    let data = v.get("data").ok_or(Trouble::NotFound)?;
    let resolved_name = data
        .get("lokasi")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(city_name)
        .to_string();
    let arr = data.get("jadwal").and_then(Value::as_array).ok_or(Trouble::NotFound)?;
    let days: Vec<DaySchedule> = arr.iter().filter_map(parse_day_entry).collect();
    if days.is_empty() {
        return Err(Trouble::NotFound);
    }
    Ok(MonthSchedule { city_id: city_id.to_string(), city_name: resolved_name, year, month, days })
}

pub fn parse_month_schedule(json: &str, city_id: &str, city_name: &str, year: i32, month: u8) -> Result<MonthSchedule, Trouble> {
    let v: Value = serde_json::from_str(json).map_err(|_| Trouble::NotFound)?;
    parse_month_value(&v, city_id, city_name, year, month)
}

pub fn search_cities(keyword: String, tx: EventSender) {
    spawn("prayer-cities", move || {
        let answer = (|| {
            let net = Net::new().map_err(|e| {
                log::debug(&format!("prayer net init failed: {e}"));
                Trouble::Offline
            })?;
            let url = format!("https://api.myquran.com/v2/sholat/kota/cari/{}", url_encode(keyword.trim()));
            let v = net.json(&url).map_err(|e| {
                log::debug(&format!("prayer city search failed: {e}"));
                Trouble::Offline
            })?;
            match v {
                Some(val) => parse_cities_value(&val),
                None => Err(Trouble::NotFound),
            }
        })();
        tx.send(AppEvent::Prayer(News::Cities { asked: keyword, answer }));
    });
}

pub fn fetch_month(city_id: String, city_name: String, year: i32, month: u8, tx: EventSender) {
    spawn("prayer-month", move || {
        let answer = (|| {
            let net = Net::new().map_err(|e| {
                log::debug(&format!("prayer net init failed: {e}"));
                Trouble::Offline
            })?;
            let url = format!("https://api.myquran.com/v2/sholat/jadwal/{city_id}/{year}/{month:02}");
            let v = net.json(&url).map_err(|e| {
                log::debug(&format!("prayer month fetch failed: {e}"));
                Trouble::Offline
            })?;
            match v {
                Some(val) => parse_month_value(&val, &city_id, &city_name, year, month),
                None => Err(Trouble::NotFound),
            }
        })();
        tx.send(AppEvent::Prayer(News::Month { city_id, city_name, year, month, answer }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_hhmm_round_trip() {
        assert_eq!(parse_hhmm("04:23"), Some(263));
        assert_eq!(parse_hhmm("18:42"), Some(1122));
        assert_eq!(format_hhmm(263), "04:23");
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("12:60"), None);
        assert_eq!(parse_hhmm("bad"), None);
    }

    #[test]
    fn parse_cities_handles_matches_and_errors() {
        let ok = r#"{"status":true,"data":[{"id":"1301","lokasi":"KOTA JAKARTA"},{"id":"1632","lokasi":"KOTA KEDIRI"}]}"#;
        let cities = parse_cities(ok).unwrap();
        assert_eq!(cities.len(), 2);
        assert_eq!(cities[0], City { id: "1301".into(), name: "KOTA JAKARTA".into() });

        let empty = r#"{"status":false,"message":"data tidak ditemukan"}"#;
        assert_eq!(parse_cities(empty), Err(Trouble::NotFound));
        assert_eq!(parse_cities("not json"), Err(Trouble::NotFound));
    }

    #[test]
    fn parse_month_schedule_extracts_days() {
        let json = r#"{
            "status": true,
            "data": {
                "id": "1301",
                "lokasi": "KOTA JAKARTA",
                "jadwal": [
                    {
                        "date": "2026-12-26",
                        "imsak": "04:05",
                        "subuh": "04:15",
                        "terbit": "05:34",
                        "dzuhur": "11:55",
                        "ashar": "15:20",
                        "maghrib": "18:08",
                        "isya": "19:23"
                    }
                ]
            }
        }"#;
        let sched = parse_month_schedule(json, "1301", "Jakarta", 2026, 12).unwrap();
        assert_eq!(sched.city_name, "KOTA JAKARTA");
        assert_eq!(sched.days.len(), 1);
        assert_eq!(sched.days[0].subuh, 4 * 60 + 15);
        assert_eq!(sched.days[0].isya, 19 * 60 + 23);
    }
}
