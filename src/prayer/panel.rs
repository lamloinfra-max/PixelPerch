//! The Prayer tab: Kemenag RI prayer times (Aladhan coordinate API), Hijri
//! date, and next-prayer countdown, sharing the Weather location (`widgets.place`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION;

use super::News;
use super::api::{self, DaySchedule, Trouble, format_hhmm, place_key};
use super::cache::Cache;
use super::hijri::HijriDate;
use super::remind::{PrayerKind, ReminderTracker, Waiter, format_countdown, next_alert_at, next_prayer, now_seconds_today};
use crate::calendar::dates::Day;
use crate::config::{Config, Rgba, data_dir};
use crate::events::{AppEvent, EventSender};
use crate::i18n::{tr, trf};
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::popups::PopupKind;
use crate::settings::edit::{SaveError, save_key, toml_string};
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::widgets::weather;

const GAP: f32 = 12.0;
const PAD: f32 = 14.0;
const RADIUS: f32 = 14.0;
const TILE_ALPHA: u8 = 0x12;
const BUTTON_ALPHA: u8 = 0x1C;
const TICK_MS: u32 = 1000;
const RETRY_BACKOFF: Duration = Duration::from_secs(10 * 60);

const GLYPH_EDIT: char = '\u{E70F}';
const GLYPH_PREV: char = '\u{E76B}';
const GLYPH_NEXT: char = '\u{E76C}';

#[derive(Clone, Debug, PartialEq)]
pub enum PrayerAction {
    EditCity,
    ChooseCity(usize),
    PrevDay,
    NextDay,
    Today,
    Retry,
}

pub struct PrayerPanel {
    place: String,
    display_name: String,
    reminders_on: bool,
    remind_before_min: u16,
    selected_day: Day,
    last_today: Day,
    cache: Cache,
    cache_path: Option<PathBuf>,
    field: Field,
    editing: bool,
    searching: Option<String>,
    choices: Vec<String>,
    fetching_month: Option<(String, i32, u8)>,
    retry_after: Option<Instant>,
    trouble: Option<Trouble>,
    save_error: Option<String>,
    tracker: ReminderTracker,
    waiter: Waiter,
    popups: Vec<PopupKind>,
    tx: EventSender,
}

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn style(size: f32, weight: u16, color: Rgba) -> TextStyle {
    TextStyle { size, weight, color, ..TextStyle::default() }
}

/// Uses `widgets.place` first, falling back to legacy `prayer.city_name`
/// (stripping `"KOTA "` / `"KAB. "`) for existing configs.
pub fn effective_place(widgets_place: &str, legacy_city_name: &str) -> String {
    let w = widgets_place.trim();
    if !w.is_empty() {
        return w.to_string();
    }
    let leg = legacy_city_name.trim();
    if leg.is_empty() {
        return String::new();
    }
    let upper = leg.to_ascii_uppercase();
    for prefix in ["KOTA ", "KAB. ", "KAB "] {
        if upper.starts_with(prefix) {
            return leg[prefix.len()..].trim().to_string();
        }
    }
    leg.to_string()
}

fn short_place_name(place: &str) -> String {
    place.split(',').next().unwrap_or(place).trim().to_string()
}

impl PrayerPanel {
    pub fn new(tx: EventSender, cfg: &Config) -> Self {
        let today = Day::today();
        let path = data_dir().join("prayer-cache.json");
        let cache = Cache::load(&path);
        let mut p = Self {
            place: String::new(),
            display_name: String::new(),
            reminders_on: true,
            remind_before_min: 10,
            selected_day: today,
            last_today: today,
            cache,
            cache_path: Some(path),
            field: Field::default(),
            editing: false,
            searching: None,
            choices: Vec::new(),
            fetching_month: None,
            retry_after: None,
            trouble: None,
            save_error: None,
            tracker: ReminderTracker::default(),
            waiter: Waiter::default(),
            popups: Vec::new(),
            tx,
        };
        p.apply_cfg(cfg);
        p
    }

    fn key(&self) -> String {
        place_key(&self.place)
    }

