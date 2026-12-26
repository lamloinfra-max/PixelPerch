//! The Pomodoro tab: focus/break ring, presets, Todo task linking, and
//! local daily session stats.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use windows::Foundation::Numerics::Vector2;

use super::history::History;
use super::state::{Durations, PRESET_CLASSIC, PRESET_DEEP, Phase, Pomodoro, Sleeper};
use crate::calendar::dates::Day;
use crate::config::{Rgba, data_dir};
use crate::events::{AppEvent, EventSender};
use crate::i18n::{tr, trf};
use crate::kept;
use crate::layout::RectF;
use crate::log;
use crate::panels::{Ctx, FocusCountdown, Panel, PanelId, focus_color};
use crate::popups::PopupKind;
use crate::todo::{Todo, ordered};
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::widgets::timer::{left_text, now_ms};

const GAP: f32 = 12.0;
const PAD: f32 = 14.0;
const RADIUS: f32 = 14.0;
const TILE_ALPHA: u8 = 0x12;
const BUTTON_ALPHA: u8 = 0x1C;
const RING_W: f32 = 6.0;
const TICK_MS: u32 = 1000;

const GLYPH_PLAY: char = '\u{E768}';
const GLYPH_PAUSE: char = '\u{E769}';
const GLYPH_RESET: char = '\u{E72C}';
const GLYPH_SKIP: char = '\u{E893}';
const GLYPH_TODO: char = '\u{E73A}';
const GLYPH_DONE: char = '\u{E73E}';
const GLYPH_CLEAR: char = '\u{E711}';

#[derive(Clone, Debug, PartialEq)]
pub enum PomodoroAction {
    StartOrPause,
    Reset,
    Skip,
    Preset(u8),
    EditFocus,
    ToggleTodoPicker,
    PickTodo(usize),
    CompleteTodo,
    ClearFocus,
}

pub struct PomodoroPanel {
    pomo: Pomodoro,
    sleeper: Sleeper,
    sound: bool,
    history: History,
    history_path: Option<PathBuf>,
    focus_text: String,
    linked_todo_added_ms: Option<u64>,
    field: Field,
    editing_focus: bool,
    picking_todo: bool,
    open_todos: Vec<Todo>,
    todo_error: Option<String>,
    popups: Vec<PopupKind>,
    tx: EventSender,
}

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn style(size: f32, weight: u16, color: Rgba) -> TextStyle {
    TextStyle { size, weight, color, ..TextStyle::default() }
}

fn arc(cx: f32, cy: f32, r: f32, part: f32) -> Vec<Vector2> {
    const STEPS: f32 = 96.0;
    let part = part.clamp(0.0, 1.0);
    let n = (STEPS * part).ceil().max(1.0) as usize;
    (0..=n)
        .map(|i| {
            let (sin, cos) = (TAU * part * i as f32 / n as f32).sin_cos();
            Vector2 { x: cx + r * sin, y: cy - r * cos }
        })
        .collect()
}

fn todos_path() -> PathBuf {
    data_dir().join("todos.json")
}

impl PomodoroPanel {
    pub fn new(tx: EventSender) -> Self {
        let path = data_dir().join("pomodoro.json");
        let history = History::load(&path);
        Self {
            pomo: Pomodoro::default(),
            sleeper: Sleeper::default(),
            sound: true,
            history,
            history_path: Some(path),
            focus_text: String::new(),
            linked_todo_added_ms: None,
            field: Field::default(),
            editing_focus: false,
            picking_todo: false,
            open_todos: Vec::new(),
            todo_error: None,
            popups: Vec::new(),
            tx,
        }
    }

    fn is_break(&self) -> bool {
        !matches!(self.pomo.phase, Phase::Focus)
    }

    fn sync_cfg(&mut self, ctx: &Ctx) {
        let c = &ctx.cfg.pomodoro;
        self.sound = c.sound;
        self.pomo.auto_start = c.auto_start;
        if !self.pomo.is_active() {
            self.pomo.durations = Durations {
                focus: c.focus_min,
                short_break: c.short_break_min,
                long_break: c.long_break_min,
                cycles: c.cycles,
            }
            .sanitized();
        }
    }

