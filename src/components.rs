// Reusable chart components shared by all tabs.
// CPU tab is the reference implementation; GPU/MEM/POWER/THERMALS reuse these.
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use std::sync::OnceLock;

use crate::theme::{ACCENT, BORDER_NORMAL, BRIGHT, DIM, HOT, TITLE, GradientPalette};
use crate::theme::{cpu_palette, memory_palette, power_palette, temp_palette, usage_color};
use crate::widgets::{BrailleChart, ChartMode, GradientGauge};

pub fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(BORDER_NORMAL))
        .title(Span::styled(format!(" {title} "), Style::new().fg(TITLE)))
}

static CPU_PAL: OnceLock<GradientPalette> = OnceLock::new();
static MEM_PAL: OnceLock<GradientPalette> = OnceLock::new();
static PWR_PAL: OnceLock<GradientPalette> = OnceLock::new();

pub fn gauge(area: Rect, buf: &mut Buffer, ratio: f32, label: String, kind: GaugeKind) {
    let pal: &'static GradientPalette = match kind {
        GaugeKind::Cpu => CPU_PAL.get_or_init(cpu_palette),
        GaugeKind::Memory => MEM_PAL.get_or_init(memory_palette),
        GaugeKind::Power => PWR_PAL.get_or_init(power_palette),
    };
    GradientGauge::new(ratio.clamp(0.0, 1.0), label, pal).render(area, buf);
}

#[derive(Clone, Copy)]
pub enum GaugeKind {
    Cpu,
    Memory,
    Power,
}

#[derive(Clone, Copy)]
pub enum HistoryKind {
    Usage,   // 0-100 filled area, green->red
    Memory,  // cyan->purple filled area
    Power,   // centered wave
    Temp,    // blue->red filled area
}

pub fn history(area: Rect, buf: &mut Buffer, data: &[f32], max: f32, kind: HistoryKind) {
    match kind {
        HistoryKind::Usage => {
            let pal = cpu_palette();
            BrailleChart::new(data, ChartMode::FilledArea).max(max).palette(&pal).render(area, buf);
        }
        HistoryKind::Memory => {
            let pal = memory_palette();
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
    }
}

/// Two gauges side by side with a gap: (label, ratio) x 2. Used by CPU E/P.
pub fn dual_gauge(area: Rect, buf: &mut Buffer, a: (&str, f32), b: (&str, f32), kind: GaugeKind) {
    let cols = Layout::horizontal([
        Constraint::Percentage(48),
        Constraint::Length(4),
        Constraint::Percentage(48),
    ])
    .split(area);
    gauge(cols[0], buf, a.1, format!("{} {:.0}%", a.0, a.1 * 100.0), kind);
    gauge(cols[2], buf, b.1, format!("{} {:.0}%", b.0, b.1 * 100.0), kind);
}

/// Mini stat panel, calm: big soft-white value + dim detail. Used by OVERVIEW.
/// Color lives in the detail tabs, not here.
/// `focused` lights the border so the card reads as selectable.
pub fn stat(
    frame: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    big: String,
    small: String,
    focused: bool,
) {
    use ratatui::widgets::Paragraph;
    let border = if focused { ACCENT } else { BORDER_NORMAL };
    let title_style = if focused { Style::new().fg(BRIGHT).bold() } else { Style::new().fg(TITLE) };
    let b = Block::bordered()
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(border))
        .title(Span::styled(format!(" {title} "), title_style));
    let inner = b.inner(area);
    frame.render_widget(b, area);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(big, Style::new().fg(BRIGHT).bold())),
            Line::from(Span::styled(small, Style::new().fg(DIM))),
        ]),
        inner,
    );
}

pub fn overview_chart(frame: &mut ratatui::Frame, area: Rect, title: &str, value: String, data: &[f32], max: f32, kind: HistoryKind) {
    if area.width < 4 || area.height < 3 { return; }
    let block = panel(title);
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
