use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::app::{AppState, TAB_LABELS, TABS};
use crate::components::{self, GaugeKind, HistoryKind};
use crate::theme::{ACCENT, BRIGHT, DIM, TITLE, temp_color};

fn hot_fallback(a: f32, b: f32) -> f32 {
    a.max(b)
}

/// Overview grid regions, shared by drawing and hit-testing.
pub struct OverviewLayout {
    pub cards: [ratatui::layout::Rect; 6],
    pub processes: ratatui::layout::Rect,
    pub network: ratatui::layout::Rect,
    pub disk: ratatui::layout::Rect,
}

/// Card index (row-major) -> detail tab index.
pub const CARD_TABS: [usize; 6] = [1, 2, 3, 7, 4, 8];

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
    let top = Layout::horizontal([
        Constraint::Percentage(33),
        Constraint::Percentage(34),
        Constraint::Percentage(33),
    ])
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
        cards: [top[0], top[1], top[2], bottom[0], bottom[1], bottom[2]],
        processes,
        network,
        disk,
    }
}

/// Card index under (x, y) in the overview, if any.
pub fn card_at(x: u16, y: u16, area: ratatui::layout::Rect) -> Option<usize> {
    overview_layout(area)
        .cards
        .iter()
        .position(|r| r.width > 0 && r.height > 0 && r.contains((x, y).into()))
}

/// Tab index for the lower overview panels: processes / net / disk.
pub fn panel_at(x: u16, y: u16, area: ratatui::layout::Rect) -> Option<usize> {
    let l = overview_layout(area);
    let hit = |r: &ratatui::layout::Rect| r.width > 0 && r.height > 0 && r.contains((x, y).into());
    if hit(&l.processes) {
        Some(9)
    } else if hit(&l.network) {
        Some(5)
    } else if hit(&l.disk) {
        Some(6)
    } else {
        None
    }
}

/// Interpolate the card<->panel morph rect with an ease-out cubic. `t` in 0..1.
pub fn transition_rect(
    from: ratatui::layout::Rect,
    to: ratatui::layout::Rect,
    t: f32,
) -> ratatui::layout::Rect {
    let e = 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
    let lerp = |a: u16, b: u16| (a as f32 + (b as f32 - a as f32) * e).round() as u16;
    ratatui::layout::Rect::new(
        lerp(from.x, to.x),
        lerp(from.y, to.y),
        lerp(from.width, to.width),
        lerp(from.height, to.height),
    )
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ratatui::layout::Rect;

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
    fn transition_hits_both_ends() {
        let a = Rect::new(0, 1, 30, 10);
        let b = Rect::new(0, 1, 100, 30);
        assert_eq!(transition_rect(a, b, 0.0), a);
        assert_eq!(transition_rect(a, b, 1.0), b);
    }

    #[test]
    fn card_at_matches_card_rects() {
        let area = Rect::new(0, 0, 100, 30);
        for (i, card) in overview_layout(area).cards.iter().enumerate() {
            if card.width > 0 && card.height > 0 {
                assert_eq!(card_at(card.x, card.y, area), Some(i));
            }
        }
    }
}