    fn reload_todos(&mut self) {
        let Ok(loaded) = kept::try_load::<Vec<Todo>>(&todos_path()) else {
            return;
        };
        let all = ordered(&loaded.unwrap_or_default());
        self.open_todos = all.into_iter().filter(|t| !t.done).collect();
        if let Some(id) = self.linked_todo_added_ms
            && !self.open_todos.iter().any(|t| t.added_ms == id)
        {
            self.linked_todo_added_ms = None;
        }
    }

    fn complete_linked_todo_at(&mut self, path: &Path) -> bool {
        let Some(id) = self.linked_todo_added_ms else { return false };
        let mut all = match kept::try_load::<Vec<Todo>>(path) {
            Ok(loaded) => loaded.unwrap_or_default(),
            Err(e) => {
                log::debug(&format!("pomodoro todo load failed: {e}"));
                self.todo_error = Some(trf("Not saved. PixelPerch can't write to its folder: {}", &[&data_dir().display()]));
                return false;
            }
        };
        if let Some(item) = all.iter_mut().find(|t| t.added_ms == id) {
            item.done = true;
            if let Err(e) = kept::save(path, &ordered(&all)) {
                log::debug(&format!("pomodoro todo save failed: {e}"));
                self.todo_error = Some(trf("Not saved. PixelPerch can't write to its folder: {}", &[&data_dir().display()]));
                return false;
            }
        }
        self.todo_error = None;
        self.linked_todo_added_ms = None;
        self.focus_text.clear();
        true
    }

    fn complete_linked_todo(&mut self, ctx: &Ctx) {
        let path = todos_path();
        if self.complete_linked_todo_at(&path) {
            self.reload_todos();
            ctx.tx.send(AppEvent::TodosChanged);
        }
    }

    fn record_completed_focus(&mut self, day: Day, minutes: u32) {
        // Reload from disk first so a Reset in Settings isn't overwritten by stale in-memory history.
        if let Some(path) = &self.history_path {
            match History::try_load(path) {
                Ok(Some(latest)) => self.history = latest,
                Ok(None) => self.history = History::default(),
                Err(e) => log::debug(&format!("pomodoro history reload failed: {e}")),
            }
        }
        self.history.record_focus(day, minutes);
        if let Some(path) = &self.history_path
            && let Err(e) = self.history.save(path)
        {
            log::debug(&format!("pomodoro history save failed: {e}"));
        }
    }

    fn confirm_focus_edit(&mut self) {
        let next = self.field.text.trim().to_string();
        if next != self.focus_text {
            self.focus_text = next;
            self.linked_todo_added_ms = None;
        }
        self.stop_editing();
    }

    fn stop_editing(&mut self) {
        self.editing_focus = false;
        self.field.release();
    }

