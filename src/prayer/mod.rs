//! Prayer times (Kemenag RI via MyQuran v2 API): monthly local cache,
//! offline Hijri date, and background prayer-time reminders.

pub mod api;
pub mod cache;
pub mod hijri;
pub mod panel;
pub mod remind;

#[derive(Debug)]
pub enum News {
    Cities {
        asked: String,
        answer: Result<Vec<api::City>, api::Trouble>,
    },
    Month {
        city_id: String,
        city_name: String,
        year: i32,
        month: u8,
        answer: Result<api::MonthSchedule, api::Trouble>,
    },
    Tick,
}
