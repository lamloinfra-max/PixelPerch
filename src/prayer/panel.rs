//! The Prayer tab: Kemenag RI prayer times (MyQuran v2), Hijri date, and
//! next-prayer countdown.

use std::path::PathBuf;

use windows::Win32::Foundation::HWND;

use super::News;
use super::api::{self, City, DaySchedule, Trouble, format_hhmm};
use super::cache::Cache;
use super::hijri::HijriDate;
use super::remind::{PrayerKind, ReminderTracker, Waiter, format_countdown, next_prayer, now_seconds_today};
use crate::calendar::dates::Day;
use crate::config::{Rgba, data_dir};
use crate::events::{AppEvent, EventSender};
use crate::i18n::{tr, trf};
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::popups::PopupKind;
use crate::settings::edit::{save_key, toml_string};
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const GAP: f32 = 12.0;
const PAD: f32 = 14.0;
const RADIUS: f32 = 14.0;
const TILE_ALPHA: u8 = 0x12;
const BUTTON_ALPHA: u8 = 0x1C;
const TICK_MS: u32 = 1000;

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
    city_id: String,
    city_name: String,
    reminders_on: bool,
    remind_before_min: u16,
    selected_day: Day,
    last_today: Day,
    cache: Cache,
    cache_path: Option<PathBuf>,
    field: Field,
    editing: bool,
    searching: Option<String>,
    choices: Vec<City>,
    fetching_month: Option<(String, i32, u8)>,
    trouble: Option<Trouble>,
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

impl PrayerPanel {
    pub fn new(tx: EventSender) -> Self {
        let today = Day::today();
        let path = data_dir().join("prayer-cache.json");
        let cache = Cache::load(&path);
        Self {
            city_id: String::new(),
            city_name: String::new(),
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
            trouble: None,
            tracker: ReminderTracker::default(),
            waiter: Waiter::default(),
            popups: Vec::new(),
            tx,
        }
    }

    fn sync_cfg(&mut self, ctx: &Ctx) {
        let cfg = &ctx.cfg.prayer;
        self.city_id = cfg.city_id.clone();
        self.city_name = cfg.city_name.clone();
        self.reminders_on = cfg.reminders;
        self.remind_before_min = cfg.remind_before_min;
        self.waiter.set_active(self.reminders_on && !self.city_id.is_empty(), ctx.tx);
    }

    fn ensure_month(&mut self, year: i32, month: u8) {
        if self.city_id.is_empty() {
            return;
        }
        if self.cache.month(&self.city_id, year, month).is_some() {
            self.trouble = None;
            return;
        }
        let key = (self.city_id.clone(), year, month);
        if self.fetching_month.as_ref() == Some(&key) {
            return;
        }
        self.fetching_month = Some(key);
        self.trouble = None;
        api::fetch_month(self.city_id.clone(), self.city_name.clone(), year, month, self.tx.clone());
    }

    fn select_city(&mut self, city: City) {
        self.city_id = city.id.clone();
        self.city_name = city.name.clone();
        self.editing = false;
        self.field.release();
        self.choices.clear();
        self.searching = None;
        self.trouble = None;
        if let Err(e) = save_key("prayer", "city_id", &toml_string(&self.city_id)) {
            crate::log::debug(&e.to_string());
        }
        if let Err(e) = save_key("prayer", "city_name", &toml_string(&self.city_name)) {
            crate::log::debug(&e.to_string());
        }
        self.waiter.set_active(self.reminders_on && !self.city_id.is_empty(), &self.tx);
        self.ensure_month(self.selected_day.year, self.selected_day.month);
    }

    fn stop_editing(&mut self) {
        self.editing = false;
        self.field.release();
    }