    fn apply_cfg(&mut self, cfg: &Config) {
        let next_place = effective_place(&cfg.widgets.place, &cfg.prayer.city_name);
        if self.place != next_place {
            self.place = next_place.clone();
            self.display_name = self
                .cache
                .month(&self.key(), self.selected_day.year, self.selected_day.month)
                .map(|m| m.city_name.clone())
                .unwrap_or_else(|| short_place_name(&next_place));
            self.fetching_month = None;
            self.retry_after = None;
            self.trouble = None;
        }
        self.reminders_on = cfg.prayer.reminders;
        self.remind_before_min = cfg.prayer.remind_before_min;
        self.sync_waiter();
    }

    fn sync_cfg(&mut self, ctx: &Ctx) {
        self.apply_cfg(ctx.cfg);
    }

    fn ensure_month(&mut self, year: i32, month: u8) {
        self.ensure_month_with_backoff(year, month, false);
    }

    fn ensure_month_with_backoff(&mut self, year: i32, month: u8, force: bool) {
        if self.place.is_empty() {
            return;
        }
        let k = self.key();
        if self.cache.month(&k, year, month).is_some() {
            self.trouble = None;
            self.retry_after = None;
            return;
        }
        if force {
            self.retry_after = None;
        } else if self.retry_after.is_some_and(|until| Instant::now() < until) {
            return;
        }
        let req = (k, year, month);
        if self.fetching_month.as_ref() == Some(&req) {
            return;
        }
        self.fetching_month = Some(req);
        self.trouble = None;
        api::fetch_month(self.place.clone(), year, month, self.tx.clone());
    }

    fn sync_waiter(&mut self) {
        if !self.reminders_on || self.place.is_empty() {
            self.waiter.stop();
            return;
        }
        let today = Day::today();
        let k = self.key();
        if let Some(sched) = self.cache.day(&k, today) {
            let tomorrow = self.cache.day(&k, Day::from_number(today.number() + 1));
            let now_min = (now_seconds_today() / 60) as u16;
            let at = next_alert_at(today, sched, tomorrow, now_min, self.remind_before_min, &self.tracker);
            self.waiter.schedule_at(at, &self.tx);
        } else {
            self.ensure_month_with_backoff(today.year, today.month, false);
            if self.fetching_month.is_none() {
                let wait = self.retry_after.map_or(RETRY_BACKOFF, |until| until.saturating_duration_since(Instant::now()).max(Duration::from_secs(1)));
                self.waiter.schedule_retry(wait, &self.tx);
            }
        }
    }

    fn apply_saved_place(&mut self, place: String, saved: Result<(), SaveError>) {
        let trimmed = place.trim().to_string();
        if let Err(e) = saved {
            crate::log::debug(&e.to_string());
            self.save_error = Some(match e {
                SaveError::Disk(_) => trf("Not saved. PixelPerch can't write to its folder: {}", &[&data_dir().display()]),
                SaveError::Refused(_) => tr("Not saved. There is a mistake in config.toml.").into(),
            });
            return;
        }
        self.save_error = None;
        self.place = trimmed.clone();
        self.display_name = short_place_name(&trimmed);
        self.editing = false;
        self.field.release();
        self.choices.clear();
        self.searching = None;
        self.fetching_month = None;
        self.retry_after = None;
        self.trouble = None;
        self.ensure_month_with_backoff(self.selected_day.year, self.selected_day.month, true);
        self.sync_waiter();
    }

    fn save_place(&mut self, place: String) {
        let trimmed = place.trim().to_string();
        let saved = save_key("widgets", "place", &toml_string(&trimmed)).map(|_| ());
        self.apply_saved_place(trimmed, saved);
    }

    fn handle_month_response(&mut self, place: &str, year: i32, month: u8, answer: &Result<api::MonthSchedule, Trouble>) -> bool {
        let req = (place_key(place), year, month);
        let is_current = self.fetching_month.as_ref() == Some(&req);
        if is_current {
            self.fetching_month = None;
        }
        match answer {
            Ok(sched) => {
                if req.0 == self.key() {
                    self.display_name = sched.city_name.clone();
                }
                self.cache.put(sched.clone());
                if let Some(path) = &self.cache_path {
                    self.cache.save(path);
                }
                if is_current || (req.0 == self.key() && req.1 == self.selected_day.year && req.2 == self.selected_day.month) {
                    self.retry_after = None;
                    self.trouble = None;
                }
                self.sync_waiter();
                true
            }
            Err(t) => {
                if !is_current {
                    return false;
                }
                self.trouble = Some(*t);
                self.retry_after = Some(Instant::now() + RETRY_BACKOFF);
                self.sync_waiter();
                true
            }
        }
    }

