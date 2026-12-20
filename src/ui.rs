use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget};

use crate::app::{AppState, TAB_LABELS, TABS};
use crate::components::{self, HistoryKind};
use crate::fan::Fan;
use crate::theme::{BORDER_NORMAL, BRIGHT, DIM, WARM, temp_color, usage_color};

/// Overview grid regions, shared by drawing and hit-testing.
pub struct OverviewLayout {
    /// CPU, GPU, Ram, Thermals, Power.
    pub cards: [ratatui::layout::Rect; 5],
    pub processes: ratatui::layout::Rect,
    pub network: ratatui::layout::Rect,
    pub disk: ratatui::layout::Rect,
}

/// Overview focus order (reading order) -> detail tab index.
/// 0..5 are the stat cards; 5/6/7 are processes / network / disk.
pub const FOCUS_TABS: [usize; 8] = [1, 2, 3, 7, 4, 8, 5, 6];

pub fn overview_layout(area: ratatui::layout::Rect) -> OverviewLayout {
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
    // CPU is the headline metric, so it takes two thirds of the top row.
    let top = Layout::horizontal([Constraint::Percentage(67), Constraint::Percentage(33)])
        .split(rows[0]);
    let bottom = Layout::horizontal([
        Constraint::Percentage(33),
        Constraint::Percentage(34),
        Constraint::Percentage(33),
    ])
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
        cards: [top[0], top[1], bottom[0], bottom[1], bottom[2]],
        processes,
        network,
        disk,
    }
}

