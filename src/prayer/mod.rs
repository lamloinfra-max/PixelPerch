//! Prayer times (Kemenag RI via Aladhan coordinate API): monthly local cache,
//! offline Hijri date, and background prayer-time reminders.

pub mod api;
pub mod cache;
pub mod hijri;
pub mod panel;
pub mod remind;

#[derive(Debug)]
pub enum News {
    Month {
        place: String,
        year: i32,
        month: u8,
        answer: Result<api::MonthSchedule, api::Trouble>,
    },
    Tick,
}