    fn stop_editing(&mut self) {
        self.editing = false;
        self.field.release();
    }

    fn draw_city_picker(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        p.round_rect(area, RADIUS, faint(theme.text, TILE_ALPHA));
        let inner = RectF { x: area.x + PAD, y: area.y + PAD, w: area.w - PAD * 2.0, h: area.h - PAD * 2.0 };

        let title = if self.place.is_empty() { tr("Choose your city") } else { tr("Change city") };
        p.text(title, RectF { h: 20.0, ..inner }, &style(13.0, 600, theme.text));

        let box_r = RectF { x: inner.x, y: inner.y + 26.0, w: inner.w, h: 30.0 };
        p.round_rect(box_r, box_r.h / 2.0, faint(theme.text, if self.field.active() { 0x2C } else { BUTTON_ALPHA }));
        self.field.draw(p, RectF { x: box_r.x + 12.0, w: box_r.w - 24.0, ..box_r }, tr("Town or city"), 12.5);
        hits.push(HitRegion { rect: box_r, action: Action::Prayer(PrayerAction::EditCity), drag: false });

        let mut y = box_r.y + box_r.h + 10.0;
        if let Some(err) = &self.save_error {
            p.text(err, RectF { x: inner.x, y, w: inner.w, h: 32.0 }, &style(11.5, 500, Rgba(0xFF, 0x8A, 0x8A, 0xFF)));
            y += 34.0;
        }
        if let Some(q) = &self.searching {
            p.text(&trf("Searching \"{}\"...", &[q]), RectF { x: inner.x, y, w: inner.w, h: 20.0 }, &style(12.0, 400, theme.subtext));
            return;
        }
        if let Some(t) = self.trouble {
            let msg = match t {
                Trouble::NotFound => tr("No matching city found"),
                Trouble::Offline => tr("Could not load prayer times"),
            };
            p.text(msg, RectF { x: inner.x, y, w: inner.w, h: 20.0 }, &style(12.0, 400, theme.subtext));
            return;
        }
        for (i, name) in self.choices.iter().enumerate() {
            if y + 26.0 > inner.y + inner.h {
                break;
            }
            let row = RectF { x: inner.x, y, w: inner.w, h: 24.0 };
            p.round_rect(row, 8.0, faint(theme.text, BUTTON_ALPHA));
            p.text(name, RectF { x: row.x + 10.0, w: row.w - 20.0, ..row }, &style(12.0, 500, theme.text));
            hits.push(HitRegion { rect: row, action: Action::Prayer(PrayerAction::ChooseCity(i)), drag: false });
            y += 28.0;
        }
    }