/// Focused overview cell for a keyboard position (0..=7).
#[cfg(test)]
pub fn focus_rect(focus: usize, area: ratatui::layout::Rect) -> ratatui::layout::Rect {
    let l = overview_layout(area);
    match focus {
        0..=4 => l.cards[focus],
        5 => l.processes,
        6 => l.network,
        _ => l.disk,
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

/// Explicit directional navigation over the 8-cell Overview grid:
///
/// ```text
/// [0: CPU      ] [1: GPU    ]
/// [2: RAM][3:Th] [4: Power  ]
/// [5: Processes] [6: Network]
///                [7: Disk   ]
/// ```
///
/// Uses a fixed table instead of center-distance math so pressing Up from
/// Processes always lands on RAM instead of skipping straight to CPU.
pub fn neighbor(focus: usize, dx: i32, dy: i32) -> usize {
    match (focus, dx, dy) {
        // Row 0: CPU, GPU
        (0, 1, 0) => 1,
        (0, 0, 1) => 2,
        (1, -1, 0) => 0,
        (1, 0, 1) => 4,
        // Row 1: RAM, Thermals, Power
        (2, 1, 0) => 3,
        (2, 0, -1) => 0,
        (2, 0, 1) => 5,
        (3, -1, 0) => 2,
        (3, 1, 0) => 4,
        (3, 0, -1) => 0,
        (3, 0, 1) => 5,
        (4, -1, 0) => 3,
        (4, 0, -1) => 1,
        (4, 0, 1) => 6,
        // Row 2: Processes, Network / Disk
        (5, 1, 0) => 6,
        (5, 0, -1) => 2,
        (6, -1, 0) => 5,
        (6, 0, -1) => 4,
        (6, 0, 1) => 7,
        (7, -1, 0) => 5,
        (7, 0, -1) => 6,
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
pub fn focus_at(x: u16, y: u16, area: ratatui::layout::Rect) -> Option<usize> {
    let l = overview_layout(area);
    let hit = |r: &ratatui::layout::Rect| r.width > 0 && r.height > 0 && r.contains((x, y).into());
    if let Some(i) = l.cards.iter().position(hit) {
        return Some(i);
    }
    if hit(&l.processes) {
        Some(5)
    } else if hit(&l.network) {
        Some(6)
    } else if hit(&l.disk) {
        Some(7)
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
            for card in overview_layout(area).cards {
                assert!(card.right() <= area.right() && card.bottom() <= area.bottom());
            }
        }
    }

    #[test]
    fn neighbor_follows_the_stacked_right_column() {
        assert_eq!(neighbor(0, 1, 0), 1); // CPU -> GPU
        assert_eq!(neighbor(0, 0, 1), 2); // CPU -> RAM
        assert_eq!(neighbor(5, 0, -1), 2); // Processes -> RAM (never skips to CPU)
        assert_eq!(neighbor(2, 0, -1), 0); // RAM -> CPU
        assert_eq!(neighbor(3, 0, -1), 0); // Thermals -> CPU
        assert_eq!(neighbor(3, 0, 1), 5); // Thermals -> Processes
        assert_eq!(neighbor(6, 0, 1), 7); // Network -> Disk
        assert_eq!(neighbor(7, 0, -1), 6); // Disk -> Network
        assert_eq!(neighbor(6, 0, -1), 4); // Network -> Power
        assert_eq!(neighbor(4, 0, -1), 1); // Power -> GPU
        assert_eq!(neighbor(7, -1, 0), 5); // Disk -> Processes
    }

    #[test]
    fn focus_at_matches_every_cell() {
        let area = Rect::new(0, 0, 100, 30);
        for focus in 0..8 {
            let r = focus_rect(focus, area);
            if r.width > 0 && r.height > 0 {
                assert_eq!(focus_at(r.x, r.y, area), Some(focus));
            }
        }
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
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled)),
                Style::new().fg(usage_color(ratio * 100.0)),
            ),
            Span::styled(format!(" {:>3.0}%", ratio * 100.0), Style::new().fg(DIM)),
        ])),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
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
    let color = usage_color(ratio.clamp(0.0, 1.0) * 100.0);
    metric_box_colored(f, area, title, badge, primary, detail, ratio, color);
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
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled)),
                Style::new().fg(bar_color),
            ),
            Span::styled(format!(" {:>3.0}%", ratio * 100.0), Style::new().fg(DIM)),
        ])),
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
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(f.area());

    // Breadcrumb when drilled in; quiet status bar on Overview.
    if s.tab != 0 {
        let crumbs = Line::from(vec![
            Span::styled(" ‹ Overview", Style::new().fg(DIM)),
            Span::styled(" / ", Style::new().fg(DIM)),
            Span::styled(TAB_LABELS[s.tab], Style::new().fg(BRIGHT).bold()),
        ]);
        f.render_widget(Paragraph::new(crumbs), rows[0]);
    } else {
        let load1 = sysinfo::System::load_average().one;
        let pressure = s
            .collector
            .latest_mem
            .as_ref()
            .map(|a| a.pressure_str())
            .unwrap_or("—");
        let header = Line::from(vec![
            Span::styled(" KomodoMon", Style::new().fg(BRIGHT).bold()),
            Span::styled("  ·  ", Style::new().fg(DIM)),
            Span::styled(format!("load {load1:.2}"), Style::new().fg(DIM)),
            Span::styled("  ·  pressure ", Style::new().fg(DIM)),
            Span::styled(pressure, Style::new().fg(pressure_color(pressure))),
        ]);
        f.render_widget(Paragraph::new(header), rows[0]);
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

            let lay = overview_layout(area);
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

            let gpu_pct = m.gpu_usage.1 * 100.0;
            components::stat(f, cards[1], "◈ GPU",
                format!("{gpu_pct:.0}%"),
                format!("{} MHz   {:.1} W", m.gpu_usage.0, m.gpu_power), s.focus == 1);
            components::mini_history(f, cards[1], &h.gpu.to_vec(), 100.0, HistoryKind::Usage);

            match &s.collector.latest_mem {
                Some(a) => {
                    let b = components::panel_focused("▣ RAM", s.focus == 2);
                    let inner = b.inner(cards[2]);
                    f.render_widget(b, cards[2]);
                    f.render_widget(
                        Paragraph::new(vec![
                            Line::from(Span::styled(
                                format!("{:.0}%  {:.1}/{:.1} GB", a.used_pct(), a.used as f64 / GIB, a.total as f64 / GIB),
                                Style::new().fg(BRIGHT).bold(),
                            )),
                            Line::from(vec![
                                Span::styled("■ ", Style::new().fg(crate::theme::COOL)),
                                Span::styled(format!("App {:.1}", a.app as f64 / GIB), Style::new().fg(DIM)),
                                Span::styled(" · ", Style::new().fg(DIM)),
                                Span::styled("■ ", Style::new().fg(crate::theme::FROST)),
                                Span::styled(format!("Wired {:.1}", a.wired as f64 / GIB), Style::new().fg(DIM)),
                                Span::styled(" · ", Style::new().fg(DIM)),
                                Span::styled("■ ", Style::new().fg(crate::theme::TITLE)),
                                Span::styled(format!("Comp {:.1}", a.compressed as f64 / GIB), Style::new().fg(DIM)),
                            ]),
                        ]),
                        inner,
                    );
                    let app_h = h.app_pct.to_vec();
                    let wired_h = h.wired_pct.to_vec();
                    let comp_h = h.comp_pct.to_vec();
                    components::stacked_mini_history(
                        f,
                        cards[2],
                        [
                            (&app_h, crate::theme::COOL),
                            (&wired_h, crate::theme::FROST),
                            (&comp_h, crate::theme::TITLE),
                        ],
                        100.0,
                    );
                }
                None => {
                    components::stat(f, cards[2], "▣ RAM",
                        format!("{:.1} / {:.1} GB", m.memory.ram_usage as f64 / GIB, m.memory.ram_total as f64 / GIB),
                        format!("swap {:.1} GB", m.memory.swap_usage as f64 / GIB), s.focus == 2);
                    components::mini_history(f, cards[2], &h.ram_pct.to_vec(), 100.0, HistoryKind::Usage);
                }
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
            let fan_rpm: f32 = if s.fans.available {
                s.fans.fans.iter().map(|x| x.actual).sum()
            } else {
                0.0
            };
            let fan_note = if !s.fans.available || s.fans.fans.is_empty() {
                String::new()
            } else if fan_rpm < 1.0 {
                "   passive".to_string()
            } else {
                format!("   {fan_rpm:.0} RPM")
            };
            components::stat(f, cards[3], "◌ Thermals",
                format!("{ct:.0} °C"),
                format!("GPU {gt:.0} · hot {hot:.0} °C{fan_note}"), s.focus == 3);
            components::mini_history(f, cards[3], &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);

            components::stat(f, cards[4], "ϟ Power",
                format!("{total_power:.1} W"),
                format!("CPU {cpu_p_label}   GPU {:.1}   ANE {:.1}", m.gpu_power, m.ane_power), s.focus == 4);
            let power_max = h.total_power.to_vec().iter().copied().fold(1.0, f32::max);
            components::mini_history(f, cards[4], &h.total_power.to_vec(), power_max, HistoryKind::Power);

            if lay.processes.height >= 4 {
                let sort_label = if s.processes.sort_mem { "MEM" } else { "CPU" };
                let proc_title = if s.processes.filter.is_empty() {
                    format!("▤ Processes · top {sort_label}")
                } else {
                    format!("▤ Processes · top {sort_label} [{}]", s.processes.filter)
                };
                let process_panel = components::panel_focused(&proc_title, s.focus == 5);
                let process_inner = process_panel.inner(lay.processes);
                f.render_widget(process_panel, lay.processes);
                let name_width = process_inner.width.saturating_sub(15) as usize;
                let mut lines = vec![Line::from(Span::styled(
                    format!("{:<name_width$} {:>5} {:>7}", "Name", "CPU", "MEM"), Style::new().fg(crate::theme::TITLE),
                ))];
                lines.extend(s.processes.view().into_iter().take(process_inner.height.saturating_sub(1) as usize).map(|p| {
                    let name: String = p.name.chars().take(name_width).collect();
                    Line::from(vec![
                        Span::styled(format!("{name:<name_width$} "), Style::new().fg(BRIGHT)),
                        Span::styled(format!("{:>4.0}% {:>5.0}MB", p.cpu, p.mem_bytes as f64 / MIB), Style::new().fg(DIM)),
                    ])
                }));
                f.render_widget(Paragraph::new(lines), process_inner);

                // Keep core-cluster history on the CPU detail tab.
                let rx = h.net_rx.last().copied().unwrap_or(0.0);
                let tx = h.net_tx.last().copied().unwrap_or(0.0);
                let rx_history = h.net_rx.to_vec();
                let tx_history = h.net_tx.to_vec();
                let traffic: Vec<f32> = rx_history.iter().zip(tx_history.iter()).map(|(rx, tx)| rx + tx).collect();
                let traffic_max = traffic.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.network, "⇅ Network", format!("↓ {}    ↑ {}", fmt_rate(rx as f64), fmt_rate(tx as f64)), &traffic, traffic_max, HistoryKind::Usage, s.focus == 6);

                let disk_read = h.disk_read.last().copied().unwrap_or(0.0);
                let disk_write = h.disk_write.last().copied().unwrap_or(0.0);
                let read_history = h.disk_read.to_vec();
                let write_history = h.disk_write.to_vec();
                let disk_io: Vec<f32> = read_history.iter().zip(write_history.iter()).map(|(read, write)| read + write).collect();
                let disk_max = disk_io.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.disk, "◧ Disk I/O", format!("R {}    W {}", fmt_rate(disk_read as f64), fmt_rate(disk_write as f64)), &disk_io, disk_max, HistoryKind::Power, s.focus == 7);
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
                m.gpu_power / p_peak.max(0.01),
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
            let max = rx_hist.iter().chain(tx_hist.iter()).cloned().fold(1.0f32, f32::max);
            let boxes = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, boxes[0], "DOWNLOAD", fmt_rate(rx0), &rx_hist, max, HistoryKind::Usage, false);
            components::overview_chart(f, boxes[1], "UPLOAD", fmt_rate(tx0), &tx_hist, max, HistoryKind::Power, false);

            let iface_block = Block::bordered()
                .border_style(Style::new().fg(BORDER_NORMAL))
                .title(Line::from(vec![
                    Span::styled(" Interfaces ", Style::new().fg(BRIGHT).bold()),
                    Span::styled(format!(" {} ", h.net_ifaces.len()), Style::new().fg(DIM)),
                ]));
            let iface_inner = iface_block.inner(v[2]);
            f.render_widget(iface_block, v[2]);
            let mut lines: Vec<Line> = Vec::new();
            for (name, rx, tx) in h.net_ifaces.iter().take(iface_inner.height as usize) {
                let active = (*rx + *tx) > 1.0;
                let val = if active { BRIGHT } else { DIM };
                lines.push(Line::from(vec![
                    Span::styled(format!("{name:<10}"), Style::new().fg(DIM)),
                    Span::styled(format!("↓ {:>10}    ", fmt_rate(*rx)), Style::new().fg(val)),
                    Span::styled(format!("↑ {:>10}", fmt_rate(*tx)), Style::new().fg(val)),
                ]));
            }
            if lines.is_empty() {
                lines.push(Line::from(Span::styled("no interfaces yet…", Style::new().fg(DIM))));
            }
            f.render_widget(Paragraph::new(lines), iface_inner);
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
            components::overview_chart(f, boxes[0], "READ", fmt_rate(read), &read_history, max, HistoryKind::Usage, false);
            components::overview_chart(f, boxes[1], "WRITE", fmt_rate(write), &write_history, max, HistoryKind::Power, false);

            let card_rows = Layout::vertical([Constraint::Length(4), Constraint::Length(4), Constraint::Min(0)]).split(v[2]);
            metric_box(f, card_rows[0], "Read Throughput", "IO", fmt_rate(read), format!("peak {}", fmt_rate(r_peak as f64)), read as f32 / max);
            metric_box(f, card_rows[1], "Write Throughput", "IO", fmt_rate(write), format!("peak {}", fmt_rate(w_peak as f64)), write as f32 / max);
        }
        "MEM" => {
            let am = s.collector.latest_mem.as_ref();
            let used_pct = am.map(|a| a.used_pct()).unwrap_or(0.0);
            let title = format!("▣ RAM  {used_pct:.0}%");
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

            let denom = total0.max(0.01);
            let avg_of = |xs: &[f32], fallback: f32| if xs.is_empty() { fallback } else { xs.iter().sum::<f32>() / xs.len() as f32 };
            let gpu_hist = h.gpu_power.to_vec();
            let ane_hist = h.ane_power.to_vec();
            let card_rows = Layout::vertical([
                Constraint::Length(4),
                Constraint::Length(4),
                Constraint::Length(4),
                Constraint::Min(0),
            ])
            .split(v[2]);
            let cpu_badge = if use_smc_cpu { "SMC PZC0" } else { "SHARE" };
            metric_box(
                f,
                card_rows[0],
                "CPU",
                cpu_badge,
                format!("{cpu_w:.2} W"),
                format!("avg {:.2} W  peak {:.2} W", avg_of(&cpu_hist, cpu_w), cpu_peak),
                cpu_w / denom,
            );
            metric_box(
                f,
                card_rows[1],
                "GPU",
                if use_smc_cpu || cpu_missing { "OF SYS" } else { "SHARE" },
                format!("{:.2} W", m.gpu_power),
                format!("avg {:.2} W  peak {:.2} W", avg_of(&gpu_hist, m.gpu_power), gpu_hist.iter().copied().fold(0.0f32, f32::max)),
                m.gpu_power / denom,
            );
            metric_box(
                f,
                card_rows[2],
                "ANE",
                if use_smc_cpu || cpu_missing { "OF SYS" } else { "SHARE" },
                format!("{:.2} W", m.ane_power),
                format!("avg {:.2} W  peak {:.2} W", avg_of(&ane_hist, m.ane_power), ane_hist.iter().copied().fold(0.0f32, f32::max)),
                m.ane_power / denom,
            );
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
            let total_rpm: f32 = fans.iter().map(|f| f.actual).sum();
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
            } else if total_rpm < 1.0 {
                "passive".to_string()
            } else {
                format!("{total_rpm:.0} RPM")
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

    let footer = Paragraph::new(Line::from(Span::styled(
        if s.processes.filter_mode {
            " type to filter   Backspace delete   Enter apply   Esc cancel".to_string()
        } else if s.tab == 0 {
            format!(" ↑↓←→ focus   Enter open   / processes   +/- {}ms   q quit", s.interval_ms)
        } else if TABS[s.tab] == "PROCESSES" {
            " j/k move  / filter  Enter CPU/MEM  Esc back  q quit".to_string()
        } else if TABS[s.tab] == "THERMALS" {
            " Esc back   q quit".to_string()
        } else {
            format!(" Esc back   1-9 views   +/- {}ms   q quit", s.interval_ms)
        },
        Style::new().fg(DIM),
    )));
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