    fn draw_ring_column(&self, p: &mut Painter, left: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let phase_c = focus_color(&theme, self.is_break());
        p.round_rect(left, RADIUS, faint(theme.text, TILE_ALPHA));
        let li = RectF { x: left.x + PAD, y: left.y + 10.0, w: left.w - PAD * 2.0, h: left.h - 20.0 };

        let ring = (li.w).min(li.h - 54.0).clamp(72.0, 114.0);
        let cx = li.x + li.w / 2.0;
        let cy = li.y + ring / 2.0 + 2.0;
        let radius = (ring - RING_W) / 2.0;
        let now = now_ms();

        p.stroke(&arc(cx, cy, radius, 1.0), RING_W, faint(phase_c, 0x30));
        let frac = self.pomo.fraction(now);
        if frac > 0.0 {
            p.stroke(&arc(cx, cy, radius, frac), RING_W, phase_c);
        }

        let mid = |size, weight, color| TextStyle { align: Align::Center, ..style(size, weight, color) };
        p.text(tr(self.pomo.phase.label()), RectF { x: cx - ring / 2.0, y: cy - 22.0, w: ring, h: 16.0 }, &mid(10.5, 600, phase_c));
        let left_str = left_text(self.pomo.left(now));
        let time_size = if left_str.len() > 5 { 16.0 } else { 20.0 };
        p.text(&left_str, RectF { x: cx - ring / 2.0, y: cy - 6.0, w: ring, h: 28.0 }, &TextStyle { mono: true, ..mid(time_size, 700, theme.text) });

        // Cycle indicator dots
        let cycles = self.pomo.durations.cycles.max(1);
        let dot_gap = 10.0;
        let dots_w = f32::from(cycles - 1) * dot_gap;
        let dot_y = cy + ring / 2.0 + 9.0;
        for i in 0..cycles {
            let dx = cx - dots_w / 2.0 + f32::from(i) * dot_gap;
            let filled = i < self.pomo.completed_in_cycle;
            p.circle(dx, dot_y, 3.0, if filled { phase_c } else { faint(theme.text, 0x30) });
        }

        // Control buttons: Reset, Play/Pause, Skip
        let btn_y = li.y + li.h - 28.0;
        let btn = |x: f32| RectF { x: x - 14.0, y: btn_y, w: 28.0, h: 28.0 };
        let b_reset = btn(cx - 38.0);
        let b_play = btn(cx);
        let b_skip = btn(cx + 38.0);

        p.round_rect(b_reset, 14.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_RESET, b_reset, 12.0, theme.text);
        hits.push(HitRegion { rect: b_reset, action: Action::Pomodoro(PomodoroAction::Reset), drag: false });

        p.round_rect(b_play, 14.0, faint(phase_c, 0x45));
        p.icon(if self.pomo.is_running() { GLYPH_PAUSE } else { GLYPH_PLAY }, b_play, 13.0, theme.text);
        hits.push(HitRegion { rect: b_play, action: Action::Pomodoro(PomodoroAction::StartOrPause), drag: false });

        p.round_rect(b_skip, 14.0, faint(theme.text, BUTTON_ALPHA));
        p.icon(GLYPH_SKIP, b_skip, 12.0, theme.text);
        hits.push(HitRegion { rect: b_skip, action: Action::Pomodoro(PomodoroAction::Skip), drag: false });
    }

