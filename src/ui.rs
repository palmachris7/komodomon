use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget};

use crate::app::{AppState, TAB_LABELS, TABS};
use crate::components::{self, HistoryKind};
use crate::fan::Fan;
use crate::theme::{BORDER_NORMAL, BRIGHT, DIM, WARM, temp_color, usage_color};

/// Threshold (%) above which the GPU card appears dynamically in Overview.
/// Set high enough to ignore brief macOS WindowServer/UI spikes.
const GPU_ACTIVE_PCT: f32 = 20.0;

pub fn gpu_active(s: &AppState) -> bool {
    let now = s
        .collector
        .latest
        .as_ref()
        .map(|m| m.gpu_usage.1 * 100.0)
        .unwrap_or(0.0);
    if now >= GPU_ACTIVE_PCT {
        return true;
    }
    // Short hysteresis window so a brief burst doesn't flicker the layout.
    s.collector
        .history
        .gpu
        .to_vec()
        .into_iter()
        .rev()
        .take(12)
        .any(|v| v >= GPU_ACTIVE_PCT)
}

/// Overview grid regions, shared by drawing and hit-testing.
/// All 3 rows share a clean 65% / 35% right-column split.
/// Row 0 is `CPU | Thermals` when GPU is idle, or `CPU | GPU | Thermals`
/// when GPU usage is >= 5%.
pub struct OverviewLayout {
    /// CPU, Thermals, RAM, Power.
    pub cards: [ratatui::layout::Rect; 4],
    /// Present only when GPU is active (>= 5% recently).
    pub gpu: Option<ratatui::layout::Rect>,
    pub processes: ratatui::layout::Rect,
    pub network: ratatui::layout::Rect,
    pub disk: ratatui::layout::Rect,
}

/// Overview focus order -> detail tab index.
/// 0=CPU, 1=Thermals, 2=RAM, 3=Power, 4=Processes, 5=Network, 6=Disk, 7=GPU (dynamic).
pub const FOCUS_TABS: [usize; 8] = [1, 7, 3, 4, 8, 5, 6, 2];

pub fn overview_layout(area: ratatui::layout::Rect, show_gpu: bool) -> OverviewLayout {
    let card_height = if area.height >= 22 {
        (area.height / 4).clamp(7, 14)
    } else {
        area.height / 2
    };
    let rows = Layout::vertical([
        Constraint::Length(card_height),
        Constraint::Length(card_height),
        Constraint::Min(0),
    ])
    .split(area);
    let top_cols = Layout::horizontal([Constraint::Percentage(65), Constraint::Min(0)])
        .split(rows[0]);
    let (cpu, gpu, thermals) = if show_gpu {
        let left = Layout::horizontal([Constraint::Percentage(60), Constraint::Min(0)])
            .split(top_cols[0]);
        (left[0], Some(left[1]), top_cols[1])
    } else {
        (top_cols[0], None, top_cols[1])
    };
    let mid = Layout::horizontal([Constraint::Percentage(65), Constraint::Min(0)])
        .split(rows[1]);
    let mut processes = ratatui::layout::Rect::default();
    let mut network = ratatui::layout::Rect::default();
    let mut disk = ratatui::layout::Rect::default();
    if rows[2].height >= 4 {
        let sections =
            Layout::horizontal([Constraint::Percentage(65), Constraint::Min(0)]).split(rows[2]);
        processes = sections[0];
        let chart_rows =
            Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(sections[1]);
        network = chart_rows[0];
        disk = chart_rows[1];
    }
    OverviewLayout {
        cards: [cpu, thermals, mid[0], mid[1]],
        gpu,
        processes,
        network,
        disk,
    }
}

/// Focused overview cell for a keyboard position (0..=7).
#[cfg(test)]
pub fn focus_rect(focus: usize, area: ratatui::layout::Rect, show_gpu: bool) -> ratatui::layout::Rect {
    let l = overview_layout(area, show_gpu);
    match focus {
        0..=3 => l.cards[focus],
        4 => l.processes,
        5 => l.network,
        6 => l.disk,
        _ => l.gpu.unwrap_or_default(),
    }
}

const MIB: f64 = 1_048_576.0;
const GIB: f64 = 1_073_741_824.0;

/// First visible row of a list of `visible` rows that keeps `selected` on screen.
/// Moves the selection within the current window before scrolling.
fn scroll_offset(selected: usize, current: usize, visible: usize) -> usize {
    if visible == 0 {
        return selected;
    }
    if selected < current {
        selected
    } else if selected >= current + visible {
        selected - visible + 1
    } else {
        current
    }
}

/// Explicit directional navigation over the Overview grid.
///
/// ```text
/// [0: CPU ] ([7: GPU]) [1: Thermals]
/// [2: RAM            ] [3: Power   ]
/// [4: Processes      ] [5: Network ]
///                      [6: Disk    ]
/// ```
pub fn neighbor(focus: usize, dx: i32, dy: i32, show_gpu: bool) -> usize {
    let focus = if focus == 7 && !show_gpu { 0 } else { focus };
    match (focus, dx, dy) {
        // Row 0: CPU, optional GPU (7), Thermals
        (0, 1, 0) => if show_gpu { 7 } else { 1 },
        (0, 0, 1) => 2,
        (7, -1, 0) => 0,
        (7, 1, 0) => 1,
        (7, 0, 1) => 2,
        (1, -1, 0) => if show_gpu { 7 } else { 0 },
        (1, 0, 1) => 3,
        // Row 1: RAM, Power
        (2, 1, 0) => 3,
        (2, 0, -1) => 0,
        (2, 0, 1) => 4,
        (3, -1, 0) => 2,
        (3, 0, -1) => 1,
        (3, 0, 1) => 5,
        // Row 2: Processes, Network / Disk
        (4, 1, 0) => 5,
        (4, 0, -1) => 2,
        (5, -1, 0) => 4,
        (5, 0, -1) => 3,
        (5, 0, 1) => 6,
        (6, -1, 0) => 4,
        (6, 0, -1) => 5,
        _ => focus,
    }
}

