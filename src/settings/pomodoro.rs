//! Pomodoro analytics dashboard card in Settings: 7-day bar chart,
//! 30-day activity heatmap, daily goal progress, KPI tiles, and reset.

use super::widgets::{INSET, Pointer, R_CONTROL, R_INNER, faint, ink, is_light, lit};
use crate::calendar::dates::Day;
use crate::config::Rgba;
use crate::i18n::{tr, trf};
use crate::layout::RectF;
use crate::pomodoro::history::{Analytics, History, format_duration, heatmap_level, weekday_short};
use crate::ui::painter::{Align, Painter, TextStyle};

const CARD_H: f32 = 358.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Range30(bool),
    Reset,
}

pub fn height() -> f32 {
    CARD_H
}

fn style(size: f32, weight: u16, color: Rgba) -> TextStyle {
    TextStyle { size, weight, color, ..TextStyle::default() }
}

fn heat_color(accent: Rgba, level: u8) -> Rgba {
    match level {
        0 => faint(0x14),
        1 => Rgba(accent.0, accent.1, accent.2, 0x45),
        2 => Rgba(accent.0, accent.1, accent.2, 0x7A),
        3 => Rgba(accent.0, accent.1, accent.2, 0xB5),
        _ => accent,
    }
}

fn header_rects(x: f32, y: f32, w: f32, reset_pref_w: f32) -> (RectF, RectF, RectF) {
    const GAP: f32 = 6.0;
    const H: f32 = 28.0;
    const PREF_SEG: f32 = 84.0;
    if 2.0 * PREF_SEG + 2.0 * GAP + reset_pref_w <= w {
        let b7 = RectF { x, y, w: PREF_SEG, h: H };
        let b30 = RectF { x: x + PREF_SEG + GAP, y, w: PREF_SEG, h: H };
        let b_reset = RectF { x: x + w - reset_pref_w, y, w: reset_pref_w, h: H };
        (b7, b30, b_reset)
    } else {
        // Wrap the Reset button onto its own line so neither it nor the 7/30 pills get cramped.
        let seg_w = PREF_SEG.min(((w - GAP) / 2.0).max(0.0));
        let b7 = RectF { x, y, w: seg_w, h: H };
        let b30 = RectF { x: x + seg_w + GAP, y, w: seg_w, h: H };
        let reset_w = reset_pref_w.min(w);
        let b_reset = RectF { x, y: y + H + GAP, w: reset_w, h: H };
        (b7, b30, b_reset)
    }
}

