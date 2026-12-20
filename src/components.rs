// Reusable chart components shared by all tabs.
// CPU tab is the reference implementation; GPU/MEM/POWER/THERMALS reuse these.
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use crate::theme::{ACCENT, BORDER_NORMAL, BRIGHT, DIM, HOT, TITLE};
use crate::theme::{cpu_palette, io_palette, power_palette, temp_palette, usage_color};
use crate::widgets::{BrailleChart, ChartMode};

pub fn panel(title: &str) -> Block<'_> {
    panel_focused(title, false)
}

/// Same panel, accent border when focused. Title stays on the border either way.
pub fn panel_focused(title: &str, focused: bool) -> Block<'_> {
    let border = if focused { ACCENT } else { BORDER_NORMAL };
    let block = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(border))
        .title(Span::styled(format!(" {title} "), Style::new().fg(TITLE)));
    if focused {
        block.title_top(
            Line::from(Span::styled(" Enter ▸ ", Style::new().fg(ACCENT))).right_aligned(),
        )
    } else {
        block
    }
}

#[derive(Clone, Copy)]
pub enum HistoryKind {
    Usage,   // 0-100 filled area, Nord green->red
    Power,   // centered wave, Nord teal->red
    Temp,    // Nord blue->red filled area
    Io,      // calm Nord Frost filled area (network / disk / memory)
}

pub fn history(area: Rect, buf: &mut Buffer, data: &[f32], max: f32, kind: HistoryKind) {
    match kind {
        HistoryKind::Usage => {
            let pal = cpu_palette();
            BrailleChart::new(data, ChartMode::FilledArea).max(max).palette(&pal).render(area, buf);
        }
        HistoryKind::Power => {
            let pal = power_palette();
            BrailleChart::new(data, ChartMode::CenteredWave).max(max).palette(&pal).render(area, buf);
        }
        HistoryKind::Temp => {
            let pal = temp_palette();
            BrailleChart::new(data, ChartMode::FilledArea).max(max).palette(&pal).render(area, buf);
        }
        HistoryKind::Io => {
            let pal = io_palette();
            BrailleChart::new(data, ChartMode::FilledArea).max(max).palette(&pal).render(area, buf);
        }
    }
}

/// Mini stat panel, calm: big soft-white value + dim detail. Used by OVERVIEW.
/// Color lives in the detail tabs, not here. `focused` lights the border.
pub fn stat(
    frame: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    big: String,
    small: String,
    focused: bool,
) {
    let b = panel_focused(title, focused);
    let inner = b.inner(area);
    frame.render_widget(b, area);
    use ratatui::widgets::Paragraph;
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(big, Style::new().fg(BRIGHT).bold())),
            Line::from(Span::styled(small, Style::new().fg(DIM))),
        ]),
        inner,
    );
}

pub fn overview_chart(frame: &mut ratatui::Frame, area: Rect, title: &str, value: String, data: &[f32], max: f32, kind: HistoryKind, focused: bool) {
    if area.width < 4 || area.height < 3 { return; }
    let block = panel_focused(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 { return; }
    frame.render_widget(ratatui::widgets::Paragraph::new(value).style(Style::new().fg(BRIGHT).bold()),
        Rect::new(inner.x, inner.y, inner.width, 1));
    if inner.height > 1 {
        history(Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1), frame.buffer_mut(), data, max, kind);
    }
}

pub fn mini_history(frame: &mut ratatui::Frame, area: Rect, data: &[f32], max: f32, kind: HistoryKind) {
    if area.height < 3 {
        return;
    }
    let inner = panel("").inner(area);
    if inner.height > 2 {
        let chart = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);
        history(chart, frame.buffer_mut(), data, max, kind);
    }
}