    fn draw_right_column(&mut self, p: &mut Painter, right: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        p.round_rect(right, RADIUS, faint(theme.text, TILE_ALPHA));
        let ri = RectF { x: right.x + PAD, y: right.y + PAD, w: right.w - PAD * 2.0, h: right.h - PAD * 2.0 };

        // Top row: Presets (25/5, 50/10) + Today's stats
        let preset_w = 50.0;
        let p1 = RectF { x: ri.x, y: ri.y, w: preset_w, h: 24.0 };
        let p2 = RectF { x: ri.x + preset_w + 6.0, y: ri.y, w: preset_w, h: 24.0 };
        let is_classic = self.pomo.durations.focus == PRESET_CLASSIC.focus && self.pomo.durations.short_break == PRESET_CLASSIC.short_break;
        let is_deep = self.pomo.durations.focus == PRESET_DEEP.focus && self.pomo.durations.short_break == PRESET_DEEP.short_break;

        p.round_rect(p1, 8.0, faint(if is_classic { theme.accent } else { theme.text }, if is_classic { 0x38 } else { BUTTON_ALPHA }));
        p.text("25/5", p1, &TextStyle { align: Align::Center, ..style(11.5, 600, theme.text) });
        hits.push(HitRegion { rect: p1, action: Action::Pomodoro(PomodoroAction::Preset(0)), drag: false });

        p.round_rect(p2, 8.0, faint(if is_deep { theme.accent } else { theme.text }, if is_deep { 0x38 } else { BUTTON_ALPHA }));
        p.text("50/10", p2, &TextStyle { align: Align::Center, ..style(11.5, 600, theme.text) });
        hits.push(HitRegion { rect: p2, action: Action::Pomodoro(PomodoroAction::Preset(1)), drag: false });

        let (sessions, minutes) = self.history.today_stats(Day::today());
        let stats = trf("Today: {} · {} min", &[&sessions, &minutes]);
        p.text(&stats, RectF { x: p2.x + p2.w + 8.0, y: ri.y, w: (ri.w - (p2.x + p2.w + 8.0 - ri.x)).max(40.0), h: 24.0 }, &TextStyle { align: Align::Right, ..style(11.5, 500, theme.subtext) });

        // Focus box + Todo picker / Complete / Clear buttons
        let fy = ri.y + 34.0;
        let todo_btn = RectF { x: ri.x + ri.w - 28.0, y: fy, w: 28.0, h: 30.0 };
        p.round_rect(todo_btn, 8.0, faint(if self.picking_todo { theme.accent } else { theme.text }, if self.picking_todo { 0x38 } else { BUTTON_ALPHA }));
        p.icon(GLYPH_TODO, todo_btn, 13.0, theme.text);
        hits.push(HitRegion { rect: todo_btn, action: Action::Pomodoro(PomodoroAction::ToggleTodoPicker), drag: false });

        let mut extra_w = 34.0;
        if self.linked_todo_added_ms.is_some() {
            let done_btn = RectF { x: todo_btn.x - 32.0, y: fy, w: 28.0, h: 30.0 };
            p.round_rect(done_btn, 8.0, faint(theme.accent, 0x38));
            p.icon(GLYPH_DONE, done_btn, 12.0, theme.text);
            hits.push(HitRegion { rect: done_btn, action: Action::Pomodoro(PomodoroAction::CompleteTodo), drag: false });
            extra_w += 32.0;
        } else if !self.focus_text.is_empty() && !self.editing_focus {
            let clr_btn = RectF { x: todo_btn.x - 32.0, y: fy, w: 28.0, h: 30.0 };
            p.round_rect(clr_btn, 8.0, faint(theme.text, BUTTON_ALPHA));
            p.icon(GLYPH_CLEAR, clr_btn, 11.0, theme.subtext);
            hits.push(HitRegion { rect: clr_btn, action: Action::Pomodoro(PomodoroAction::ClearFocus), drag: false });
            extra_w += 32.0;
        }

        let box_r = RectF { x: ri.x, y: fy, w: (ri.w - extra_w).max(60.0), h: 30.0 };
        p.round_rect(box_r, 8.0, faint(theme.text, if self.field.active() { 0x2C } else { BUTTON_ALPHA }));
        if self.editing_focus {
            self.field.draw(p, RectF { x: box_r.x + 10.0, w: box_r.w - 20.0, ..box_r }, tr("What are you focusing on?"), 12.0);
        } else {
            let label = if self.focus_text.is_empty() { tr("What are you focusing on?") } else { self.focus_text.as_str() };
            let col = if self.focus_text.is_empty() { theme.subtext } else { theme.text };
            p.text(label, RectF { x: box_r.x + 10.0, w: box_r.w - 20.0, ..box_r }, &style(12.0, 500, col));
            hits.push(HitRegion { rect: box_r, action: Action::Pomodoro(PomodoroAction::EditFocus), drag: false });
        }

        // Todo picker list (or inline save error)
        if self.picking_todo {
            let mut y = fy + 38.0;
            if self.open_todos.is_empty() {
                p.text(tr("No open tasks in Todo"), RectF { x: ri.x, y, w: ri.w, h: 22.0 }, &style(11.5, 400, theme.subtext));
            } else {
                for (i, todo) in self.open_todos.iter().enumerate() {
                    if y + 24.0 > ri.y + ri.h {
                        break;
                    }
                    let row = RectF { x: ri.x, y, w: ri.w, h: 22.0 };
                    let selected = self.linked_todo_added_ms == Some(todo.added_ms);
                    p.round_rect(row, 6.0, faint(if selected { theme.accent } else { theme.text }, if selected { 0x33 } else { BUTTON_ALPHA }));
                    p.text(&todo.text, RectF { x: row.x + 8.0, w: row.w - 16.0, ..row }, &style(11.5, 500, theme.text));
                    hits.push(HitRegion { rect: row, action: Action::Pomodoro(PomodoroAction::PickTodo(i)), drag: false });
                    y += 25.0;
                }
            }
        } else if let Some(err) = &self.todo_error {
            p.text(err, RectF { x: ri.x, y: fy + 38.0, w: ri.w, h: 32.0 }, &style(11.0, 500, Rgba(0xFF, 0x8A, 0x8A, 0xFF)));
        }
    }
}