    fn draw_schedule(&self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>, today: Day, now_sec: u32) {
        let theme = p.theme.clone();
        let left_w = (area.w * 0.44).clamp(185.0, 250.0);
        let left = RectF { x: area.x, y: area.y, w: left_w, h: area.h };
        let right = RectF { x: area.x + left_w + GAP, y: area.y, w: (area.w - left_w - GAP).max(120.0), h: area.h };

        p.round_rect(left, RADIUS, faint(theme.text, TILE_ALPHA));
        p.round_rect(right, RADIUS, faint(theme.text, TILE_ALPHA));

        let li = RectF { x: left.x + PAD, y: left.y + PAD, w: left.w - PAD * 2.0, h: left.h - PAD * 2.0 };
        let edit_btn = RectF { x: li.x + li.w - 24.0, y: li.y, w: 24.0, h: 24.0 };
        p.round_rect(edit_btn, 12.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_EDIT, edit_btn, 12.0, theme.text);
        hits.push(HitRegion { rect: edit_btn, action: Action::Prayer(PrayerAction::EditCity), drag: false });
        p.text(&self.display_name, RectF { x: li.x, y: li.y, w: li.w - 30.0, h: 24.0 }, &style(13.0, 600, theme.text));

        let k = self.key();
        let today_sched = self.cache.day(&k, today);
        let tomorrow_sched = self.cache.day(&k, Day::from_number(today.number() + 1));
        let next = today_sched.and_then(|s| next_prayer(s, tomorrow_sched, now_sec));

        if let Some(n) = next {
            let label = format!("{} · {}", tr(n.kind.label()), format_hhmm(n.at_min));
            p.text(&label, RectF { x: li.x, y: li.y + 34.0, w: li.w, h: 18.0 }, &style(12.0, 600, theme.accent));
            p.text(&format_countdown(n.remaining_sec), RectF { x: li.x, y: li.y + 52.0, w: li.w, h: 32.0 }, &style(26.0, 700, theme.text));
        } else {
            p.text(tr("Prayer"), RectF { x: li.x, y: li.y + 42.0, w: li.w, h: 24.0 }, &style(16.0, 600, theme.subtext));
        }

        let greg = format!("{:02}/{:02}/{}", self.selected_day.day, self.selected_day.month, self.selected_day.year);
        let hijri = HijriDate::from_gregorian(self.selected_day).format();
        p.text(&greg, RectF { x: li.x, y: li.y + li.h - 62.0, w: li.w, h: 16.0 }, &style(11.5, 500, theme.subtext));
        p.text(&hijri, RectF { x: li.x, y: li.y + li.h - 45.0, w: li.w, h: 16.0 }, &style(11.5, 500, theme.text));

        let nav_y = li.y + li.h - 24.0;
        let prev_r = RectF { x: li.x, y: nav_y, w: 26.0, h: 24.0 };
        let next_r = RectF { x: li.x + li.w - 26.0, y: nav_y, w: 26.0, h: 24.0 };
        let today_r = RectF { x: li.x + 32.0, y: nav_y, w: li.w - 64.0, h: 24.0 };
        p.round_rect(prev_r, 8.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_PREV, prev_r, 11.0, theme.text);
        hits.push(HitRegion { rect: prev_r, action: Action::Prayer(PrayerAction::PrevDay), drag: false });

        p.round_rect(today_r, 8.0, faint(theme.text, BUTTON_ALPHA));
        p.text(tr("Today"), today_r, &TextStyle { align: Align::Center, ..style(11.5, 600, theme.text) });
        hits.push(HitRegion { rect: today_r, action: Action::Prayer(PrayerAction::Today), drag: false });

        p.round_rect(next_r, 8.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_NEXT, next_r, 11.0, theme.text);
        hits.push(HitRegion { rect: next_r, action: Action::Prayer(PrayerAction::NextDay), drag: false });

        let ri = RectF { x: right.x + PAD, y: right.y + 10.0, w: right.w - PAD * 2.0, h: right.h - 20.0 };
        if let Some(sched) = self.cache.day(&k, self.selected_day) {
            let row_h = (ri.h / PrayerKind::ALL.len() as f32).min(26.0);
            let highlight = if self.selected_day == today { next.filter(|n| !n.tomorrow).map(|n| n.kind) } else { None };
            for (i, kind) in PrayerKind::ALL.iter().enumerate() {
                let row = RectF { x: ri.x, y: ri.y + i as f32 * row_h, w: ri.w, h: row_h - 2.0 };
                let is_next = highlight == Some(*kind);
                if is_next {
                    p.round_rect(row, 8.0, faint(theme.accent, 0x33));
                }
                let color = if is_next { theme.accent } else if kind.is_obligatory() { theme.text } else { theme.subtext };
                let weight = if is_next { 700 } else { 500 };
                p.text(tr(kind.label()), RectF { x: row.x + 8.0, w: row.w * 0.55, ..row }, &style(12.5, weight, color));
                p.text(&format_hhmm(kind.time_in(sched)), RectF { x: row.x + 8.0, w: row.w - 16.0, ..row }, &TextStyle { align: Align::Right, ..style(12.5, weight, color) });
            }
        } else if self.fetching_month.is_some() {
            p.text(tr("Loading prayer times..."), ri, &TextStyle { align: Align::Center, ..style(12.5, 400, theme.subtext) });
        } else {
            p.text(tr("Could not load prayer times"), RectF { h: 24.0, ..ri }, &TextStyle { align: Align::Center, ..style(12.5, 400, theme.subtext) });
            let retry_r = RectF { x: ri.x + (ri.w - 90.0) / 2.0, y: ri.y + 34.0, w: 90.0, h: 26.0 };
            p.round_rect(retry_r, 8.0, faint(theme.text, BUTTON_ALPHA));
            p.text(tr("Retry"), retry_r, &TextStyle { align: Align::Center, ..style(12.0, 600, theme.text) });
            hits.push(HitRegion { rect: retry_r, action: Action::Prayer(PrayerAction::Retry), drag: false });
        }
    }
}