fn fmt_rate(bps: f64) -> String {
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

fn pressure_color(pressure: &str) -> ratatui::style::Color {
    match pressure {
        "Critical" => crate::theme::HOT,
        "Warning" => WARM,
        "Normal" => crate::theme::COOL,
        _ => DIM,
    }
}

fn resolve_power(m: &macmon::Metrics, smc_cpu: Option<f32>) -> (f32, f32, bool, bool) {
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

fn detail_sections(inner: Rect) -> [Rect; 3] {
    let v = Layout::vertical([
        Constraint::Length(2),
        Constraint::Percentage(55),
        Constraint::Min(4),
    ])
    .split(inner);
    [v[0], v[1], v[2]]
}

/// Overview cell under (x, y), if any.
pub fn focus_at(x: u16, y: u16, area: ratatui::layout::Rect, show_gpu: bool) -> Option<usize> {
    let l = overview_layout(area, show_gpu);
    let hit = |r: &ratatui::layout::Rect| r.width > 0 && r.height > 0 && r.contains((x, y).into());
    if let Some(i) = l.cards.iter().position(hit) {
        return Some(i);
    }
    if l.gpu.as_ref().is_some_and(hit) {
        Some(7)
    } else if hit(&l.processes) {
        Some(4)
    } else if hit(&l.network) {
        Some(5)
    } else if hit(&l.disk) {
        Some(6)
    } else {
        None
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn scroll_keeps_selection_on_screen() {
        assert_eq!(scroll_offset(0, 0, 10), 0);
        assert_eq!(scroll_offset(9, 0, 10), 0);
        assert_eq!(scroll_offset(10, 0, 10), 1);
        assert_eq!(scroll_offset(25, 10, 10), 16);
        // Moving up within the window does not scroll until reaching the top row.
        assert_eq!(scroll_offset(15, 10, 10), 10);
        assert_eq!(scroll_offset(9, 10, 10), 9);
        // Degenerate: no room for rows.
        assert_eq!(scroll_offset(5, 0, 0), 5);
    }

    #[test]
    fn overview_boxes_stay_inside_the_area() {
        for (w, h) in [(80, 24), (120, 40), (40, 12)] {
            let area = Rect::new(0, 0, w, h);
            for show_gpu in [false, true] {
                let l = overview_layout(area, show_gpu);
                for card in l.cards {
                    assert!(card.right() <= area.right() && card.bottom() <= area.bottom());
                }
                if let Some(gpu) = l.gpu {
                    assert!(gpu.right() <= area.right() && gpu.bottom() <= area.bottom());
                }
            }
        }
    }

    #[test]
    fn neighbor_follows_the_stacked_right_column() {
        assert_eq!(neighbor(0, 1, 0, false), 1); // CPU -> Thermals
        assert_eq!(neighbor(0, 1, 0, true), 7); // CPU -> GPU (when active)
        assert_eq!(neighbor(7, 1, 0, true), 1); // GPU -> Thermals
        assert_eq!(neighbor(7, -1, 0, true), 0); // GPU -> CPU
        assert_eq!(neighbor(7, 0, 1, true), 2); // GPU -> RAM
        assert_eq!(neighbor(0, 0, 1, false), 2); // CPU -> RAM
        assert_eq!(neighbor(4, 0, -1, false), 2); // Processes -> RAM
        assert_eq!(neighbor(2, 0, -1, false), 0); // RAM -> CPU
        assert_eq!(neighbor(2, 1, 0, false), 3); // RAM -> Power
        assert_eq!(neighbor(3, 0, -1, false), 1); // Power -> Thermals
        assert_eq!(neighbor(5, 0, 1, false), 6); // Network -> Disk
        assert_eq!(neighbor(6, 0, -1, false), 5); // Disk -> Network
        assert_eq!(neighbor(5, 0, -1, false), 3); // Network -> Power
        assert_eq!(neighbor(6, -1, 0, false), 4); // Disk -> Processes
    }

    #[test]
    fn focus_at_matches_every_cell() {
        let area = Rect::new(0, 0, 100, 30);
        for focus in 0..7 {
            let r = focus_rect(focus, area, false);
            if r.width > 0 && r.height > 0 {
                assert_eq!(focus_at(r.x, r.y, area, false), Some(focus));
            }
        }
        let g = focus_rect(7, area, true);
        assert_eq!(focus_at(g.x, g.y, area, true), Some(7));
    }
}

/// Two-line RPM sparkline (one per fan), shared by the Overview card and
/// the Fans detail. Both lines share a max so heights are comparable.
fn draw_fan_chart(f: &mut Frame, area: Rect, fans: &[crate::fan::Fan], hist: &[Vec<f32>]) {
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
    let mut chart = crate::widgets::BrailleChart::new(first, crate::widgets::ChartMode::Sparkline)
        .max(max)
        .color(color_of(first, f0.max));
    if let (Some(second), Some(f1)) = (hist.get(1), fans.get(1)) {
        chart = chart.series(second, color_of(second, f1.max));
    }
    chart.render(area, f.buffer_mut());
}

/// `overview_chart`, but the chart carries one RPM line per fan instead of a
/// single series. Same box, title and value line, so Thermals reads like CPU.
/// One fan as macfan draws it: border thickens for the selected fan, the bar spans
/// the firmware band `min..max` so an idle fan reads as empty and full blast as
/// full, and the window's net move is kept from the old summary line.
fn fan_box(f: &mut Frame, area: Rect, fan: &Fan, hist: &[f32]) {
    if area.width < 24 || area.height < 4 {
        return;
    }
    let mode = crate::fans::FanTelemetry::mode_str(fan);
    let manual = mode == "MANUAL";
    let block = Block::bordered()
        .border_style(Style::new().fg(BORDER_NORMAL))
        .title(Line::from(vec![
            Span::styled(format!(" {} ", fan.name), Style::new().fg(BRIGHT).bold()),
            Span::styled(format!(" {mode} "), Style::new().fg(if manual { WARM } else { DIM })),
        ]));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let avg = if hist.is_empty() {
        fan.actual
    } else {
        hist.iter().sum::<f32>() / hist.len() as f32
    };
    // Net move across the window, not against its own average.
    let delta = fan.actual - hist.first().copied().unwrap_or(fan.actual);
    let (trend, trend_color) = if hist.len() < 3 || delta.abs() < 25.0 {
        ("steady", DIM)
    } else if delta > 0.0 {
        ("rising", WARM)
    } else {
        ("falling", crate::theme::COOL)
    };

    let target_color = if manual { WARM } else { DIM };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("{:>5.0}", fan.actual), Style::new().fg(BRIGHT).bold()),
            Span::styled(" RPM  target ", Style::new().fg(DIM)),
            Span::styled(format!("{:>5.0}", fan.target), Style::new().fg(target_color).bold()),
            Span::styled(
                format!("    {:.0}–{:.0}", fan.min, fan.max),
                Style::new().fg(DIM),
            ),
            Span::styled(format!("   avg {avg:.0}"), Style::new().fg(DIM)),
            Span::styled(format!("  {trend}"), Style::new().fg(trend_color)),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    // The bar is the fraction of the band the fan is actually running at.
    let span = (fan.max - fan.min).max(1.0);
    let ratio = ((fan.actual - fan.min) / span).clamp(0.0, 1.0);
    let bar_w = (inner.width as usize).saturating_sub(12).clamp(4, 48);
    let filled = (ratio * bar_w as f32).round() as usize;
    let mut bar_spans = gradient_braille_bar(filled, bar_w);
    bar_spans.push(Span::styled(format!(" {:>3.0}%", ratio * 100.0), Style::new().fg(DIM)));
    f.render_widget(
        Paragraph::new(Line::from(bar_spans)),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
}

/// Horizontal Braille bar painted left-to-right with `nord_gradient()`.
fn gradient_braille_bar(filled: usize, bar_w: usize) -> Vec<Span<'static>> {
    let pal = crate::theme::nord_gradient();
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

/// Reusable bordered metric card matching `fan_box` (used across detail views
/// so GPU/MEM/POWER/NET/DISK share the Thermals design language).
fn metric_box(
    f: &mut Frame,
    area: Rect,
    title: &str,
    badge: &str,
    primary: String,
    detail: String,
    ratio: f32,
) {
    metric_box_inner(f, area, title, badge, primary, detail, ratio, None);
}

#[allow(clippy::too_many_arguments)]
fn metric_box_colored(
    f: &mut Frame,
    area: Rect,
    title: &str,
    badge: &str,
    primary: String,
    detail: String,
    ratio: f32,
    bar_color: ratatui::style::Color,
) {
    metric_box_inner(f, area, title, badge, primary, detail, ratio, Some(bar_color));
}

#[allow(clippy::too_many_arguments)]
fn metric_box_inner(
    f: &mut Frame,
    area: Rect,
    title: &str,
    badge: &str,
    primary: String,
    detail: String,
    ratio: f32,
    solid_color: Option<ratatui::style::Color>,
) {
    if area.width < 18 || area.height < 4 {
        return;
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let mut title_spans = vec![Span::styled(format!(" {title} "), Style::new().fg(BRIGHT).bold())];
    if !badge.is_empty() {
        title_spans.push(Span::styled(format!(" {badge} "), Style::new().fg(DIM)));
    }
    let block = Block::bordered()
        .border_style(Style::new().fg(BORDER_NORMAL))
        .title(Line::from(title_spans));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(primary, Style::new().fg(BRIGHT).bold()),
            Span::styled(format!("   {detail}"), Style::new().fg(DIM)),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let bar_w = (inner.width as usize).saturating_sub(6).clamp(4, 48);
    let filled = (ratio * bar_w as f32).round() as usize;
    let mut bar_spans = match solid_color {
        Some(c) => vec![
            Span::styled("⣿".repeat(filled), Style::new().fg(c)),
            Span::styled("⠂".repeat(bar_w - filled), Style::new().fg(DIM)),
        ],
        None => gradient_braille_bar(filled, bar_w),
    };
    bar_spans.push(Span::styled(format!(" {:>3.0}%", ratio * 100.0), Style::new().fg(DIM)));
    f.render_widget(
        Paragraph::new(Line::from(bar_spans)),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
}

fn fan_overview_chart(
    f: &mut Frame,
    area: Rect,
    title: &str,
    value: String,
    fans: &[crate::fan::Fan],
    hist: &[Vec<f32>],
) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let block = components::panel_focused(title, false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new(value).style(Style::new().fg(BRIGHT).bold()),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if inner.height > 1 {
        draw_fan_chart(
            f,
            Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1),
            fans,
            hist,
        );
    }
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
    let m = s.collector.latest.as_ref();
    let h = &s.collector.history;

    match TABS[s.tab] {
        "OVERVIEW" => {
            let Some(m) = m else {
                f.render_widget(Paragraph::new("Waiting for metrics…").style(Style::new().fg(DIM)), area);
                return;
            };

            let show_gpu = gpu_active(s);
            let lay = overview_layout(area, show_gpu);
            let cards = lay.cards;

            let (total_power, cpu_power, _, cpu_power_missing) =
                resolve_power(m, s.fans.cpu_power_smc);
            let cpu_p_label = if cpu_power_missing {
                "N/A".to_string()
            } else {
                format!("{cpu_power:.1}")
            };

            let cpu_pct = m.cpu_usage_pct * 100.0;
            components::stat(f, cards[0], "◉ CPU",
                format!("{cpu_pct:.0}%"),
                format!("load {:.2}   {cpu_p_label} W", sysinfo::System::load_average().one), s.focus == 0);
            components::mini_history(f, cards[0], &h.cpu.to_vec(), 100.0, HistoryKind::Usage);

            if let Some(gpu_rect) = lay.gpu {
                let gpu_pct = m.gpu_usage.1 * 100.0;
                components::stat(f, gpu_rect, "◈ GPU",
                    format!("{gpu_pct:.0}%"),
                    format!("{} MHz   {:.1} W", m.gpu_usage.0, m.gpu_power), s.focus == 7);
                components::mini_history(f, gpu_rect, &h.gpu.to_vec(), 100.0, HistoryKind::Usage);
            }

            // Fans are a temperature response, not a KPI of their own: at idle
            // they read 0 rpm and the card said nothing. Fold them in here and
            // show the RPM only while they actually spin.
            let ct = m.temp.cpu_temp_avg;
            let gt = m.temp.gpu_temp_avg;
            let hot = s
                .fans
                .temps
                .as_ref()
                .and_then(|t| t.hottest.as_ref().map(|(_, v)| *v))
                .unwrap_or_else(|| ct.max(gt));
            let fan_avg_rpm: f32 = if s.fans.available && !s.fans.fans.is_empty() {
                s.fans.fans.iter().map(|x| x.actual).sum::<f32>() / s.fans.fans.len() as f32
            } else {
                0.0
            };
            let fan_note = if !s.fans.available || s.fans.fans.is_empty() {
                String::new()
            } else if fan_avg_rpm < 1.0 {
                "   passive".to_string()
            } else {
                format!("   {fan_avg_rpm:.0} RPM")
            };
            components::stat(f, cards[1], "◌ Thermals",
                format!("{ct:.0} °C"),
                format!("GPU {gt:.0} · hot {hot:.0} °C{fan_note}"), s.focus == 1);
            components::mini_history(f, cards[1], &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);

            // Wide RAM card (65% width): left = compact Braille composition
            // bars; right = Memory Pressure timeline (already tracked in h.memory_pressure).
            match &s.collector.latest_mem {
                Some(a) => {
                    let b = components::panel_focused("▣ RAM", s.focus == 2);
                    let inner = b.inner(cards[2]);
                    f.render_widget(b, cards[2]);
                    let h_in = inner.height as usize;
                    let w_in = inner.width as usize;
                    if h_in > 0 && w_in > 0 {
                        let split_p = w_in >= 44;
                        let (left_area, right_area) = if split_p {
                            let cols = Layout::horizontal([
                                Constraint::Percentage(60),
                                Constraint::Length(2),
                                Constraint::Min(0),
                            ])
                            .split(inner);
                            (cols[0], Some(cols[2]))
                        } else {
                            (inner, None)
                        };

                        let lw = left_area.width as usize;
                        let swap_active = a.swap_used >= 10_485_760;
                        let swap_label = if swap_active {
                            Some(format!("swap {:.1} GB", a.swap_used as f64 / GIB))
                        } else {
                            None
                        };
                        let mut left_spans = vec![Span::styled(
                            format!("{:.1} / {:.1} GB", a.used as f64 / GIB, a.total as f64 / GIB),
                            Style::new().fg(BRIGHT).bold(),
                        )];
                        if right_area.is_none()
                            && let Some(ref lbl) = swap_label
                        {
                            let left_text = format!(
                                "{:.1} / {:.1} GB",
                                a.used as f64 / GIB,
                                a.total as f64 / GIB
                            );
                            let pad = lw.saturating_sub(left_text.chars().count() + lbl.chars().count());
                            left_spans.push(Span::styled(" ".repeat(pad), Style::new()));
                            left_spans.push(Span::styled(lbl.clone(), Style::new().fg(WARM)));
                        }
                        f.render_widget(
                            Paragraph::new(Line::from(left_spans)),
                            Rect::new(left_area.x, left_area.y, left_area.width, 1),
                        );

                        let total_f = a.total.max(1) as f32;
                        let rows = [
                            ("App", a.app, crate::theme::COOL, false),
                            ("Wired", a.wired, crate::theme::FROST, false),
                            ("Compressed", a.compressed, crate::theme::TITLE, false),
                            ("Cached", a.cached, DIM, true),
                        ];
                        let body_y = left_area.y + 1;
                        let body_h = left_area.bottom().saturating_sub(body_y) as usize;
                        if body_h > 0 {
                            let show_seg = body_h >= 5;
                            let items_count = if show_seg { 5 } else { body_h.min(4) };
                            let positions: Vec<u16> = if body_h >= 9 && show_seg {
                                let top = body_y + ((body_h - 9) / 2) as u16;
                                (0..5).map(|i| top + i as u16 * 2).collect()
                            } else if show_seg && body_h >= 6 {
                                let top = body_y + ((body_h - 6) / 2) as u16;
                                vec![top, top + 2, top + 3, top + 4, top + 5]
                            } else {
                                (0..items_count).map(|i| body_y + i as u16).collect()
                            };
                            let slot_y = |idx: usize| positions[idx];
                            let mut row_start_idx = 0usize;
                            if show_seg {
                                let app_c = ((a.app as f32 / total_f) * lw as f32).round() as usize;
                                let wired_c = ((a.wired as f32 / total_f) * lw as f32).round() as usize;
                                let comp_c = ((a.compressed as f32 / total_f) * lw as f32).round() as usize;
                                let a_c = app_c.min(lw);
                                let wi_c = wired_c.min(lw.saturating_sub(a_c));
                                let c_c = comp_c.min(lw.saturating_sub(a_c + wi_c));
                                let free_c = lw.saturating_sub(a_c + wi_c + c_c);
                                f.render_widget(
                                    Paragraph::new(Line::from(vec![
                                        Span::styled("⣿".repeat(a_c), Style::new().fg(crate::theme::COOL)),
                                        Span::styled("⣿".repeat(wi_c), Style::new().fg(crate::theme::FROST)),
                                        Span::styled("⣿".repeat(c_c), Style::new().fg(crate::theme::TITLE)),
                                        Span::styled("⠂".repeat(free_c), Style::new().fg(DIM)),
                                    ])),
                                    Rect::new(left_area.x, slot_y(0), left_area.width, 1),
                                );
                                row_start_idx = 1;
                            }
                            let bar_w = lw.saturating_sub(26).clamp(4, 36);
                            let rows_to_show = items_count.saturating_sub(row_start_idx);
                            for (i, (label, bytes, color, reclaimable)) in rows.iter().take(rows_to_show).enumerate() {
                                let ratio = (*bytes as f32 / total_f).clamp(0.0, 1.0);
                                let filled = (ratio * bar_w as f32).round() as usize;
                                let tag = if *reclaimable {
                                    "rec".to_string()
                                } else {
                                    format!("{:>2.0}%", ratio * 100.0)
                                };
                                f.render_widget(
                                    Paragraph::new(Line::from(vec![
                                        Span::styled(format!("{label:<11} "), Style::new().fg(DIM)),
                                        Span::styled(
                                            format!("{}{}", "⣿".repeat(filled), "⠂".repeat(bar_w - filled)),
                                            Style::new().fg(*color),
                                        ),
                                        Span::styled(
                                            format!("  {:>4.1} GB  ", *bytes as f64 / GIB),
                                            Style::new().fg(if *reclaimable { DIM } else { BRIGHT }),
                                        ),
                                        Span::styled(format!("{tag:>3}"), Style::new().fg(DIM)),
                                    ])),
                                    Rect::new(left_area.x, slot_y(row_start_idx + i), left_area.width, 1),
                                );
                            }
                        }

                        if let Some(ra) = right_area {
                            f.render_widget(
                                Paragraph::new(Line::from(Span::styled(
                                    "Pressure",
                                    Style::new().fg(DIM),
                                ))),
                                Rect::new(ra.x, ra.y, ra.width, 1),
                            );
                            if ra.height >= 2 {
                                let chart_h = if swap_label.is_some() && ra.height >= 3 {
                                    ra.height - 2
                                } else {
                                    ra.height - 1
                                };
                                let chart_rect = Rect::new(ra.x, ra.y + 1, ra.width, chart_h);
                                let raw_p = h.memory_pressure.to_vec();
                                let p_min = raw_p.iter().copied().fold(f32::INFINITY, f32::min);
                                let p_max = raw_p.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                                let floor = if p_min.is_finite() {
                                    (p_min - 1.5).max(0.0)
                                } else {
                                    0.0
                                };
                                let zoomed: Vec<f32> = raw_p
                                    .into_iter()
                                    .map(|v| (v - floor).max(0.0))
                                    .collect();
                                // Keep headroom above the curve so mild ripples look like
                                // calm rolling waves instead of filling the whole box.
                                let z_max = if p_max.is_finite() && p_min.is_finite() {
                                    (p_max - floor).max(6.0) * 1.6
                                } else {
                                    10.0
                                };
                                let p_pal = crate::theme::nord_gradient();
                                crate::widgets::BrailleChart::new(
                                    &zoomed,
                                    crate::widgets::ChartMode::FilledArea,
                                )
                                .max(z_max)
                                .palette(&p_pal)
                                .render(chart_rect, f.buffer_mut());
                                if let Some(lbl) = swap_label
                                    && ra.height >= 3
                                {
                                    f.render_widget(
                                        Paragraph::new(Line::from(Span::styled(
                                            lbl,
                                            Style::new().fg(WARM),
                                        ))),
                                        Rect::new(ra.x, ra.bottom() - 1, ra.width, 1),
                                    );
                                }
                            }
                        }
                    }
                }
                None => {
                    components::stat(f, cards[2], "▣ RAM",
                        format!("{:.1} / {:.1} GB", m.memory.ram_usage as f64 / GIB, m.memory.ram_total as f64 / GIB),
                        format!("swap {:.1} GB", m.memory.swap_usage as f64 / GIB), s.focus == 2);
                    components::mini_history(f, cards[2], &h.ram_pct.to_vec(), 100.0, HistoryKind::Usage);
                }
            }

            let mut power_parts = vec![format!("CPU {cpu_p_label}")];
            if !show_gpu {
                let gpu_pct = m.gpu_usage.1 * 100.0;
                power_parts.push(format!("GPU {:.1} ({gpu_pct:.0}%)", m.gpu_power));
            }
            if m.ane_power >= 0.1 {
                power_parts.push(format!("ANE {:.1}", m.ane_power));
            }
            components::stat(f, cards[3], "ϟ Power",
                format!("{total_power:.1} W"),
                power_parts.join(" · "), s.focus == 3);
            let power_max = h.total_power.to_vec().iter().copied().fold(1.0, f32::max);
            components::mini_history(f, cards[3], &h.total_power.to_vec(), power_max, HistoryKind::Power);

            if lay.processes.height >= 4 {
                let sort_label = if s.processes.sort_mem { "MEM" } else { "CPU" };
                let proc_title = if s.processes.filter.is_empty() {
                    format!("▤ Processes · top {sort_label}")
                } else {
                    format!("▤ Processes · top {sort_label} [{}]", s.processes.filter)
                };
                let process_panel = components::panel_focused(&proc_title, s.focus == 4);
                let process_inner = process_panel.inner(lay.processes);
                f.render_widget(process_panel, lay.processes);
                let name_width = process_inner.width.saturating_sub(15) as usize;
                let mut lines = vec![Line::from(Span::styled(
                    format!("{:<name_width$} {:>5} {:>7}", "Name", "CPU", "MEM"), Style::new().fg(crate::theme::TITLE),
                ))];
                lines.extend(s.processes.view().into_iter().take(process_inner.height.saturating_sub(1) as usize).map(|p| {
                    let name: String = p.name.chars().take(name_width).collect();
                    let cpu_color = if p.cpu >= 100.0 {
                        crate::theme::HOT
                    } else if p.cpu >= 50.0 {
                        WARM
                    } else {
                        DIM
                    };
                    Line::from(vec![
                        Span::styled(format!("{name:<name_width$} "), Style::new().fg(BRIGHT)),
                        Span::styled(format!("{:>4.0}% ", p.cpu), Style::new().fg(cpu_color)),
                        Span::styled(format!("{:>5.0}MB", p.mem_bytes as f64 / MIB), Style::new().fg(DIM)),
                    ])
                }));
                f.render_widget(Paragraph::new(lines), process_inner);

                let rx = h.net_rx.last().copied().unwrap_or(0.0);
                let tx = h.net_tx.last().copied().unwrap_or(0.0);
                let rx_history = h.net_rx.to_vec();
                let tx_history = h.net_tx.to_vec();
                let traffic: Vec<f32> = rx_history.iter().zip(tx_history.iter()).map(|(rx, tx)| rx + tx).collect();
                let traffic_max = traffic.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.network, "⇅ Network", format!("↓ {}    ↑ {}", fmt_rate(rx as f64), fmt_rate(tx as f64)), &traffic, traffic_max, HistoryKind::Power, s.focus == 5);

                let disk_read = h.disk_read.last().copied().unwrap_or(0.0);
                let disk_write = h.disk_write.last().copied().unwrap_or(0.0);
                let read_history = h.disk_read.to_vec();
                let write_history = h.disk_write.to_vec();
                let disk_io: Vec<f32> = read_history.iter().zip(write_history.iter()).map(|(read, write)| read + write).collect();
                let disk_max = disk_io.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.disk, "◧ Disk I/O", format!("R {}    W {}", fmt_rate(disk_read as f64), fmt_rate(disk_write as f64)), &disk_io, disk_max, HistoryKind::Power, s.focus == 6);
            }
        }
        "CPU" => {
            let load = sysinfo::System::load_average();
            let title = format!(
                "◉ CPU  {:.0}% — {}x{} + {}x{} — load {:.2} {:.2} {:.2}",
                m.map(|m| m.cpu_usage_pct * 100.0).unwrap_or(0.0),
                s.ecpu_cores, s.ecpu_label, s.pcpu_cores, s.pcpu_label,
                load.one, load.five, load.fifteen,
            );
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let Some(m) = m else {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            };
            // Exact POWER skeleton: 2-line header / big chart / rest detail
            let v = detail_sections(inner);
            let (_, cpu_w, use_smc_cpu, cpu_missing) = resolve_power(m, s.fans.cpu_power_smc);
            let cpu_w_label = if cpu_missing {
                "N/A".to_string()
            } else if use_smc_cpu {
                format!("{cpu_w:.1}W (SMC)")
            } else {
                format!("{cpu_w:.1}W")
            };
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled(format!("{:.0}% total", m.cpu_usage_pct * 100.0), Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!("   load {:.2} {:.2} {:.2}", load.one, load.five, load.fifteen), Style::new().fg(DIM)),
                    ]),
                    Line::from(Span::styled(
                        format!("{} {:.1}% @{}MHz   {} {:.1}% @{}MHz   {cpu_w_label}",
                            s.ecpu_label, m.ecpu_usage.1 * 100.0, m.ecpu_usage.0,
                            s.pcpu_label, m.pcpu_usage.1 * 100.0, m.pcpu_usage.0),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let cluster_charts = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, cluster_charts[0], "E-CORES", format!("{:.0}%", m.ecpu_usage.1 * 100.0), &h.ecpu.to_vec(), 100.0, HistoryKind::Usage, false);
            components::overview_chart(f, cluster_charts[1], "P-CORES", format!("{:.0}%", m.pcpu_usage.1 * 100.0), &h.pcpu.to_vec(), 100.0, HistoryKind::Usage, false);
            let rest = Layout::vertical([Constraint::Length(4), Constraint::Min(3)]).split(v[2]);
            let gauge_cols =
                Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(rest[0]);
            metric_box(
                f,
                gauge_cols[0],
                &format!("{}-CORES", s.ecpu_label),
                &format!("{} cores", s.ecpu_cores),
                format!("{:.1}%", m.ecpu_usage.1 * 100.0),
                format!("@{} MHz", m.ecpu_usage.0),
                m.ecpu_usage.1,
            );
            metric_box(
                f,
                gauge_cols[1],
                &format!("{}-CORES", s.pcpu_label),
                &format!("{} cores", s.pcpu_cores),
                format!("{:.1}%", m.pcpu_usage.1 * 100.0),
                format!("@{} MHz", m.pcpu_usage.0),
                m.pcpu_usage.1,
            );
            let buf = f.buffer_mut();
            let n = h.core_count.max(s.collector.latest_per_core.len());
            let en = s.ecpu_cores as usize;
            let mut labels = Vec::with_capacity(n);
            for idx in 0..n {
                let (pre, local) = if idx < en {
                    (s.ecpu_label.as_str(), idx)
                } else {
                    (s.pcpu_label.as_str(), idx.saturating_sub(en))
                };
                labels.push(format!("{pre}{local}"));
            }
            let histories: Vec<Vec<f32>> =
                (0..n).map(|i| h.per_core.get(i).map(|rb| rb.to_vec()).unwrap_or_default()).collect();
            components::per_core_grid(rest[1], buf, &labels, &s.collector.latest_per_core, &histories);
        }
        "GPU" => {
            let pct0 = m.map(|m| m.gpu_usage.1 * 100.0).unwrap_or(0.0);
            let title = format!("◈ GPU  {pct0:.0}%");
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let Some(m) = m else {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            };
            // Thermals skeleton: 2-line header, two boxed charts side by side, bordered metric boxes below.
            let v = detail_sections(inner);
            let gpu_temp = m.temp.gpu_temp_avg;
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled("GPU ", Style::new().fg(DIM)),
                        Span::styled(format!("{:.0}%", m.gpu_usage.1 * 100.0), Style::new().fg(usage_color(m.gpu_usage.1 * 100.0)).bold()),
                        Span::styled("    TEMP ", Style::new().fg(DIM)),
                        Span::styled(format!("{gpu_temp:.1}°C"), Style::new().fg(temp_color(gpu_temp)).bold()),
                    ]),
                    Line::from(Span::styled(
                        format!("{} cores   {} MHz   {:.2} W", s.gpu_cores, m.gpu_usage.0, m.gpu_power),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, boxes[0], "USAGE", format!("{:.0}%", m.gpu_usage.1 * 100.0), &h.gpu.to_vec(), 100.0, HistoryKind::Usage, false);
            let p_hist = h.gpu_power.to_vec();
            let p_peak = p_hist.iter().copied().fold(0.0f32, f32::max);
            let pmax = p_peak.max(1.0);
            components::overview_chart(f, boxes[1], "POWER", format!("{:.1} W", m.gpu_power), &p_hist, pmax, HistoryKind::Power, false);

            let gf = h.gpu_freq.to_vec();
            let gmax = gf.iter().copied().max().unwrap_or(m.gpu_usage.0) as f32;
            let pavg = if p_hist.is_empty() { m.gpu_power } else { p_hist.iter().sum::<f32>() / p_hist.len() as f32 };
            let card_rows = Layout::vertical([Constraint::Length(4), Constraint::Length(4), Constraint::Min(0)]).split(v[2]);
            metric_box(
                f,
                card_rows[0],
                "Compute",
                &format!("{} cores", s.gpu_cores),
                format!("{:>4.0}%", m.gpu_usage.1 * 100.0),
                format!("{} MHz  (peak {:.0} MHz)", m.gpu_usage.0, gmax),
                m.gpu_usage.1,
            );
            metric_box(
                f,
                card_rows[1],
                "Power & Thermal",
                "DIE",
                format!("{:.2} W", m.gpu_power),
                format!("avg {:.2} W  peak {:.2} W  temp {:.1}°C", pavg, p_peak, gpu_temp),
                m.gpu_power / pmax,
            );
        }
        "NET" => {
            let rx0 = h.net_rx.last().copied().unwrap_or(0.0) as f64;
            let tx0 = h.net_tx.last().copied().unwrap_or(0.0) as f64;
            let title = format!("⇅ Network  ↓ {}  ↑ {}", fmt_rate(rx0), fmt_rate(tx0));
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let v = detail_sections(inner);
            let active_count = h.net_ifaces.iter().filter(|(_, r, t)| *r + *t > 1.0).count();
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled("DOWN ", Style::new().fg(DIM)),
                        Span::styled(fmt_rate(rx0), Style::new().fg(BRIGHT).bold()),
                        Span::styled("    UP ", Style::new().fg(DIM)),
                        Span::styled(fmt_rate(tx0), Style::new().fg(BRIGHT).bold()),
                    ]),
                    Line::from(Span::styled(
                        format!("{} interfaces ({active_count} active) · no sudo required", h.net_ifaces.len()),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let rx_hist = h.net_rx.to_vec();
            let tx_hist = h.net_tx.to_vec();
            let rx_peak = rx_hist.iter().copied().fold(0.0f32, f32::max);
            let tx_peak = tx_hist.iter().copied().fold(0.0f32, f32::max);
            let max = rx_peak.max(tx_peak).max(1.0);
            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, boxes[0], "DOWNLOAD", fmt_rate(rx0), &rx_hist, max, HistoryKind::Power, false);
            components::overview_chart(f, boxes[1], "UPLOAD", fmt_rate(tx0), &tx_hist, max, HistoryKind::Power, false);

            let card_rows = Layout::vertical([
                Constraint::Length(4),
                Constraint::Length(4),
                Constraint::Min(0),
            ])
            .split(v[2]);
            metric_box(
                f,
                card_rows[0],
                "Download",
                "RX",
                fmt_rate(rx0),
                format!("peak {}", fmt_rate(rx_peak as f64)),
                rx0 as f32 / max,
            );
            metric_box(
                f,
                card_rows[1],
                "Upload",
                "TX",
                fmt_rate(tx0),
                format!("peak {}", fmt_rate(tx_peak as f64)),
                tx0 as f32 / max,
            );
            if card_rows[2].height >= 3 {
                let iface_block = Block::bordered()
                    .border_style(Style::new().fg(BORDER_NORMAL))
                    .title(Line::from(vec![
                        Span::styled(" Active Interfaces ", Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!(" {active_count}/{} ", h.net_ifaces.len()), Style::new().fg(DIM)),
                    ]));
                let iface_inner = iface_block.inner(card_rows[2]);
                f.render_widget(iface_block, card_rows[2]);
                let lines: Vec<Line> = h
                    .net_ifaces
                    .iter()
                    .filter(|(_, r, t)| *r + *t > 1.0)
                    .take(iface_inner.height as usize)
                    .map(|(name, rx, tx)| {
                        Line::from(vec![
                            Span::styled(format!("{name:<10}"), Style::new().fg(DIM)),
                            Span::styled(format!("↓ {:>10}    ", fmt_rate(*rx)), Style::new().fg(BRIGHT)),
                            Span::styled(format!("↑ {:>10}", fmt_rate(*tx)), Style::new().fg(BRIGHT)),
                        ])
                    })
                    .collect();
                let lines = if lines.is_empty() {
                    vec![Line::from(Span::styled("idle", Style::new().fg(DIM)))]
                } else {
                    lines
                };
                f.render_widget(Paragraph::new(lines), iface_inner);
            }
        }
        "DISK" => {
            let read = s.collector.disk_read_bps;
            let write = s.collector.disk_write_bps;
            let title = format!("◧ Disk I/O  R {}  W {}", fmt_rate(read), fmt_rate(write));
            let border = components::panel(&title);
            let inner = border.inner(area);
            f.render_widget(border, area);
            let v = detail_sections(inner);
            let read_history = h.disk_read.to_vec();
            let write_history = h.disk_write.to_vec();
            let r_peak = read_history.iter().copied().fold(0.0f32, f32::max);
            let w_peak = write_history.iter().copied().fold(0.0f32, f32::max);
            let max = r_peak.max(w_peak).max(1.0);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled("READ ", Style::new().fg(DIM)),
                        Span::styled(fmt_rate(read), Style::new().fg(BRIGHT).bold()),
                        Span::styled("    WRITE ", Style::new().fg(DIM)),
                        Span::styled(fmt_rate(write), Style::new().fg(BRIGHT).bold()),
                    ]),
                    Line::from(Span::styled(
                        format!("peak read {}   peak write {}", fmt_rate(r_peak as f64), fmt_rate(w_peak as f64)),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, boxes[0], "READ", fmt_rate(read), &read_history, max, HistoryKind::Power, false);
            components::overview_chart(f, boxes[1], "WRITE", fmt_rate(write), &write_history, max, HistoryKind::Power, false);

            let card_rows = Layout::vertical([Constraint::Length(4), Constraint::Length(4), Constraint::Min(0)]).split(v[2]);
            metric_box(f, card_rows[0], "Read Throughput", "IO", fmt_rate(read), format!("peak {}", fmt_rate(r_peak as f64)), read as f32 / max);
            metric_box(f, card_rows[1], "Write Throughput", "IO", fmt_rate(write), format!("peak {}", fmt_rate(w_peak as f64)), write as f32 / max);
        }
        "MEM" => {
            let am = s.collector.latest_mem.as_ref();
            let used_pct = am.map(|a| a.used_pct()).unwrap_or(0.0);
            let title = format!("▣ RAM · Unified Memory  {used_pct:.0}%");
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let Some(m) = m else {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            };
            let gb = |bytes: u64| bytes as f64 / GIB;
            let v = detail_sections(inner);
            let pressure = am.map(|a| a.pressure_str()).unwrap_or("—");
            let line2 = match am {
                Some(a) => format!(
                    "App {:.1} GB   Wired {:.1} GB   Compressed {:.1} GB   Cached {:.1} GB",
                    gb(a.app), gb(a.wired), gb(a.compressed), gb(a.cached)
                ),
                None => "Apple memory breakdown unavailable".to_string(),
            };
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled("USED ", Style::new().fg(DIM)),
                        Span::styled(format!("{used_pct:.0}%"), Style::new().fg(pressure_color(pressure)).bold()),
                        Span::styled("    PRESSURE ", Style::new().fg(DIM)),
                        Span::styled(pressure, Style::new().fg(pressure_color(pressure)).bold()),
                    ]),
                    Line::from(Span::styled(line2, Style::new().fg(DIM))),
                ]),
                v[0],
            );

            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            let app_label = am
                .map(|a| format!("{:.1} GB", gb(a.app)))
                .unwrap_or_else(|| format!("{:.0}%", used_pct));
            components::overview_chart(f, boxes[0], "APP MEMORY", app_label, &h.app_pct.to_vec(), 100.0, HistoryKind::Usage, false);
            components::overview_chart(f, boxes[1], "USED RAM (APP+WIRED+COMP)", format!("{used_pct:.0}%"), &h.ram_pct.to_vec(), 100.0, HistoryKind::Io, false);

            let card_rows = Layout::vertical([Constraint::Length(4), Constraint::Length(4), Constraint::Min(0)]).split(v[2]);
            if let Some(a) = am {
                metric_box_colored(
                    f,
                    card_rows[0],
                    "RAM",
                    pressure,
                    format!("{:.2} / {:.2} GB", gb(a.used), gb(a.total)),
                    format!("cached {:.2} GB (reclaimable)  free {:.2} GB", gb(a.cached), gb(a.free)),
                    a.used as f32 / a.total.max(1) as f32,
                    pressure_color(pressure),
                );
                if a.swap_total == 0 {
                    metric_box_colored(
                        f,
                        card_rows[1],
                        "Swap",
                        "IDLE",
                        "0.00 GB".to_string(),
                        "none needed — everything fits in RAM".to_string(),
                        0.0,
                        crate::theme::COOL,
                    );
                } else {
                    metric_box(
                        f,
                        card_rows[1],
                        "Swap",
                        "VM",
                        format!("{:.2} / {:.2} GB", gb(a.swap_used), gb(a.swap_total)),
                        format!("available {:.2} GB", gb(a.swap_total.saturating_sub(a.swap_used))),
                        a.swap_used as f32 / a.swap_total.max(1) as f32,
                    );
                }
            } else {
                metric_box(
                    f,
                    card_rows[0],
                    "RAM",
                    "",
                    format!("{:.2} / {:.2} GB", gb(m.memory.ram_usage), gb(m.memory.ram_total)),
                    "Apple memory breakdown unavailable".into(),
                    m.memory.ram_usage as f32 / m.memory.ram_total.max(1) as f32,
                );
                metric_box(
                    f,
                    card_rows[1],
                    "Swap",
                    "VM",
                    format!("{:.2} / {:.2} GB", gb(m.memory.swap_usage), gb(m.memory.swap_total)),
                    String::new(),
                    m.memory.swap_usage as f32 / m.memory.swap_total.max(1) as f32,
                );
            }
        }
        "POWER" => {
            let (total0, cpu_w, use_smc_cpu, cpu_missing) = m
                .map(|m| resolve_power(m, s.fans.cpu_power_smc))
                .unwrap_or((0.0, 0.0, false, false));
            let title = format!("ϟ Power  {total0:.1} W");
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let Some(m) = m else {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            };
            let v = detail_sections(inner);
            let cpu_hdr = if use_smc_cpu {
                format!("CPU {cpu_w:.2} W (SMC)")
            } else if cpu_missing {
                "CPU —".to_string()
            } else {
                format!("CPU {cpu_w:.2} W")
            };
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled(if use_smc_cpu || cpu_missing { "SYS (SMC) " } else { "TOTAL " }, Style::new().fg(DIM)),
                        Span::styled(format!("{total0:.2} W"), Style::new().fg(BRIGHT).bold()),
                        Span::styled("    SOC ", Style::new().fg(DIM)),
                        Span::styled(format!("{:.2} W", if use_smc_cpu { cpu_w + m.gpu_power + m.ane_power } else { m.all_power }), Style::new().fg(BRIGHT).bold()),
                    ]),
                    Line::from(Span::styled(
                        format!("{cpu_hdr}   GPU {:.2} W   ANE {:.2} W", m.gpu_power, m.ane_power),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let tot_hist = h.total_power.to_vec();
            let cpu_hist = if use_smc_cpu {
                s.fans.cpu_power_hist.clone()
            } else {
                h.cpu_power.to_vec()
            };
            let max = tot_hist.iter().copied().fold(1.0f32, f32::max);
            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, boxes[0], if use_smc_cpu || cpu_missing { "SYSTEM POWER (SMC)" } else { "TOTAL POWER" }, format!("{total0:.1} W"), &tot_hist, max, HistoryKind::Power, false);
            let cpu_peak = cpu_hist.iter().copied().fold(0.0f32, f32::max);
            components::overview_chart(
                f,
                boxes[1],
                if use_smc_cpu { "CPU POWER (SMC)" } else { "CPU POWER" },
                if cpu_missing { "—".to_string() } else { format!("{cpu_w:.1} W") },
                &cpu_hist,
                cpu_peak.max(1.0),
                HistoryKind::Power,
                false,
            );

            let tot_peak = tot_hist.iter().copied().fold(0.0f32, f32::max);
            let show_gpu_w = m.gpu_power > 0.005;
            let show_ane_w = m.ane_power > 0.005;
            let denom = total0.max(0.01);
            let avg_of = |xs: &[f32], fallback: f32| if xs.is_empty() { fallback } else { xs.iter().sum::<f32>() / xs.len() as f32 };
            let gpu_hist = h.gpu_power.to_vec();
            let ane_hist = h.ane_power.to_vec();

            let mut cards_data: Vec<(&str, &str, String, String, f32)> = vec![
                (
                    "System Power",
                    if use_smc_cpu || cpu_missing { "SMC PSTR" } else { "TOTAL" },
                    format!("{total0:.2} W"),
                    format!("avg {:.2} W  peak {:.2} W", avg_of(&tot_hist, total0), tot_peak),
                    total0 / max,
                ),
                (
                    "CPU",
                    if use_smc_cpu { "SMC PZC0" } else { "SHARE" },
                    format!("{cpu_w:.2} W"),
                    format!("avg {:.2} W  peak {:.2} W", avg_of(&cpu_hist, cpu_w), cpu_peak),
                    cpu_w / denom,
                ),
            ];
            if show_gpu_w {
                let g_peak = gpu_hist.iter().copied().fold(0.0f32, f32::max);
                cards_data.push((
                    "GPU",
                    if use_smc_cpu || cpu_missing { "OF SYS" } else { "SHARE" },
                    format!("{:.2} W", m.gpu_power),
                    format!("avg {:.2} W  peak {:.2} W", avg_of(&gpu_hist, m.gpu_power), g_peak),
                    m.gpu_power / denom,
                ));
            }
            if show_ane_w {
                let a_peak = ane_hist.iter().copied().fold(0.0f32, f32::max);
                cards_data.push((
                    "ANE",
                    if use_smc_cpu || cpu_missing { "OF SYS" } else { "SHARE" },
                    format!("{:.2} W", m.ane_power),
                    format!("avg {:.2} W  peak {:.2} W", avg_of(&ane_hist, m.ane_power), a_peak),
                    m.ane_power / denom,
                ));
            }

            let mut constraints = vec![Constraint::Length(4); cards_data.len()];
            constraints.push(Constraint::Min(0));
            let card_rows = Layout::vertical(constraints).split(v[2]);
            for (i, (title, badge, primary, detail, ratio)) in cards_data.into_iter().enumerate() {
                if card_rows[i].height >= 4 {
                    metric_box(f, card_rows[i], title, badge, primary, detail, ratio);
                }
            }
        }
        "THERMALS" => {
            let ct0 = m.map(|m| m.temp.cpu_temp_avg).unwrap_or(0.0);
            let title = format!("◌ Thermals  {ct0:.0}°C");
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let Some(m) = m else {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            };
            let ct = m.temp.cpu_temp_avg;
            let gt = m.temp.gpu_temp_avg;
            let fans = &s.fans.fans;
            let max_rpm: f32 = fans.iter().map(|f| f.actual).fold(0.0, f32::max);
            let sens_line = match &s.fans.temps {
                Some(t) => {
                    let hs = t
                        .hottest
                        .as_ref()
                        .map(|(k, v)| format!("{k} {v:.1}°C"))
                        .unwrap_or_else(|| "—".into());
                    format!("SMC  {} sensors  avg {:.1}°C  hot {hs}", t.sensor_count(), t.avg)
                }
                None => "SMC unavailable".into(),
            };

            // Same skeleton as the CPU view: 2-line header, two boxed charts
            // side by side, the numbers spelled out underneath.
            let v = Layout::vertical([
                Constraint::Length(2),
                Constraint::Percentage(55),
                Constraint::Min(3),
            ])
            .split(inner);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled("CPU ", Style::new().fg(DIM)),
                        Span::styled(format!("{ct:.1}°C"), Style::new().fg(temp_color(ct)).bold()),
                        Span::styled("    GPU ", Style::new().fg(DIM)),
                        Span::styled(format!("{gt:.1}°C"), Style::new().fg(temp_color(gt)).bold()),
                    ]),
                    Line::from(Span::styled(sens_line, Style::new().fg(DIM))),
                ]),
                v[0],
            );

            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(v[1]);
            components::overview_chart(
                f,
                boxes[0],
                "TEMPERATURE",
                format!("{ct:.1} °C"),
                &h.cpu_temp.to_vec(),
                100.0,
                HistoryKind::Temp,
                false,
            );
            let fan_value = if fans.is_empty() {
                "no fans".to_string()
            } else if max_rpm < 1.0 {
                "passive".to_string()
            } else if fans.len() == 1 {
                format!("{:.0} RPM", fans[0].actual)
            } else {
                fans.iter()
                    .map(|f| format!("{:.0}", f.actual))
                    .collect::<Vec<_>>()
                    .join(" / ")
                    + " RPM"
            };
            fan_overview_chart(f, boxes[1], "FANS", fan_value, fans, &s.fans.rpm_hist);

            if fans.is_empty() {
                return;
            }

            // One box per fan; the bar spans the firmware band, not a percentage.
            let n = fans.len() as u16;
            let box_h = 4u16;
            let rows = Layout::vertical([Constraint::Length(box_h * n), Constraint::Min(0)])
                .split(v[2]);
            for (i, fan) in fans.iter().enumerate() {
                let area = Rect::new(
                    rows[0].x,
                    rows[0].y + i as u16 * box_h,
                    rows[0].width,
                    box_h,
                );
                if area.bottom() > rows[0].bottom() {
                    break;
                }
                let hist = s.fans.rpm_hist.get(i).map(Vec::as_slice).unwrap_or(&[]);
                fan_box(f, area, fan, hist);
            }

        }
        _ => {
            let n = s.processes.view_len();
            let title = format!(
                "▤ Processes {} — {n}{}",
                if s.processes.sort_mem { "MEM" } else { "CPU" },
                if s.processes.filter_mode { format!(" — filter: {}▌", s.processes.filter) }
                else if s.processes.filter.is_empty() { String::new() }
                else { format!(" — [{}] (Esc clears)", s.processes.filter) },
            );
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let view = s.processes.view();
            if view.is_empty() {
                f.render_widget(Paragraph::new(Span::styled("no matches — Esc clears filter", Style::new().fg(DIM))), inner);
                return;
            }
            let rows_p = Layout::vertical(vec![Constraint::Length(1); view.len().min(inner.height as usize)]).split(inner);
            // Keep the selection on screen: move within the viewport window
            // before scrolling instead of pinning selection to the bottom row.
            let visible = rows_p.len().saturating_sub(1);
            let max_offset = view.len().saturating_sub(visible);
            let offset = scroll_offset(s.processes.selected, s.processes.scroll.get(), visible).min(max_offset);
            s.processes.scroll.set(offset);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!(" {:<7} {:<28} {:>6} {:>10}", "PID", "Name", "CPU%", "MEM"), Style::new().fg(DIM)),
                ])),
                rows_p[0],
            );
            for (i, p) in view.iter().enumerate().skip(offset) {
                let row = i - offset + 1;
                if row >= rows_p.len() {
                    break;
                }
                let sel = i == s.processes.selected;
                let mark = if sel { "▶" } else { " " };
                let style = if sel { Style::new().fg(BRIGHT).bold() } else { Style::new().fg(BRIGHT) };
                let dim = Style::new().fg(DIM);
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(mark, style),
                        Span::styled(format!("{:<7} ", p.pid), dim),
                        Span::styled(format!("{:<28} ", p.name.chars().take(28).collect::<String>()), style),
                        Span::styled(format!("{:>5.1}% ", p.cpu), style),
                        Span::styled(format!("{:>7.0} MB", p.mem_bytes as f64 / MIB), dim),
                    ])),
                    rows_p[row],
                );
            }
        }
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
        Paragraph::new(Line::from(Span::styled(
            " j/k move   / filter   Enter CPU/MEM   Esc back",
            Style::new().fg(DIM),
        )))
    } else {
        Paragraph::new(Line::from(Span::styled(
            " Esc back",
            Style::new().fg(DIM),
        )))
    };
    f.render_widget(footer, rows[2]);

    // Model name + LIVE in the empty right side of the footer.
    let meta = vec![
        Span::styled(s.chip_name.clone(), Style::new().fg(BRIGHT).bold()),
        Span::styled("  LIVE ", Style::new().fg(crate::theme::COOL)),
    ];
    let meta_width: u16 = meta.iter().map(|sp| sp.content.chars().count() as u16).sum();
    let footer_area = rows[2];
    if meta_width < footer_area.width {
        let meta_area = ratatui::layout::Rect::new(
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

