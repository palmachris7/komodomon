use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::app::{AppState, TAB_LABELS, TABS};
use crate::components::{self, GaugeKind, HistoryKind};
use crate::theme::{ACCENT, BRIGHT, DIM, WARM, temp_color, usage_color};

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
pub fn focus_rect(focus: usize, area: ratatui::layout::Rect) -> ratatui::layout::Rect {
    let l = overview_layout(area);
    match focus {
        0..=4 => l.cards[focus],
        5 => l.processes,
        6 => l.network,
        _ => l.disk,
    }
}

fn center(r: ratatui::layout::Rect) -> (f32, f32) {
    (
        r.x as f32 + r.width as f32 / 2.0,
        r.y as f32 + r.height as f32 / 2.0,
    )
}

/// First visible row of a list of `visible` rows that keeps `selected` on screen.
fn scroll_offset(selected: usize, visible: usize) -> usize {
    selected.saturating_sub(visible.saturating_sub(1))
}

/// Spatial arrow navigation over the 8 cells. The grid is not uniform
/// (CPU spans two columns, network/disk stack under Power), so pick the
/// nearest cell in the asked direction, weighting sideways drift heavily.
/// Returns `focus` if none.
pub fn neighbor(focus: usize, dx: i32, dy: i32, area: ratatui::layout::Rect) -> usize {
    let from = center(focus_rect(focus, area));
    let mut best = focus;
    let mut best_cost = f32::MAX;
    for i in 0..8 {
        if i == focus {
            continue;
        }
        let c = center(focus_rect(i, area));
        let vx = c.0 - from.0;
        let vy = c.1 - from.1;
        if dx != 0 && vx * dx as f32 <= 0.0 {
            continue;
        }
        if dy != 0 && vy * dy as f32 <= 0.0 {
            continue;
        }
        let (along, across) = if dx != 0 {
            (vx.abs(), vy.abs())
        } else {
            (vy.abs(), vx.abs())
        };
        let cost = along + across * 6.0;
        if cost < best_cost {
            best_cost = cost;
            best = i;
        }
    }
    best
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
        assert_eq!(scroll_offset(0, 10), 0);
        assert_eq!(scroll_offset(9, 10), 0);
        assert_eq!(scroll_offset(10, 10), 1);
        assert_eq!(scroll_offset(25, 10), 16);
        // Degenerate: no room for rows.
        assert_eq!(scroll_offset(5, 0), 5);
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
        let area = Rect::new(0, 0, 100, 30);
        assert_eq!(neighbor(0, 1, 0, area), 1); // CPU -> GPU
        assert_eq!(neighbor(3, 0, -1, area), 0); // Thermals -> CPU
        assert_eq!(neighbor(3, 0, 1, area), 5); // Thermals -> Processes
        assert_eq!(neighbor(6, 0, 1, area), 7); // Network -> Disk
        assert_eq!(neighbor(7, 0, -1, area), 6); // Disk -> Network
        assert_eq!(neighbor(6, 0, -1, area), 4); // Network -> Power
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

    // Breadcrumb only when drilled in. Overview needs no label.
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

            let lay = overview_layout(area);
            let cards = lay.cards;

            let cpu_pct = m.cpu_usage_pct * 100.0;
            components::stat(f, cards[0], "◉ CPU",
                format!("{cpu_pct:.0}%"),
                format!("load {:.2}   {:.1} W", sysinfo::System::load_average().one, m.cpu_power), s.focus == 0);
            components::mini_history(f, cards[0], &h.cpu.to_vec(), 100.0, HistoryKind::Usage);

            let gpu_pct = m.gpu_usage.1 * 100.0;
            components::stat(f, cards[1], "◈ GPU",
                format!("{gpu_pct:.0}%"),
                format!("{} MHz   {:.1} W", m.gpu_usage.0, m.gpu_power), s.focus == 1);
            components::mini_history(f, cards[1], &h.gpu.to_vec(), 100.0, HistoryKind::Usage);

            match &s.collector.latest_mem {
                Some(a) => components::stat(f, cards[2], "▣ Ram",
                    format!("{:.0}%  {:.1}/{:.1} GB", a.used_pct(), a.used as f64 / 1e9, a.total as f64 / 1e9),
                    format!("App {:.1} · Wired {:.1} · Comp {:.1}", a.app as f64 / 1e9, a.wired as f64 / 1e9, a.compressed as f64 / 1e9), s.focus == 2),
                None => components::stat(f, cards[2], "▣ Ram",
                    format!("{:.1} / {:.1} GB", m.memory.ram_usage as f64 / 1e9, m.memory.ram_total as f64 / 1e9),
                    format!("swap {:.1} GB", m.memory.swap_usage as f64 / 1e9), s.focus == 2),
            }
            components::mini_history(f, cards[2], &h.ram_pct.to_vec(), 100.0, HistoryKind::Usage);

            // Fans are a temperature response, not a KPI of their own: at idle
            // they read 0 rpm and the card said nothing. Fold them in here and
            // show the RPM only while they actually spin.
            let ct = m.temp.cpu_temp_avg;
            let gt = m.temp.gpu_temp_avg;
            let hot = ct.max(gt);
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
                format!("GPU {gt:.0} · peak {hot:.0} °C{fan_note}"), s.focus == 3);
            components::mini_history(f, cards[3], &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);

            components::stat(f, cards[4], "⚡ Power",
                format!("{:.1} W", m.all_power),
                format!("CPU {:.1}   GPU {:.1}   ANE {:.1}", m.cpu_power, m.gpu_power, m.ane_power), s.focus == 4);
            let power_max = h.total_power.to_vec().iter().copied().fold(1.0, f32::max);
            components::mini_history(f, cards[4], &h.total_power.to_vec(), power_max, HistoryKind::Power);

            if lay.processes.height >= 4 {
                let process_panel = components::panel_focused("▤ Processes · top CPU", s.focus == 5);
                let process_inner = process_panel.inner(lay.processes);
                f.render_widget(process_panel, lay.processes);
                let name_width = process_inner.width.saturating_sub(13) as usize;
                let mut lines = vec![Line::from(Span::styled(
                    format!("{:<name_width$} {:>5} {:>5}", "Name", "CPU", "MEM"), Style::new().fg(crate::theme::TITLE),
                ))];
                lines.extend(s.processes.procs.iter().take(process_inner.height.saturating_sub(1) as usize).map(|p| {
                    let name: String = p.name.chars().take(name_width).collect();
                    Line::from(vec![
                        Span::styled(format!("{name:<name_width$} "), Style::new().fg(BRIGHT)),
                        Span::styled(format!("{:>4.0}% {:>4.0}M", p.cpu, p.mem_bytes as f64 / 1e6), Style::new().fg(DIM)),
                    ])
                }));
                f.render_widget(Paragraph::new(lines), process_inner);

                // Keep core-cluster history on the CPU detail tab.
                let rx = h.net_rx.last().copied().unwrap_or(0.0);
                let tx = h.net_tx.last().copied().unwrap_or(0.0);
                let rate = |bps: f32| if bps >= 1e6 { format!("{:.1} MB/s", bps / 1e6) } else { format!("{:.0} KB/s", bps / 1e3) };
                let rx_history = h.net_rx.to_vec();
                let tx_history = h.net_tx.to_vec();
                let traffic: Vec<f32> = rx_history.iter().zip(tx_history.iter()).map(|(rx, tx)| rx + tx).collect();
                let traffic_max = traffic.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.network, "Network", format!("↓ {}    ↑ {}", rate(rx), rate(tx)), &traffic, traffic_max, HistoryKind::Usage, s.focus == 6);

                let disk_read = h.disk_read.last().copied().unwrap_or(0.0);
                let disk_write = h.disk_write.last().copied().unwrap_or(0.0);
                let read_history = h.disk_read.to_vec();
                let write_history = h.disk_write.to_vec();
                let disk_io: Vec<f32> = read_history.iter().zip(write_history.iter()).map(|(read, write)| read + write).collect();
                let disk_max = disk_io.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.disk, "Disk I/O", format!("R {}    W {}", rate(disk_read as f32), rate(disk_write as f32)), &disk_io, disk_max, HistoryKind::Power, s.focus == 7);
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
            let v = Layout::vertical([
                Constraint::Length(2),
                Constraint::Percentage(55),
                Constraint::Min(4),
            ])
            .split(inner);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled(format!("{:.0}% total", m.cpu_usage_pct * 100.0), Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!("   load {:.2} {:.2} {:.2}", load.one, load.five, load.fifteen), Style::new().fg(DIM)),
                    ]),
                    Line::from(Span::styled(
                        format!("{} {:.1}% @{}MHz   {} {:.1}% @{}MHz   {:.1}W",
                            s.ecpu_label, m.ecpu_usage.1 * 100.0, m.ecpu_usage.0,
                            s.pcpu_label, m.pcpu_usage.1 * 100.0, m.pcpu_usage.0, m.cpu_power),
                        Style::new().fg(DIM),
                    )),
                ]),
                v[0],
            );
            let cluster_charts = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(v[1]);
            components::overview_chart(f, cluster_charts[0], "E-CORES", format!("{:.0}%", m.ecpu_usage.1 * 100.0), &h.ecpu.to_vec(), 100.0, HistoryKind::Usage, false);
            components::overview_chart(f, cluster_charts[1], "P-CORES", format!("{:.0}%", m.pcpu_usage.1 * 100.0), &h.pcpu.to_vec(), 100.0, HistoryKind::Usage, false);
            let buf = f.buffer_mut();
            let rest = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).split(v[2]);
            components::dual_gauge(
                rest[0],
                buf,
                (&s.ecpu_label, m.ecpu_usage.1),
                (&s.pcpu_label, m.pcpu_usage.1),
                GaugeKind::Cpu,
            );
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
            let title = format!(
                "◈ GPU  {:.0}% — {} cores — @{}MHz — {:.1}W",
                m.map(|m| m.gpu_usage.1 * 100.0).unwrap_or(0.0),
                s.gpu_cores,
                m.map(|m| m.gpu_usage.0).unwrap_or(0),
                m.map(|m| m.gpu_power).unwrap_or(0.0),
            );
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            if let Some(m) = m {
                // Exact POWER skeleton: 2-line header / big chart / rest detail
                let v = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Percentage(55),
                    Constraint::Min(4),
                ])
                .split(inner);
                f.render_widget(
                    Paragraph::new(vec![
                        Line::from(vec![
                            Span::styled(format!("{:.0}% total", m.gpu_usage.1 * 100.0), Style::new().fg(BRIGHT).bold()),
                            Span::styled(format!("   {} cores", s.gpu_cores), Style::new().fg(DIM)),
                        ]),
                        Line::from(Span::styled(
                            format!("freq {}MHz   power {:.2}W   temp {:.1}°C", m.gpu_usage.0, m.gpu_power, m.temp.gpu_temp_avg),
                            Style::new().fg(DIM),
                        )),
                    ]),
                    v[0],
                );
                let buf = f.buffer_mut();
                components::history(v[1], buf, &h.gpu.to_vec(), 100.0, HistoryKind::Usage);
                let rest = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).split(v[2]);
                components::gauge(rest[0], buf, m.gpu_usage.1, format!("GPU {:.0}%", m.gpu_usage.1 * 100.0), GaugeKind::Cpu);
                // Detail grid like CPU per-core: FREQ / PWR / TEMP / CORES
                let gf = h.gpu_freq.to_vec();
                let gmax = gf.iter().copied().max().unwrap_or(1).max(1) as f32;
                let freq_pct = (m.gpu_usage.0 as f32 / gmax * 100.0).clamp(0.0, 100.0);
                let freq_hist: Vec<f32> = gf.iter().map(|x| *x as f32 / gmax * 100.0).collect();
                let pmax = h.gpu_power.to_vec().iter().cloned().fold(0.0f32, f32::max).max(1.0);
                let pwr_pct = (m.gpu_power / pmax * 100.0).clamp(0.0, 100.0);
                let temp_pct = (m.temp.gpu_temp_avg / 100.0 * 100.0).clamp(0.0, 100.0);
                let labels = vec!["USE".to_string(), "FRQ".to_string(), "PWR".to_string(), "TMP".to_string()];
                let usages = vec![m.gpu_usage.1 * 100.0, freq_pct, pwr_pct, temp_pct];
                let histories = vec![
                    h.gpu.to_vec(),
                    freq_hist,
                    h.gpu_power.to_vec().iter().map(|x| x / pmax * 100.0).collect(),
                    h.gpu_temp.to_vec(),
                ];
                components::per_core_grid(rest[1], buf, &labels, &usages, &histories);
            }
        }
        "NET" => {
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
            let rx0 = h.net_rx.last().copied().unwrap_or(0.0) as f64;
            let tx0 = h.net_tx.last().copied().unwrap_or(0.0) as f64;
            let title = format!("Net  ↓ {}  ↑ {}", fmt_rate(rx0), fmt_rate(tx0));
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let v = Layout::vertical([
                Constraint::Length(2),
                Constraint::Percentage(55),
                Constraint::Min(4),
            ])
            .split(inner);
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::styled(format!("↓ {}", fmt_rate(rx0)), Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!("   ↑ {}", fmt_rate(tx0)), Style::new().fg(BRIGHT).bold()),
                    ]),
                    Line::from(Span::styled("per-interface · no sudo required", Style::new().fg(DIM))),
                ]),
                v[0],
            );
            let buf = f.buffer_mut();
            let max = h.net_rx.to_vec().iter().chain(h.net_tx.to_vec().iter()).cloned().fold(1.0f32, f32::max);
            components::history(v[1], buf, &h.net_rx.to_vec(), max, HistoryKind::Usage);
            let ifaces = &h.net_ifaces;
            let mut lines: Vec<Line> = Vec::new();
            for (name, rx, tx) in ifaces.iter().take(v[2].height as usize) {
                let active = (*rx + *tx) > 1.0;
                let val = if active { BRIGHT } else { DIM };
                lines.push(Line::from(vec![
                    Span::styled(format!("{name:<10}"), Style::new().fg(DIM)),
                    Span::styled(format!("↓ {:>10}  ", fmt_rate(*rx)), Style::new().fg(val)),
                    Span::styled(format!("↑ {:>10}", fmt_rate(*tx)), Style::new().fg(val)),
                ]));
            }
            if lines.is_empty() {
                lines.push(Line::from(Span::styled("no interfaces yet…", Style::new().fg(DIM))));
            }
            f.render_widget(Paragraph::new(lines), v[2]);
        }
        "DISK" => {
            fn fmt_rate(bps: f64) -> String {
                if bps >= 1_000_000.0 { format!("{:.1} MB/s", bps / 1_000_000.0) }
                else if bps >= 1_000.0 { format!("{:.1} KB/s", bps / 1_000.0) }
                else { format!("{bps:.0} B/s") }
            }
            let read = s.collector.disk_read_bps;
            let write = s.collector.disk_write_bps;
            let title = format!("Disk I/O  R {}  W {}", fmt_rate(read), fmt_rate(write));
            let border = components::panel(&title);
            let inner = border.inner(area);
            f.render_widget(border, area);
            let rows = Layout::vertical([Constraint::Length(2), Constraint::Min(4)]).split(inner);
            f.render_widget(Paragraph::new(Line::from(vec![
                Span::styled(format!("READ  {}", fmt_rate(read)), Style::new().fg(BRIGHT).bold()),
                Span::styled(format!("    WRITE  {}", fmt_rate(write)), Style::new().fg(DIM)),
            ])), rows[0]);
            let read_history = h.disk_read.to_vec();
            let write_history = h.disk_write.to_vec();
            let combined: Vec<f32> = read_history.iter().zip(write_history.iter()).map(|(r, w)| r + w).collect();
            let max = combined.iter().copied().fold(1.0f32, f32::max);
            components::history(rows[1], f.buffer_mut(), &combined, max, HistoryKind::Power);
        }
        "MEM" => {
            let am = s.collector.latest_mem.as_ref();
            let app_pct = am.map(|a| a.used as f64 / a.total.max(1) as f64 * 100.0).unwrap_or(0.0);
            let title = format!("▣ Memory  used {app_pct:.0}% — swap {:.1}GB", m.map(|m| m.memory.swap_usage as f64 / 1e9).unwrap_or(0.0));
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            if let Some(m) = m {
                let mut lines = Vec::new();
                if let Some(a) = am {
                    let gb = |bytes: u64| bytes as f64 / 1e9;
                    let available = a.total.saturating_sub(a.used);
                    let meter = |label: &str, value: u64, denominator: u64| {
                        let pct = value as f64 / denominator.max(1) as f64;
                        let filled = (pct.clamp(0.0, 1.0) * 12.0).round() as usize;
                        Line::from(vec![
                            Span::styled(format!("{label:<10} {:>5.2} GB  ", gb(value)), Style::new().fg(BRIGHT)),
                            Span::styled("●".repeat(filled), Style::new().fg(ACCENT)),
                            Span::styled("○".repeat(12 - filled), Style::new().fg(DIM)),
                            Span::styled(format!(" {:>3.0}%", pct * 100.0), Style::new().fg(DIM)),
                        ])
                    };
                    lines.push(Line::from(Span::styled(format!("Total      {:.2} GB", gb(a.total)), Style::new().fg(BRIGHT).bold())));
                    lines.push(meter("Used", a.used, a.total));
                    lines.push(meter("Available", available, a.total));
                    lines.push(meter("Cached", a.cached, a.total));
                    lines.push(meter("Free", a.free, a.total));
                    lines.push(Line::from(Span::styled(format!("Swap  {:.2} GB", gb(a.swap_total)), Style::new().fg(BRIGHT).bold())));
                    lines.push(meter("Used", a.swap_used, a.swap_total));
                    lines.push(meter("Free", a.swap_total.saturating_sub(a.swap_used), a.swap_total));
                    lines.push(Line::from(Span::styled(format!("App {:.1} · Wired {:.1} · Compressed {:.1} GB   Pressure {}", gb(a.app), gb(a.wired), gb(a.compressed), a.pressure_str()), Style::new().fg(DIM))));
                } else {
                    lines.push(Line::from(Span::styled(format!("Used {:.1}%   Swap {:.2}/{:.2} GB", app_pct, m.memory.swap_usage as f64 / 1e9, m.memory.swap_total as f64 / 1e9), Style::new().fg(BRIGHT))));
                    lines.push(Line::from(Span::styled("Apple memory breakdown unavailable", Style::new().fg(DIM))));
                }
                let rows = Layout::vertical([Constraint::Length(9), Constraint::Min(4)]).split(inner);
                f.render_widget(Paragraph::new(lines), rows[0]);
                components::history(rows[1], f.buffer_mut(), &h.ram_pct.to_vec(), 100.0, HistoryKind::Usage);
            }
        }
        "POWER" => {
            let title = format!("⚡ Power  {:.1}W total", m.map(|m| m.all_power).unwrap_or(0.0));
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            if let Some(m) = m {
                let v = Layout::vertical([Constraint::Length(2), Constraint::Percentage(65), Constraint::Min(5)]).split(inner);
                f.render_widget(
                    Paragraph::new(vec![
                        Line::from(vec![
                            Span::styled(format!("{:.2}W total", m.all_power), Style::new().fg(BRIGHT).bold()),
                            Span::styled(format!("   sys {:.2}W", m.sys_power), Style::new().fg(DIM)),
                        ]),
                        Line::from(Span::styled(format!("CPU {:.2}W   GPU {:.2}W   ANE {:.2}W", m.cpu_power, m.gpu_power, m.ane_power), Style::new().fg(DIM))),
                    ]),
                    v[0],
                );
                let buf = f.buffer_mut();
                let max = h.total_power.to_vec().iter().cloned().fold(0.0f32, f32::max).max(1.0);
                components::history(v[1], buf, &h.total_power.to_vec(), max, HistoryKind::Power);
                let rest = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(v[2]);
                let total_ratio = (m.all_power / max).clamp(0.0, 1.0);
                components::gauge(rest[0], buf, total_ratio, format!("{:.1}W", m.all_power), GaugeKind::Power);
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

            // Under the boxes: one row per fan, then what its window did.
            let n = fans.len() as u16;
            let rest =
                Layout::vertical([Constraint::Length(n + 1), Constraint::Length(n), Constraint::Min(0)])
                    .split(v[2]);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!(
                        " {:<10}{:>7}  {:<14}{:>5}  {:<7}{}",
                        "Fan", "RPM", "Load", "%", "Mode", "Range"
                    ),
                    Style::new().fg(DIM),
                ))),
                Rect::new(rest[0].x, rest[0].y, rest[0].width, 1),
            );
            let bar_w = 14usize;
            for (i, fan) in fans.iter().enumerate() {
                let row = rest[0].y + 1 + i as u16;
                if row >= rest[0].bottom() {
                    break;
                }
                let mode = crate::fans::FanTelemetry::mode_str(fan);
                let ratio = (fan.actual / fan.max.max(1.0)).clamp(0.0, 1.0);
                let color = usage_color(ratio * 100.0);
                let filled = (ratio * bar_w as f32).round() as usize;
                let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_w - filled));
                let name: String = fan.name.chars().take(10).collect();
                let mark = if i == s.fan_sel { "▸" } else { " " };
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(mark.to_string(), Style::new().fg(ACCENT)),
                        Span::styled(format!("{name:<10}"), Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!("{:>7.0}", fan.actual), Style::new().fg(color).bold()),
                        Span::styled("  ", Style::new()),
                        Span::styled(format!("{bar:<14}"), Style::new().fg(color)),
                        Span::styled(format!("{:>5.0}  ", ratio * 100.0), Style::new().fg(DIM)),
                        Span::styled(
                            format!("{mode:<7}"),
                            Style::new().fg(if mode == "AUTO" { DIM } else { WARM }),
                        ),
                        Span::styled(format!("{:.0}–{:.0}", fan.min, fan.max), Style::new().fg(DIM)),
                    ])),
                    Rect::new(rest[0].x, row, rest[0].width, 1),
                );
            }

            for (i, fan) in fans.iter().enumerate() {
                let row = rest[1].y + i as u16;
                if row >= rest[1].bottom() {
                    break;
                }
                let hist = s.fans.rpm_hist.get(i).map(Vec::as_slice).unwrap_or(&[]);
                let avg = if hist.is_empty() {
                    fan.actual
                } else {
                    hist.iter().sum::<f32>() / hist.len() as f32
                };
                let peak = hist.iter().copied().fold(fan.actual, f32::max);
                let floor = hist.iter().copied().fold(fan.actual, f32::min);
                // Net move across the window, not against its own average.
                let delta = fan.actual - hist.first().copied().unwrap_or(fan.actual);
                let (trend, trend_color) = if hist.len() < 3 || delta.abs() < 25.0 {
                    ("steady ", DIM)
                } else if delta > 0.0 {
                    ("rising ", WARM)
                } else {
                    ("falling", crate::theme::COOL)
                };
                let name: String = fan.name.chars().take(10).collect();
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("{name:<10} "), Style::new().fg(DIM)),
                        Span::styled(format!("avg {:>5.0}", avg), Style::new().fg(DIM)),
                        Span::styled(
                            format!("   peak {:>5.0}", peak),
                            Style::new().fg(usage_color(peak / fan.max.max(1.0) * 100.0)),
                        ),
                        Span::styled(format!("   min {:>5.0}", floor), Style::new().fg(DIM)),
                        Span::styled(format!("   target {:>5.0}", fan.target), Style::new().fg(DIM)),
                        Span::styled(format!("   {trend}"), Style::new().fg(trend_color)),
                    ])),
                    Rect::new(rest[1].x, row, rest[1].width, 1),
                );
            }

            // Manual fan control. Only offered when running as root, since the
            // SMC write path is root-only; otherwise just say so.
            let ctl = if s.fans.writable() {
                let fan = &fans[s.fan_sel.min(fans.len() - 1)];
                format!(
                    "▸ {}   {}   ←→ 100 RPM   shift←→ 500   m auto/manual   f full   space {}",
                    fan.name,
                    crate::fans::FanTelemetry::mode_str(fan),
                    if s.fan_linked { "linked" } else { "separate" },
                )
            } else {
                "read-only — run with sudo to change fan speed".to_string()
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(ctl, Style::new().fg(if s.fans.writable() { WARM } else { DIM })),
                    Span::styled(
                        if s.fan_msg.is_empty() {
                            String::new()
                        } else {
                            format!("   — {}", s.fan_msg)
                        },
                        Style::new().fg(DIM),
                    ),
                ])),
                Rect::new(rest[2].x, rest[2].y, rest[2].width, 1),
            );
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
            // Keep the selection on screen: scroll the window instead of
            // letting it walk off the bottom of a long list.
            let visible = rows_p.len().saturating_sub(1);
            let offset = scroll_offset(s.processes.selected, visible);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("{:<7} {:<28} {:>6} {:>9}", "PID", "Name", "CPU%", "MEM"), Style::new().fg(DIM)),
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
                        Span::styled(format!("{:>7.0}M", p.mem_bytes as f64 / 1e6), dim),
                    ])),
                    rows_p[row],
                );
            }
        }
    }

    let footer = Paragraph::new(Line::from(Span::styled(
        if s.tab == 0 {
            format!(" ↑↓←→ focus   Enter open   / processes   +/- {}ms   q quit", s.interval_ms)
        } else if TABS[s.tab] == "PROCESSES" {
            " j/k move  / filter  Enter CPU/MEM  Esc back  q quit".to_string()
        } else if TABS[s.tab] == "THERMALS" {
            " ↑↓ fan   ←→ ±100   shift←→ ±500   m auto/manual   f full   a all auto   space link   Q keep   Esc back   q quit".to_string()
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