pub fn draw(
    p: &mut Painter,
    ptr: &Pointer,
    r: RectF,
    history: &History,
    daily_goal: u32,
    range_30: bool,
    confirm_reset: bool,
    hits: &mut Vec<(RectF, Hit)>,
) {
    let accent = p.theme.accent;
    let goal = daily_goal.max(1);
    let a = history.analytics(Day::today(), if range_30 { 30 } else { 7 });
    let x = r.x + INSET;
    let w = (r.w - 2.0 * INSET).max(120.0);

    // Row 1: 7 Days / 30 Days segmented toggle + Reset history button (below "Focus analytics" label)
    let y1 = r.y + 46.0;
    let warn = if is_light() { Rgba(0xC4, 0x2B, 0x1C, 0xFF) } else { Rgba(0xFF, 0x8A, 0x8A, 0xFF) };
    let reset_label = if confirm_reset { tr("Click again to reset") } else { tr("Reset history") };
    let reset_w = (p.text_width(reset_label, &style(12.0, 500, ink())).ceil() + 24.0).clamp(104.0, 190.0);
    let (b7, b30, b_reset) = header_rects(x, y1, w, reset_w);
    let wrap_dy = b_reset.y - y1;
    draw_pill(p, ptr, b7, tr("7 Days"), !range_30, accent, Hit::Range30(false), hits);
    draw_pill(p, ptr, b30, tr("30 Days"), range_30, accent, Hit::Range30(true), hits);

    let reset_fill = if confirm_reset { Rgba(warn.0, warn.1, warn.2, 0x38) } else { lit(0x14, ptr.look(b_reset)) };
    p.round_rect(b_reset, R_CONTROL, reset_fill);
    p.text(reset_label, b_reset, &TextStyle { align: Align::Center, ..style(12.0, 500, if confirm_reset { warn } else { ink() }) });
    hits.push((b_reset, Hit::Reset));

    // Row 2: Daily goal progress bar
    let y2 = r.y + 84.0 + wrap_dy;
    p.text(tr("Daily goal"), RectF { x, y: y2, w: w * 0.5, h: 18.0 }, &style(12.5, 500, ink()));
    let goal_text = trf("{} / {} sessions", &[&a.today_sessions, &goal]);
    p.text(&goal_text, RectF { x: x + w * 0.5, y: y2, w: w * 0.5, h: 18.0 }, &TextStyle { align: Align::Right, ..style(12.0, 500, faint(0xAA)) });
    let track = RectF { x, y: y2 + 24.0, w, h: 8.0 };
    p.round_rect(track, 4.0, faint(0x16));
    let frac = (a.today_sessions as f32 / goal as f32).clamp(0.0, 1.0);
    if frac > 0.0 {
        let bar_col = if a.today_sessions >= goal { accent } else { Rgba(accent.0, accent.1, accent.2, 0xCC) };
        p.round_rect(RectF { w: (track.w * frac).max(8.0), ..track }, 4.0, bar_col);
    }

    // Row 3: 4 KPI tiles
    let y3 = r.y + 130.0 + wrap_dy;
    let gap = 8.0;
    let tile_w = (w - 3.0 * gap) / 4.0;
    let kpis = [
        (tr("Today"), format!("{} / {}", a.today_sessions, goal)),
        (tr("Total sessions"), a.total_sessions.to_string()),
        (tr("Focus time"), format_duration(a.total_minutes)),
        (tr("Streak"), trf("{} d", &[&a.streak_days])),
    ];
    for (i, (label, val)) in kpis.iter().enumerate() {
        let tr_rect = RectF { x: x + i as f32 * (tile_w + gap), y: y3, w: tile_w, h: 58.0 };
        p.round_rect(tr_rect, R_CONTROL, faint(0x0C));
        p.text(label, RectF { x: tr_rect.x + 10.0, y: tr_rect.y + 8.0, w: tr_rect.w - 20.0, h: 16.0 }, &style(11.0, 400, faint(0x98)));
        p.text(val, RectF { x: tr_rect.x + 10.0, y: tr_rect.y + 26.0, w: tr_rect.w - 20.0, h: 24.0 }, &style(16.0, 700, ink()));
    }

    // Row 4: 7-day bar chart OR 30-day heatmap
    let y4 = r.y + 200.0 + wrap_dy;
    let chart_r = RectF { x, y: y4, w, h: 144.0 };
    p.round_rect(chart_r, R_CONTROL, faint(0x0A));
    if !range_30 {
        draw_bar_chart(p, chart_r, &a, accent);
    } else {
        draw_heatmap(p, chart_r, &a, goal, accent);
    }
}

fn draw_pill(p: &mut Painter, ptr: &Pointer, r: RectF, label: &str, active: bool, accent: Rgba, hit: Hit, hits: &mut Vec<(RectF, Hit)>) {
    let fill = if active { Rgba(accent.0, accent.1, accent.2, 0x3A) } else { lit(0x14, ptr.look(r)) };
    p.round_rect(r, R_CONTROL, fill);
    if active {
        p.round_rect_stroke(r, R_CONTROL, 1.0, accent);
    }
    p.text(label, r, &TextStyle { align: Align::Center, ..style(12.0, if active { 600 } else { 400 }, if active { accent } else { ink() }) });
    hits.push((r, hit));
}