    fn draw_city_picker(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        p.round_rect(area, RADIUS, faint(theme.text, TILE_ALPHA));
        let inner = RectF { x: area.x + PAD, y: area.y + PAD, w: area.w - PAD * 2.0, h: area.h - PAD * 2.0 };

        let title = if self.city_id.is_empty() { tr("Choose your city in Indonesia") } else { tr("Change city") };
        p.text(title, RectF { h: 20.0, ..inner }, &style(13.0, 600, theme.text));

        let box_r = RectF { x: inner.x, y: inner.y + 26.0, w: inner.w, h: 30.0 };
        p.round_rect(box_r, box_r.h / 2.0, faint(theme.text, if self.field.active() { 0x2C } else { BUTTON_ALPHA }));
        self.field.draw(p, RectF { x: box_r.x + 12.0, w: box_r.w - 24.0, ..box_r }, tr("City or regency (e.g. Jakarta)"), 12.5);
        hits.push(HitRegion { rect: box_r, action: Action::Prayer(PrayerAction::EditCity), drag: false });

        let mut y = box_r.y + box_r.h + 10.0;
        if let Some(q) = &self.searching {
            p.text(&trf("Searching \"{}\"...", &[q]), RectF { x: inner.x, y, w: inner.w, h: 20.0 }, &style(12.0, 400, theme.subtext));
            return;
        }
        if let Some(t) = self.trouble {
            let msg = match t {
                Trouble::NotFound => tr("No matching city found"),
                Trouble::Offline => tr("Could not reach MyQuran"),
            };
            p.text(msg, RectF { x: inner.x, y, w: inner.w, h: 20.0 }, &style(12.0, 400, theme.subtext));
            return;
        }
        for (i, city) in self.choices.iter().enumerate() {
            if y + 26.0 > inner.y + inner.h {
                break;
            }
            let row = RectF { x: inner.x, y, w: inner.w, h: 24.0 };
            p.round_rect(row, 8.0, faint(theme.text, BUTTON_ALPHA));
            p.text(&city.name, RectF { x: row.x + 10.0, w: row.w - 20.0, ..row }, &style(12.0, 500, theme.text));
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

        // Left column: city header, countdown, Gregorian + Hijri date, day navigation
        let li = RectF { x: left.x + PAD, y: left.y + PAD, w: left.w - PAD * 2.0, h: left.h - PAD * 2.0 };
        let edit_btn = RectF { x: li.x + li.w - 24.0, y: li.y, w: 24.0, h: 24.0 };
        p.round_rect(edit_btn, 12.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_EDIT, edit_btn, 12.0, theme.text);
        hits.push(HitRegion { rect: edit_btn, action: Action::Prayer(PrayerAction::EditCity), drag: false });
        p.text(&self.city_name, RectF { x: li.x, y: li.y, w: li.w - 30.0, h: 24.0 }, &style(13.0, 600, theme.text));

        let today_sched = self.cache.day(&self.city_id, today);
        let tomorrow_sched = self.cache.day(&self.city_id, Day::from_number(today.number() + 1));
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

        // Right column: 7 prayer times for selected_day
        let ri = RectF { x: right.x + PAD, y: right.y + 10.0, w: right.w - PAD * 2.0, h: right.h - 20.0 };
        if let Some(sched) = self.cache.day(&self.city_id, self.selected_day) {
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
    }

    fn tick_ms(&self) -> Option<u32> {
        (!self.city_id.is_empty() && !self.editing).then_some(TICK_MS)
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
                if !q.is_empty() {
                    self.searching = Some(q.clone());
                    self.choices.clear();
                    self.trouble = None;
                    api::search_cities(q, ctx.tx.clone());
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
                self.field.text.clear();
                self.field.focus(ctx.hwnd);
            }
            PrayerAction::ChooseCity(i) => {
                if let Some(city) = self.choices.get(*i).cloned() {
                    self.select_city(city);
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
                self.ensure_month(self.selected_day.year, self.selected_day.month);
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
            AppEvent::Prayer(News::Cities { asked, answer }) => {
                if self.searching.as_deref() != Some(asked.as_str()) {
                    return false;
                }
                self.searching = None;
                match answer {
                    Ok(list) if list.len() == 1 => self.select_city(list[0].clone()),
                    Ok(list) => {
                        self.choices = list.clone();
                        self.trouble = None;
                    }
                    Err(t) => {
                        self.choices.clear();
                        self.trouble = Some(*t);
                    }
                }
                true
            }
            AppEvent::Prayer(News::Month { city_id, year, month, answer, .. }) => {
                if self.fetching_month.as_ref() == Some(&(city_id.clone(), *year, *month)) {
                    self.fetching_month = None;
                }
                match answer {
                    Ok(sched) => {
                        self.cache.put(sched.clone());
                        if let Some(path) = &self.cache_path {
                            self.cache.save(path);
                        }
                        self.trouble = None;
                    }
                    Err(t) => self.trouble = Some(*t),
                }
                true
            }
            AppEvent::Prayer(News::Tick) => {
                if !self.reminders_on || self.city_id.is_empty() {
                    return false;
                }
                let today = Day::today();
                self.ensure_month(today.year, today.month);
                if let Some(sched) = self.cache.day(&self.city_id, today) {
                    let now_min = (now_seconds_today() / 60) as u16;
                    for alert in self.tracker.take_due(today, sched, now_min, self.remind_before_min) {
                        let title = if alert.before_min > 0 {
                            trf("{} in {} min", &[&tr(alert.kind.label()), &alert.before_min])
                        } else {
                            trf("Time for {}", &[&tr(alert.kind.label())])
                        };
                        let detail = format!("{} · {}", self.city_name, format_hhmm(alert.at_min));
                        self.popups.push(PopupKind::Prayer { title, detail });
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        if self.editing || self.city_id.is_empty() {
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
    #[ignore]
    fn picture_prayer() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut p = PrayerPanel::new(tx);
        p.city_id = "1301".into();
        p.city_name = "KOTA JAKARTA".into();
        let today = Day::today();
        p.selected_day = today;
        p.cache.put(MonthSchedule {
            city_id: "1301".into(),
            city_name: "KOTA JAKARTA".into(),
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
