use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::app::AppState;
use crate::sys::fans::Fan;
use super::components::{self, HistoryKind};
use super::theme::{BRIGHT, COOL, DIM, FROST, HOT, TITLE, WARM, nord_gradient};
use super::widgets::{BrailleChart, ChartMode};
use super::{GIB, MIB, draw_fan_chart, fmt_rate, resolve_power};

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
    pub cards: [Rect; 4],
    /// Present only when GPU is active (>= 5% recently).
    pub gpu: Option<Rect>,
    pub processes: Rect,
    pub network: Rect,
    pub disk: Rect,
}

/// Overview focus order -> detail tab index.
/// 0=CPU, 1=Thermals, 2=RAM, 3=Power, 4=Processes, 5=Network, 6=Disk, 7=GPU (dynamic).
pub const FOCUS_TABS: [usize; 8] = [1, 7, 3, 4, 8, 5, 6, 2];

pub fn overview_layout(area: Rect, show_gpu: bool) -> OverviewLayout {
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
    let mut processes = Rect::default();
    let mut network = Rect::default();
    let mut disk = Rect::default();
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
pub fn focus_rect(focus: usize, area: Rect, show_gpu: bool) -> Rect {
    let l = overview_layout(area, show_gpu);
    match focus {
        0..=3 => l.cards[focus],
        4 => l.processes,
        5 => l.network,
        6 => l.disk,
        _ => l.gpu.unwrap_or_default(),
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

/// Overview cell under (x, y), if any.
pub fn focus_at(x: u16, y: u16, area: Rect, show_gpu: bool) -> Option<usize> {
    let l = overview_layout(area, show_gpu);
    let hit = |r: &Rect| r.width > 0 && r.height > 0 && r.contains((x, y).into());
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

pub(super) fn fan_overview_chart(
    f: &mut Frame,
    area: Rect,
    title: &str,
    value: String,
    fans: &[Fan],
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

pub(super) fn draw(f: &mut Frame, area: Rect, s: &AppState) {
    let m = s.collector.latest.as_ref();
    let h = &s.collector.history;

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
                    ("App", a.app, COOL, false),
                    ("Wired", a.wired, FROST, false),
                    ("Compressed", a.compressed, TITLE, false),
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
                                Span::styled("⣿".repeat(a_c), Style::new().fg(COOL)),
                                Span::styled("⣿".repeat(wi_c), Style::new().fg(FROST)),
                                Span::styled("⣿".repeat(c_c), Style::new().fg(TITLE)),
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
                        let p_pal = nord_gradient();
                        BrailleChart::new(&zoomed, ChartMode::FilledArea)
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
                "—".to_string(),
                "RAM unavailable".to_string(), s.focus == 2);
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
        let sort_label = s.processes.sort_label();
        let proc_title = if s.processes.filter.is_empty() {
            format!("▤ Processes · top {sort_label}")
        } else {
            format!("▤ Processes · top {sort_label} [{}]", s.processes.filter)
        };
        let process_panel = components::panel_focused(&proc_title, s.focus == 4);
        let process_inner = process_panel.inner(lay.processes);
        s.processes.overview_rect.set(process_inner);
        f.render_widget(process_panel, lay.processes);
        let name_width = process_inner.width.saturating_sub(15) as usize;
        let view = s.processes.view();
        let visible = process_inner.height.saturating_sub(1) as usize;
        let max_off = view.len().saturating_sub(visible);
        let ov_off = s.processes.overview_scroll.get().min(max_off);
        s.processes.overview_scroll.set(ov_off);
        let mut lines = vec![Line::from(Span::styled(
            format!("{:<name_width$} {:>5} {:>7}", "Name", "CPU", "MEM"),
            Style::new().fg(TITLE),
        ))];
        lines.extend(view.into_iter().skip(ov_off).take(visible).map(|p| {
            let mut spans = Vec::with_capacity(4);
            let rem = if p.run_time_secs < 10 && name_width >= 4 {
                spans.push(Span::styled("• ", Style::new().fg(COOL)));
                name_width - 2
            } else {
                name_width
            };
            let name: String = p.name.chars().take(rem).collect();
            let cpu_color = if p.cpu >= 100.0 {
                HOT
            } else if p.cpu >= 50.0 {
                WARM
            } else {
                DIM
            };
            spans.push(Span::styled(format!("{name:<rem$} "), Style::new().fg(BRIGHT)));
            spans.push(Span::styled(format!("{:>4.0}% ", p.cpu), Style::new().fg(cpu_color)));
            spans.push(Span::styled(format!("{:>5.0}MB", p.mem_bytes as f64 / MIB), Style::new().fg(DIM)));
            Line::from(spans)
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

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ratatui::layout::Rect;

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