fn draw_bar_chart(p: &mut Painter, r: RectF, a: &Analytics, accent: Rgba) {
    let pad = 12.0;
    p.text(tr("Last 7 days"), RectF { x: r.x + pad, y: r.y + 8.0, w: r.w - 2.0 * pad, h: 16.0 }, &style(11.5, 600, faint(0xB0)));

    let n = a.points.len().max(1);
    let max_min = a.points.iter().map(|pt| pt.minutes).max().unwrap_or(0).max(25) as f32;
    let area_w = r.w - 2.0 * pad;
    let col_w = area_w / n as f32;
    let bar_w = (col_w * 0.44).clamp(14.0, 32.0);
    let bar_top = r.y + 44.0;
    let bar_max_h = 68.0;

    for (i, pt) in a.points.iter().enumerate() {
        let cx = r.x + pad + (i as f32 + 0.5) * col_w;
        let is_today = i + 1 == n;
        let val_str = if pt.minutes > 0 { format!("{}m", pt.minutes) } else { "0".into() };
        p.text(&val_str, RectF { x: cx - col_w / 2.0, y: r.y + 27.0, w: col_w, h: 14.0 }, &TextStyle { align: Align::Center, ..style(10.0, 500, if pt.minutes > 0 { ink() } else { faint(0x60) }) });

        let h = if pt.minutes > 0 { ((pt.minutes as f32 / max_min) * bar_max_h).max(6.0) } else { 4.0 };
        let bx = cx - bar_w / 2.0;
        let by = bar_top + (bar_max_h - h);
        let col = if pt.minutes == 0 {
            faint(0x18)
        } else if is_today {
            accent
        } else {
            Rgba(accent.0, accent.1, accent.2, 0x99)
        };
        p.round_rect(RectF { x: bx, y: by, w: bar_w, h }, R_INNER, col);

        let wd = weekday_short(pt.day);
        p.text(wd, RectF { x: cx - col_w / 2.0, y: bar_top + bar_max_h + 6.0, w: col_w, h: 16.0 }, &TextStyle { align: Align::Center, ..style(10.5, if is_today { 600 } else { 400 }, if is_today { accent } else { faint(0x90) }) });
    }
}

fn draw_heatmap(p: &mut Painter, r: RectF, a: &Analytics, goal: u32, accent: Rgba) {
    let pad = 12.0;
    p.text(tr("Last 30 days"), RectF { x: r.x + pad, y: r.y + 8.0, w: r.w * 0.5, h: 16.0 }, &style(11.5, 600, faint(0xB0)));

    // Compact legend on top-right
    let leg_x = r.x + r.w - pad - 122.0;
    p.text(tr("Less"), RectF { x: leg_x, y: r.y + 8.0, w: 32.0, h: 16.0 }, &TextStyle { align: Align::Right, ..style(10.0, 400, faint(0x88)) });
    for lvl in 0..=4u8 {
        p.round_rect(RectF { x: leg_x + 36.0 + f32::from(lvl) * 12.0, y: r.y + 11.0, w: 9.0, h: 9.0 }, 2.0, heat_color(accent, lvl));
    }
    p.text(tr("More"), RectF { x: leg_x + 98.0, y: r.y + 8.0, w: 32.0, h: 16.0 }, &style(10.0, 400, faint(0x88)));

    // 10 columns x 3 rows grid
    let cols = 10usize;
    let rows = 3usize;
    let gap = 6.0;
    let grid_w = r.w - 2.0 * pad;
    let cell_w = ((grid_w - (cols - 1) as f32 * gap) / cols as f32).max(12.0);
    let cell_h = ((r.h - 44.0 - (rows - 1) as f32 * gap) / rows as f32).clamp(16.0, 28.0);
    let start_y = r.y + 32.0;
    let n = a.points.len();

    for (i, pt) in a.points.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let cx = r.x + pad + col as f32 * (cell_w + gap);
        let cy = start_y + row as f32 * (cell_h + gap);
        let cell = RectF { x: cx, y: cy, w: cell_w, h: cell_h };
        let lvl = heatmap_level(pt.sessions, goal);
        p.round_rect(cell, R_INNER, heat_color(accent, lvl));
        if i + 1 == n {
            p.round_rect_stroke(cell, R_INNER, 1.0, faint(0x90));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_rects_never_overlap_or_cramp_at_narrow_widths() {
        for w in [120.0, 180.0, 220.0, 270.0, 278.0, 420.0] {
            for reset_w in [104.0, 150.0, 190.0] {
                let (b7, b30, b_reset) = header_rects(16.0, 46.0, w, reset_w);
                assert!(b7.x + b7.w <= b30.x, "w={w}, reset_w={reset_w}: b7 overlaps b30");
                let same_row = (b_reset.y - b30.y).abs() < 0.01;
                if same_row {
                    assert!(b30.x + b30.w <= b_reset.x, "w={w}, reset_w={reset_w}: b30 overlaps reset");
                } else {
                    assert!(b_reset.y >= b30.y + b30.h, "w={w}, reset_w={reset_w}: wrapped reset overlaps row 1");
                }
                assert!((b_reset.w - reset_w.min(w)).abs() < 0.01, "w={w}, reset_w={reset_w}: reset button cramped to {}", b_reset.w);
                assert!(b_reset.x + b_reset.w <= 16.0 + w + 0.01);
            }
        }
    }
}