/// Stacked filled Braille area inside a stat card. Draws 3 continuous layers
/// bottom-to-top (`layers[0]` at the bottom, `layers[2]` on top) with no gaps
/// between them so their sum forms a single cohesive graph.
pub fn stacked_mini_history(
    frame: &mut ratatui::Frame,
    area: Rect,
    layers: [(&[f32], ratatui::style::Color); 3],
    max: f32,
) {
    if area.height < 3 || max <= 0.0 {
        return;
    }
    let inner = panel("").inner(area);
    if inner.height <= 2 || inner.width == 0 {
        return;
    }
    let chart = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);
    let cw = chart.width as usize;
    let ch = chart.height as usize;
    let len = layers[0].0.len().min(layers[1].0.len()).min(layers[2].0.len());
    if len < 2 || cw == 0 || ch == 0 {
        return;
    }
    let total_dots_y = ch * 4;
    let cells_to_show = cw.min(len - 1);
    let cell_offset = cw - cells_to_show;
    let pair_start = (len - 1) - cells_to_show;

    let mut canvas = crate::widgets::braille::BrailleCanvas::new(chart.width, chart.height);
    let mut cell_l1 = vec![0.0f32; cw];
    let mut cell_l2 = vec![0.0f32; cw];

    for i in 0..cells_to_show {
        let cell_x = cell_offset + i;
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        for sub in 0..2 {
            let idx = pair_start + i + sub;
            let v0 = layers[0].0[idx].max(0.0);
            let v1 = layers[1].0[idx].max(0.0);
            let v2 = layers[2].0[idx].max(0.0);
            let total = (v0 + v1 + v2).clamp(0.0, max);
            let height_dots = ((total / max * total_dots_y as f32).round() as usize).max(1);
            let dx = cell_x * 2 + sub;
            for k in 0..height_dots {
                canvas.set_dot(dx, total_dots_y - 1 - k);
            }
            s1 += v0;
            s2 += v0 + v1;
        }
        cell_l1[cell_x] = (s1 / 2.0) / max;
        cell_l2[cell_x] = (s2 / 2.0) / max;
    }

    canvas.paint_cells(|cx, cy| {
        let y_mid = 1.0 - (cy as f32 + 0.5) / ch.max(1) as f32;
        if y_mid <= cell_l1[cx] {
            layers[0].1
        } else if y_mid <= cell_l2[cx] {
            layers[1].1
        } else {
            layers[2].1
        }
    });
    canvas.render(chart, frame.buffer_mut());
}

/// Per-core grid, 2 columns. Each row: label + Braille line + %.
/// Shared by CPU tab now; PROCESSES-per-core later can reuse.
pub fn per_core_grid(
    area: Rect,
    buf: &mut Buffer,
    labels: &[String],
    usages: &[f32],
    histories: &[Vec<f32>],
) {
    let cols =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area);
    let n = labels.len().max(usages.len());
    let per_col = n.div_ceil(2).max(1);
    for col in 0..2 {
        let rows_needed = per_col.min(cols[col].height as usize);
        if rows_needed == 0 {
            continue;
        }
        let rr =
            Layout::vertical(vec![Constraint::Length(1); rows_needed]).split(cols[col]);
        for row in 0..rows_needed {
            let idx = col * per_col + row;
            if idx >= n {
                break;
            }
            let label = labels.get(idx).map(String::as_str).unwrap_or("?");
            let usage = usages.get(idx).copied().unwrap_or(0.0);
            let hist: &[f32] = histories.get(idx).map(Vec::as_slice).unwrap_or(&[]);
            let inner = Layout::horizontal([
                Constraint::Length(4),
                Constraint::Fill(1),
                Constraint::Length(6),
            ])
            .split(rr[row]);
            Line::from(Span::styled(label.to_string(), Style::new().fg(DIM))).render(inner[0], buf);
            BrailleChart::new(hist, ChartMode::Sparkline)
                .max(100.0)
                .color(usage_color(usage))
                .render(inner[1], buf);
            Line::from(Span::styled(
                format!("{usage:>5.1}%"),
                Style::new().fg(if usage > 80.0 { HOT } else { BRIGHT }),
            ))
            .render(inner[2], buf);
        }
    }
}