impl Panel for PrayerPanel {
    fn id(&self) -> PanelId {
        PanelId::Prayer
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.sync_cfg(ctx);
        let today = Day::today();
        if self.last_today != today {
            self.selected_day = today;
            self.last_today = today;
        }
        self.ensure_month(self.selected_day.year, self.selected_day.month);
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.stop_editing();
        self.choices.clear();
        self.searching = None;
        self.save_error = None;
    }

    fn tick_ms(&self) -> Option<u32> {
        (!self.place.is_empty() && !self.editing).then_some(TICK_MS)
    }

    fn holds_open(&self) -> bool {
        self.editing
    }

    fn on_char(&mut self, c: char, ctx: &mut Ctx) -> bool {
        if !self.field.active() {
            return false;
        }
        match c {
            '\r' => {
                let q = self.field.text.trim().to_string();
                if q.contains(',') {
                    self.save_place(q);
                } else if !q.is_empty() {
                    self.searching = Some(q.clone());
                    self.choices.clear();
                    self.trouble = None;
                    self.save_error = None;
                    weather::find(q, ctx.tx.clone());
                }
            }
            '\x1b' => self.stop_editing(),
            c => self.field.type_char(c),
        }
        true
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Prayer(pa) = a else { return false };
        match pa {
            PrayerAction::EditCity => {
                self.editing = true;
                self.save_error = None;
                self.field.text.clear();
                self.field.focus(ctx.hwnd);
            }
            PrayerAction::ChooseCity(i) => {
                if let Some(name) = self.choices.get(*i).cloned() {
                    self.save_place(name);
                }
            }
            PrayerAction::PrevDay => {
                self.selected_day = Day::from_number(self.selected_day.number() - 1);
                self.ensure_month(self.selected_day.year, self.selected_day.month);
            }
            PrayerAction::NextDay => {
                self.selected_day = Day::from_number(self.selected_day.number() + 1);
                self.ensure_month(self.selected_day.year, self.selected_day.month);
            }
            PrayerAction::Today => {
                self.selected_day = Day::today();
                self.ensure_month(self.selected_day.year, self.selected_day.month);
            }
            PrayerAction::Retry => {
                self.fetching_month = None;
                self.ensure_month_with_backoff(self.selected_day.year, self.selected_day.month, true);
            }
        }
        true
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        match e {
            AppEvent::ConfigChanged => {
                self.sync_cfg(ctx);
                self.ensure_month(self.selected_day.year, self.selected_day.month);
                true
            }
            AppEvent::Places { asked, names } if self.searching.as_deref() == Some(asked.as_str()) => {
                self.searching = None;
                if names.len() > 1 {
                    self.choices = names.clone();
                    self.trouble = None;
                } else if names.len() == 1 {
                    self.save_place(names[0].clone());
                } else {
                    self.choices.clear();
                    self.trouble = Some(Trouble::NotFound);
                }
                true
            }
            AppEvent::Prayer(News::Month { place, year, month, answer }) => self.handle_month_response(place, *year, *month, answer),
            AppEvent::Prayer(News::Tick) => {
                if !self.reminders_on || self.place.is_empty() {
                    self.waiter.stop();
                    return false;
                }
                let today = Day::today();
                if let Some(sched) = self.cache.day(&self.key(), today) {
                    let now_min = (now_seconds_today() / 60) as u16;
                    let alerts = self.tracker.take_due(today, sched, now_min, self.remind_before_min);
                    if !alerts.is_empty() {
                        let city = if self.display_name.is_empty() { short_place_name(&self.place) } else { self.display_name.clone() };
                        for alert in alerts {
                            let title = if alert.before_min > 0 {
                                trf("{} in {} min", &[&tr(alert.kind.label()), &alert.before_min])
                            } else {
                                trf("Time for {}", &[&tr(alert.kind.label())])
                            };
                            let detail = format!("{} · {}", city, format_hhmm(alert.at_min));
                            self.popups.push(PopupKind::Prayer { title, detail });
                        }
                        unsafe {
                            let _ = MessageBeep(MB_ICONINFORMATION);
                        }
                    }
                } else {
                    self.ensure_month_with_backoff(today.year, today.month, false);
                }
                self.sync_waiter();
                false
            }
            _ => false,
        }
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        if self.editing || self.place.is_empty() {
            self.draw_city_picker(p, area, hits);
        } else {
            self.draw_schedule(p, area, hits, Day::today(), now_seconds_today());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prayer::api::MonthSchedule;

    #[test]
    fn effective_place_prefers_widgets_and_cleans_legacy_prefix() {
        assert_eq!(effective_place("Jakarta, Indonesia", "KOTA BANDUNG"), "Jakarta, Indonesia");
        assert_eq!(effective_place("", "KOTA BANDUNG"), "BANDUNG");
        assert_eq!(effective_place(" ", "KAB. KEDIRI"), "KEDIRI");
        assert_eq!(effective_place("", ""), "");
    }

    #[test]
    fn stale_month_error_does_not_set_trouble_or_backoff() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut p = PrayerPanel::new(tx, &Config::default());
        p.place = "Jakarta, Indonesia".into();
        p.fetching_month = Some((place_key(&p.place), 2026, 12));

        // Stale error from month 11 must be ignored.
        assert!(!p.handle_month_response("Jakarta, Indonesia", 2026, 11, &Err(Trouble::Offline)));
        assert_eq!(p.trouble, None);
        assert!(p.retry_after.is_none());
        assert_eq!(p.fetching_month, Some((place_key(&p.place), 2026, 12)));

        // Current request error sets trouble and backoff.
        assert!(p.handle_month_response("Jakarta, Indonesia", 2026, 12, &Err(Trouble::Offline)));
        assert_eq!(p.trouble, Some(Trouble::Offline));
        assert!(p.retry_after.is_some());
        assert_eq!(p.fetching_month, None);
    }

    #[test]
    fn failed_place_save_keeps_existing_place_and_records_error() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut p = PrayerPanel::new(tx, &Config::default());
        p.place = "Jakarta, Indonesia".into();
        p.display_name = "Jakarta".into();
        p.editing = true;

        p.apply_saved_place("Bandung, Indonesia".into(), Err(SaveError::Disk("read-only".into())));
        assert_eq!(p.place, "Jakarta, Indonesia");
        assert_eq!(p.display_name, "Jakarta");
        assert!(p.editing);
        assert!(p.save_error.is_some());
    }

    #[test]
    #[ignore]
    fn picture_prayer() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut p = PrayerPanel::new(tx, &Config::default());
        p.place = "Jakarta, Indonesia".into();
        p.display_name = "Jakarta".into();
        let today = Day::today();
        p.selected_day = today;
        p.cache.put(MonthSchedule {
            city_id: place_key(&p.place),
            city_name: "Jakarta".into(),
            year: today.year,
            month: today.month,
            days: vec![DaySchedule {
                date: format!("{:04}-{:02}-{:02}", today.year, today.month, today.day),
                imsak: 245,
                subuh: 255,
                terbit: 334,
                dzuhur: 715,
                ashar: 920,
                maghrib: 1088,
                isya: 1163,
            }],
        });
        crate::ui::painter::shot::tab(PanelId::Prayer, |painter, area, hits| p.draw(painter, area, hits));
    }
}