impl Panel for PomodoroPanel {
    fn id(&self) -> PanelId {
        PanelId::Pomodoro
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.sync_cfg(ctx);
        if let Some(path) = &self.history_path {
            self.history = History::load(path);
        }
        self.reload_todos();
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.stop_editing();
        self.picking_todo = false;
    }

    fn tick_ms(&self) -> Option<u32> {
        self.pomo.is_running().then_some(TICK_MS)
    }

    fn holds_open(&self) -> bool {
        self.editing_focus
    }

    fn focus_countdown(&self) -> Option<FocusCountdown> {
        if !self.pomo.is_active() {
            return None;
        }
        let now = now_ms();
        Some(FocusCountdown {
            text: left_text(self.pomo.left(now)),
            fraction: self.pomo.fraction(now),
            is_break: self.is_break(),
            running: self.pomo.is_running(),
            glyph: '\u{F272}',
        })
    }

    fn on_char(&mut self, c: char, _ctx: &mut Ctx) -> bool {
        if !self.field.active() {
            return false;
        }
        match c {
            '\r' => self.confirm_focus_edit(),
            '\x1b' => self.stop_editing(),
            c => self.field.type_char(c),
        }
        true
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Pomodoro(pa) = a else { return false };
        match pa {
            PomodoroAction::StartOrPause => {
                self.pomo = self.pomo.start_or_pause(now_ms());
                self.sleeper.sync(self.pomo, ctx.tx.clone());
            }
            PomodoroAction::Reset => {
                self.pomo = self.pomo.reset();
                self.sleeper.cancel();
            }
            PomodoroAction::Skip => {
                self.pomo = self.pomo.skip();
                self.sleeper.cancel();
            }
            PomodoroAction::Preset(idx) => {
                let preset = if *idx == 1 { PRESET_DEEP } else { PRESET_CLASSIC };
                self.pomo = self.pomo.apply_preset(preset);
                self.sleeper.cancel();
            }
            PomodoroAction::EditFocus => {
                self.editing_focus = true;
                self.picking_todo = false;
                self.todo_error = None;
                self.field.text = self.focus_text.clone();
                self.field.focus(ctx.hwnd);
            }
            PomodoroAction::ToggleTodoPicker => {
                self.picking_todo = !self.picking_todo;
                self.todo_error = None;
                if self.picking_todo {
                    self.stop_editing();
                    self.reload_todos();
                }
            }
            PomodoroAction::PickTodo(i) => {
                if let Some(todo) = self.open_todos.get(*i) {
                    self.focus_text = todo.text.clone();
                    self.linked_todo_added_ms = Some(todo.added_ms);
                    self.picking_todo = false;
                    self.todo_error = None;
                }
            }
            PomodoroAction::CompleteTodo => self.complete_linked_todo(ctx),
            PomodoroAction::ClearFocus => {
                self.focus_text.clear();
                self.linked_todo_added_ms = None;
                self.todo_error = None;
            }
        }
        true
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        match e {
            AppEvent::ConfigChanged => {
                self.sync_cfg(ctx);
                true
            }
            AppEvent::TodosChanged => {
                self.reload_todos();
                true
            }
            AppEvent::PomodoroEnded(run) => {
                let Some((next, done)) = self.pomo.ended(*run, now_ms()) else {
                    return false;
                };
                self.pomo = next;
                if done.finished_phase == Phase::Focus {
                    self.record_completed_focus(Day::today(), done.finished_minutes);
                }
                if self.sound {
                    super::chime::play(done.finished_phase == Phase::Focus);
                }
                let title = match done.finished_phase {
                    Phase::Focus => tr("Focus complete").into(),
                    Phase::ShortBreak | Phase::LongBreak => tr("Break over").into(),
                };
                let detail = trf("Next: {} ({} min)", &[&tr(done.next_phase.label()), &done.next_minutes]);
                let waiting = !self.pomo.is_running();
                self.popups.push(PopupKind::Pomodoro { title, detail, waiting });
                self.sleeper.sync(self.pomo, ctx.tx.clone());
                true
            }
            _ => false,
        }
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let left_w = (area.w * 0.44).clamp(180.0, 240.0);
        let left = RectF { x: area.x, y: area.y, w: left_w, h: area.h };
        let right = RectF { x: area.x + left_w + GAP, y: area.y, w: (area.w - left_w - GAP).max(120.0), h: area.h };
        self.draw_ring_column(p, left, hits);
        self.draw_right_column(p, right, hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HWND;

    #[test]
    fn reset_history_is_not_overwritten_when_running_focus_finishes() {
        let file = kept::test_file("pomo-reset-race");
        let day1 = Day { year: 2026, month: 12, day: 1 };
        let day2 = Day { year: 2026, month: 12, day: 2 };
        let mut initial = History::default();
        initial.record_focus(day1, 25);
        initial.save(&file).unwrap();

        let (tx, _rx) = EventSender::new(HWND::default());
        let mut panel = PomodoroPanel::new(tx);
        panel.history_path = Some(file.clone());
        panel.history = History::load(&file);
        assert_eq!(panel.history.today_stats(day1), (1, 25));

        // Simulate Settings resetting history on disk while the timer is running.
        History::default().save(&file).unwrap();

        // Focus completes without reopening the panel: old entry must stay gone.
        panel.record_completed_focus(day2, 25);
        let on_disk = History::load(&file);
        assert_eq!(on_disk.today_stats(day1), (0, 0));
        assert_eq!(on_disk.today_stats(day2), (1, 25));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn confirming_unchanged_focus_box_keeps_linked_todo() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut panel = PomodoroPanel::new(tx);
        panel.focus_text = "Ship release".into();
        panel.linked_todo_added_ms = Some(42);
        panel.editing_focus = true;
        panel.field.text = "Ship release".into();

        panel.confirm_focus_edit();
        assert_eq!(panel.linked_todo_added_ms, Some(42));
        assert_eq!(panel.focus_text, "Ship release");

        // Changing the text unlinks the Todo.
        panel.editing_focus = true;
        panel.field.text = "Different task".into();
        panel.confirm_focus_edit();
        assert_eq!(panel.linked_todo_added_ms, None);
        assert_eq!(panel.focus_text, "Different task");
    }

    #[test]
    fn failed_todo_save_retains_linked_todo_and_focus_text() {
        let dir = std::env::temp_dir().join(format!("pixelperch-pomo-todo-dir-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut panel = PomodoroPanel::new(tx);
        panel.focus_text = "Keep me".into();
        panel.linked_todo_added_ms = Some(99);

        // Passing a directory as the todo file makes load/save fail.
        assert!(!panel.complete_linked_todo_at(&dir));
        assert_eq!(panel.linked_todo_added_ms, Some(99));
        assert_eq!(panel.focus_text, "Keep me");
        assert!(panel.todo_error.is_some());
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    #[ignore]
    fn picture_pomodoro() {
        let (tx, _rx) = EventSender::new(HWND::default());
        let mut p = PomodoroPanel::new(tx);
        p.focus_text = "Write Pomodoro tests".into();
        p.pomo.completed_in_cycle = 2;
        crate::ui::painter::shot::tab(PanelId::Pomodoro, |painter, area, hits| p.draw(painter, area, hits));
    }
}
