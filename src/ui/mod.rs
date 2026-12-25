pub mod components;
mod detail;
mod overview;
pub mod theme;
pub mod widgets;

pub use overview::{FOCUS_TABS, focus_at, gpu_active, neighbor};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::app::{AppState, TAB_LABELS, TABS};
use crate::sys::fans::Fan;
use crate::sys::soc::HardwareMetrics;
use theme::{BRIGHT, COOL, DIM, HOT, WARM, nord_gradient, usage_color};
use widgets::{BrailleChart, ChartMode};

pub(super) const MIB: f64 = 1_048_576.0;
pub(super) const GIB: f64 = 1_073_741_824.0;

pub(super) fn fmt_rate(bps: f64) -> String {
    if bps >= 1e9 {
        format!("{:.2} GB/s", bps / 1e9)
    } else if bps >= 1e6 {
        format!("{:.1} MB/s", bps / 1e6)
    } else if bps >= 1e3 {
        format!("{:.0} KB/s", bps / 1e3)
    } else {
        format!("{bps:.0} B/s")
    }
}

pub(super) fn pressure_color(pressure: &str) -> ratatui::style::Color {
    match pressure {
        "Critical" => HOT,
        "Warning" => WARM,
        "Normal" => COOL,
        _ => DIM,
    }
}

pub(super) fn resolve_power(m: &HardwareMetrics, smc_cpu: Option<f32>) -> (f32, f32, bool, bool) {
    let use_smc_cpu = m.cpu_power <= 0.001 && smc_cpu.is_some();
    let cpu_w = if use_smc_cpu {
        smc_cpu.unwrap_or(0.0)
    } else {
        m.cpu_power
    };
    let cpu_missing = m.cpu_power <= 0.001 && smc_cpu.is_none() && m.sys_power > m.all_power;
    let total_w = if m.cpu_power <= 0.001 && m.sys_power > m.all_power {
        m.sys_power
    } else {
        m.all_power
    };
    (total_w, cpu_w, use_smc_cpu, cpu_missing)
}

/// Horizontal Braille bar painted left-to-right with `nord_gradient()`.
pub(super) fn gradient_braille_bar(filled: usize, bar_w: usize) -> Vec<Span<'static>> {
    let pal = nord_gradient();
    let denom = bar_w.saturating_sub(1).max(1) as f32;
    let mut spans = Vec::with_capacity(filled + 1);
    for i in 0..filled.min(bar_w) {
        spans.push(Span::styled("⣿", Style::new().fg(pal.color_at(i as f32 / denom))));
    }
    let rest = bar_w.saturating_sub(filled);
    if rest > 0 {
        spans.push(Span::styled("⠂".repeat(rest), Style::new().fg(DIM)));
    }
    spans
}

/// Two-line RPM sparkline (one per fan), shared by the Overview card and
/// the Fans detail. Both lines share a max so heights are comparable.
pub(super) fn draw_fan_chart(f: &mut Frame, area: Rect, fans: &[Fan], hist: &[Vec<f32>]) {
    let Some(first) = hist.first() else { return };
    let Some(f0) = fans.first() else { return };
    if area.width < 2 || area.height == 0 {
        return;
    }
    let max = fans.iter().map(|x| x.max).fold(1.0, f32::max);
    let color_of = |h: &[f32], fan_max: f32| {
        let last = h.last().copied().unwrap_or(0.0);
        usage_color((last / fan_max.max(1.0) * 100.0).clamp(0.0, 100.0))
    };
    let mut chart = BrailleChart::new(first, ChartMode::Sparkline)
        .max(max)
        .color(color_of(first, f0.max));
    if let (Some(second), Some(f1)) = (hist.get(1), fans.get(1)) {
        chart = chart.series(second, color_of(second, f1.max));
    }
    chart.render(area, f.buffer_mut());
}

pub fn draw(f: &mut Frame, s: &AppState) {
    let header_h = if s.tab == 0 { 0 } else { 1 };
    let rows = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(f.area());

    // Breadcrumb only when drilled into a detail view; Overview uses full height.
    if s.tab != 0 {
        let crumbs = Line::from(vec![
            Span::styled(" ‹ Overview", Style::new().fg(DIM)),
            Span::styled(" / ", Style::new().fg(DIM)),
            Span::styled(TAB_LABELS[s.tab], Style::new().fg(BRIGHT).bold()),
        ]);
        f.render_widget(Paragraph::new(crumbs), rows[0]);
    }

    let area = rows[1];
    if TABS[s.tab] == "OVERVIEW" {
        overview::draw(f, area, s);
    } else {
        detail::draw(f, area, s);
    }

    let footer = if s.processes.filter_mode {
        Paragraph::new(Line::from(Span::styled(
            " type to filter   Backspace delete   Enter apply   Esc cancel",
            Style::new().fg(DIM),
        )))
    } else if s.tab == 0 {
        let load1 = sysinfo::System::load_average().one;
        let pressure = s
            .collector
            .latest_mem
            .as_ref()
            .map(|a| a.pressure_str())
            .unwrap_or("—");
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" load {load1:.2}"), Style::new().fg(DIM)),
            Span::styled("  ·  pressure ", Style::new().fg(DIM)),
            Span::styled(pressure, Style::new().fg(pressure_color(pressure))),
        ]))
    } else if TABS[s.tab] == "PROCESSES" {
        if let Some((pid, ref name)) = s.processes.confirm_kill {
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" Kill {name} ({pid})?   "),
                    Style::new().fg(WARM).bold(),
                ),
                Span::styled("[y] SIGTERM   ", Style::new().fg(BRIGHT)),
                Span::styled("[K] SIGKILL   ", Style::new().fg(HOT)),
                Span::styled("[n/Esc] cancel", Style::new().fg(DIM)),
            ]))
        } else if let Some((msg, is_err)) = s.processes.active_notice() {
            Paragraph::new(Line::from(Span::styled(
                format!(" {msg}"),
                Style::new().fg(if is_err { WARM } else { COOL }),
            )))
        } else {
            let hint = if s.processes.is_inspecting() {
                if s.processes.tree_mode {
                    " Tab/[ ] field   ←→ tree   p parent   x kill   c copy   o finder   Space pause"
                } else {
                    " Tab/←→ field   p parent   x kill   c copy   o finder   f follow   Space pause"
                }
            } else {
                " t tree   u user   f follow   s sort   x kill   c copy   o finder   Space pause"
            };
            Paragraph::new(Line::from(Span::styled(hint, Style::new().fg(DIM))))
        }
    } else {
        Paragraph::new(Line::from(Span::styled(
            " Esc back",
            Style::new().fg(DIM),
        )))
    };
    f.render_widget(footer, rows[2]);

    // Model name + LIVE / PAUSED in the empty right side of the footer.
    let status_span = if s.processes.paused {
        Span::styled("  PAUSED ", Style::new().fg(WARM).bold())
    } else {
        Span::styled("  LIVE ", Style::new().fg(COOL))
    };
    let meta = vec![
        Span::styled(s.chip_name.clone(), Style::new().fg(BRIGHT).bold()),
        status_span,
    ];
    let meta_width: u16 = meta.iter().map(|sp| sp.content.chars().count() as u16).sum();
    let footer_area = rows[2];
    if meta_width < footer_area.width {
        let meta_area = Rect::new(
            footer_area.right().saturating_sub(meta_width),
            footer_area.y,
            meta_width,
            1,
        );
        f.render_widget(Paragraph::new(Line::from(meta)), meta_area);
    }

    // Focus is drawn as an accent border by the widgets themselves,
    // so the panel title stays readable.
}