pub fn draw(f: &mut Frame, s: &AppState) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(f.area());

    // Breadcrumb: persistent "where am I" cue, replaces the tab bar.
    let crumbs = if s.tab == 0 {
        Line::from(Span::styled(" Overview", Style::new().fg(TITLE)))
    } else {
        Line::from(vec![
            Span::styled(" ‹ Overview", Style::new().fg(DIM)),
            Span::styled(" / ", Style::new().fg(DIM)),
            Span::styled(TAB_LABELS[s.tab], Style::new().fg(BRIGHT).bold()),
        ])
    };
    f.render_widget(Paragraph::new(crumbs), rows[0]);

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
            let top = [cards[0], cards[1], cards[2]];
            let bottom = [cards[3], cards[4], cards[5]];

            let cpu_pct = m.cpu_usage_pct * 100.0;
            components::stat(f, top[0], "◉ CPU",
                format!("{cpu_pct:.0}%"),
                format!("load {:.2}   {:.1} W", sysinfo::System::load_average().one, m.cpu_power), s.focus == 0);
            components::mini_history(f, top[0], &h.cpu.to_vec(), 100.0, HistoryKind::Usage);

            let gpu_pct = m.gpu_usage.1 * 100.0;
            components::stat(f, top[1], "◈ GPU",
                format!("{gpu_pct:.0}%"),
                format!("{} MHz   {:.1} W", m.gpu_usage.0, m.gpu_power), s.focus == 1);
            components::mini_history(f, top[1], &h.gpu.to_vec(), 100.0, HistoryKind::Usage);

            match &s.collector.latest_mem {
                Some(a) => components::stat(f, top[2], "▣ Memory pressure",
                    a.pressure_str().to_string(),
                    format!("Used {:.1}/{:.1} GB · {:.0}%", a.used as f64 / 1e9, a.total as f64 / 1e9, a.used_pct()), s.focus == 2),
                None => components::stat(f, top[2], "▣ Ram",
                    format!("{:.1} / {:.1} GB", m.memory.ram_usage as f64 / 1e9, m.memory.ram_total as f64 / 1e9),
                    format!("swap {:.1} GB", m.memory.swap_usage as f64 / 1e9), s.focus == 2),
            }
            components::mini_history(f, top[2], &h.memory_pressure.to_vec(), 100.0, HistoryKind::Memory);

            let ct = m.temp.cpu_temp_avg;
            let gt = m.temp.gpu_temp_avg;
            let hot = ct.max(gt);
            components::stat(f, bottom[0], "° Temp",
                format!("{ct:.0} °C"),
                format!("GPU {gt:.0} °C   peak {hot:.0} °C"), s.focus == 3);
            components::mini_history(f, bottom[0], &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);

            components::stat(f, bottom[1], "⚡ Power",
                format!("{:.1} W", m.all_power),
                format!("CPU {:.1}   GPU {:.1}   ANE {:.1}", m.cpu_power, m.gpu_power, m.ane_power), s.focus == 4);
            let power_max = h.total_power.to_vec().iter().copied().fold(1.0, f32::max);
            components::mini_history(f, bottom[1], &h.total_power.to_vec(), power_max, HistoryKind::Power);

            if s.fans.available && !s.fans.fans.is_empty() {
                let f0 = &s.fans.fans[0];
                let total: f32 = s.fans.fans.iter().map(|x| x.actual).sum();
                components::stat(f, bottom[2], "◌ Fans",
                    format!("{total:.0} RPM"),
                    format!("{} {}  +{} more", f0.name, crate::fans::FanTelemetry::mode_str(f0), s.fans.fans.len().saturating_sub(1)), s.focus == 5);
            } else {
                components::stat(f, bottom[2], "◌ Fans",
                    "—".to_string(),
                    "fanless Mac".to_string(), s.focus == 5);
            }

            if lay.processes.height >= 4 {
                let process_panel = components::panel("▤ Processes · top CPU");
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
                components::overview_chart(f, lay.network, "Network", format!("↓ {}    ↑ {}", rate(rx), rate(tx)), &traffic, traffic_max, HistoryKind::Memory);

                let disk_read = h.disk_read.last().copied().unwrap_or(0.0);
                let disk_write = h.disk_write.last().copied().unwrap_or(0.0);
                let read_history = h.disk_read.to_vec();
                let write_history = h.disk_write.to_vec();
                let disk_io: Vec<f32> = read_history.iter().zip(write_history.iter()).map(|(read, write)| read + write).collect();
                let disk_max = disk_io.iter().copied().fold(1.0f32, f32::max);
                components::overview_chart(f, lay.disk, "Disk I/O", format!("R {}    W {}", rate(disk_read as f32), rate(disk_write as f32)), &disk_io, disk_max, HistoryKind::Power);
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
            components::overview_chart(f, cluster_charts[0], "E-CORES", format!("{:.0}%", m.ecpu_usage.1 * 100.0), &h.ecpu.to_vec(), 100.0, HistoryKind::Usage);
            components::overview_chart(f, cluster_charts[1], "P-CORES", format!("{:.0}%", m.pcpu_usage.1 * 100.0), &h.pcpu.to_vec(), 100.0, HistoryKind::Usage);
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
            components::history(v[1], buf, &h.net_rx.to_vec(), max, HistoryKind::Memory);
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
                components::history(rows[1], f.buffer_mut(), &h.memory_pressure.to_vec(), 100.0, HistoryKind::Memory);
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
            let title = format!("° Temp  CPU {ct0:.0}°C");
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            if let Some(m) = m {
                let ct = m.temp.cpu_temp_avg;
                let gt = m.temp.gpu_temp_avg;
                let (sens_line, avg, hot) = match &s.fans.temps {
                    Some(t) => {
                        let hs = t.hottest.as_ref().map(|(k, v)| format!("{k} {v:.1}°C")).unwrap_or_else(|| "—".into());
                        (format!("{} sensors  avg {:.1}°C  hot {}", t.sensor_count(), t.avg, hs), t.avg, t.hottest.as_ref().map(|(_, v)| *v).unwrap_or(hot_fallback(ct, gt)))
                    }
                    None => ("SMC unavailable".into(), ct, hot_fallback(ct, gt)),
                };
                let v = Layout::vertical([Constraint::Length(2), Constraint::Percentage(55), Constraint::Min(1)]).split(inner);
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
                let buf = f.buffer_mut();
                components::history(v[1], buf, &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);
                let _ = (avg, hot);
            }
        }
        "FANS" => {
            if !s.fans.available || s.fans.fans.is_empty() {
                let b = components::panel("◌ Fans · read-only");
                let inner = b.inner(area);
                f.render_widget(b, area);
                f.render_widget(Paragraph::new("No fans found (fanless Mac?) — nothing to control."), inner);
                return;
            }
            let title = format!("◌ Fans · read-only — {} fan(s)", s.fans.fans.len());
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            let rows_fan = Layout::vertical(vec![Constraint::Length(3); s.fans.fans.len()])
                .split(inner);
            for (i, fan) in s.fans.fans.iter().enumerate() {
                if i >= rows_fan.len() {
                    break;
                }
                let mode = crate::fans::FanTelemetry::mode_str(fan);
                let sub = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(rows_fan[i]);
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(format!("{}  {:.0} RPM", fan.name, fan.actual), Style::new().fg(BRIGHT).bold()),
                        Span::styled(format!("   target {:.0}   {:.0}–{:.0}   [{mode}]", fan.target, fan.min, fan.max), Style::new().fg(DIM)),
                    ])),
                    sub[0],
                );
                let span = (fan.max - fan.min).max(1.0);
                let ratio = (fan.actual - fan.min) / span;
                let label = format!("{:.0} RPM", fan.actual);
                components::gauge(sub[1], f.buffer_mut(), ratio, label, GaugeKind::Power);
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
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("{:<7} {:<28} {:>6} {:>9}", "PID", "Name", "CPU%", "MEM"), Style::new().fg(DIM)),
                ])),
                rows_p[0],
            );
            for (i, p) in view.iter().enumerate() {
                let row = i + 1;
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

    // Morph: accent border flying from the origin card to the full content area.
    if let Some(tr) = &s.transition {
        let t = tr.start.elapsed().as_millis() as f32 / crate::app::TRANSITION_MS as f32;
        let rect = transition_rect(tr.from, tr.to, t);
        f.render_widget(
            Block::bordered()
                .border_type(BorderType::Plain)
                .border_style(Style::new().fg(ACCENT)),
            rect,
        );
    }
}
