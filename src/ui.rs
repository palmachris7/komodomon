use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{AppState, TABS};
use crate::components::{self, GaugeKind, HistoryKind};
use crate::theme::{ACCENT, BRIGHT, DIM, temp_color};

fn hot_fallback(a: f32, b: f32) -> f32 {
    a.max(b)
}

fn tab_rects(area: ratatui::layout::Rect) -> Vec<ratatui::layout::Rect> {
    let mut x = area.x;
    TABS.iter()
        .map(|tab| {
            let width = tab.len() as u16 + 2;
            let rect = ratatui::layout::Rect::new(x, area.y, width, area.height);
            x = x.saturating_add(width + 2);
            rect
        })
        .collect()
}

pub fn tab_at(x: u16, y: u16, area: ratatui::layout::Rect) -> Option<usize> {
    tab_rects(area).iter().position(|rect| rect.contains((x, y).into()))
}

pub fn draw(f: &mut Frame, s: &AppState) {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(f.area());

    let header = Line::from(vec![
        Span::styled(" KOMODOMON ", Style::new().fg(ratatui::style::Color::Black).bg(ACCENT).bold()),
        Span::raw(" "),
        Span::styled(s.chip_name.clone(), Style::new().fg(BRIGHT).bold()),
        Span::raw("  "),
        Span::styled(" MONITORING ", Style::new().fg(ratatui::style::Color::Black).bg(DIM).bold()),
    ]);
    f.render_widget(Paragraph::new(header), rows[0]);

    for (index, (tab, rect)) in TABS.iter().zip(tab_rects(rows[1])).enumerate() {
        let style = if index == s.tab {
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(DIM)
        };
        f.render_widget(Paragraph::new(format!(" {tab} ")).style(style), rect);
    }

    let area = rows[2];
    let m = s.collector.latest.as_ref();
    let h = &s.collector.history;

    match TABS[s.tab] {
        "OVERVIEW" => {
            let Some(m) = m else {
                f.render_widget(Paragraph::new("Waiting for metrics…").style(Style::new().fg(DIM)), area);
                return;
            };

            let rows = Layout::vertical([
                Constraint::Length(7),
                Constraint::Length(7),
                Constraint::Min(7),
            ]).split(area);
            let top = Layout::horizontal([
                Constraint::Percentage(33),
                Constraint::Percentage(34),
                Constraint::Percentage(33),
            ]).split(rows[0]);
            let bottom = Layout::horizontal([
                Constraint::Percentage(50),
                Constraint::Percentage(25),
                Constraint::Percentage(25),
            ]).split(rows[1]);

            let cpu_pct = m.cpu_usage_pct * 100.0;
            components::stat(f, top[0], "◉ CPU",
                format!("{cpu_pct:.0}%"),
                format!("E {:.0}%   P {:.0}%   {:.1} W", m.ecpu_usage.1 * 100.0, m.pcpu_usage.1 * 100.0, m.cpu_power));
            components::mini_history(f, top[0], &h.cpu.to_vec(), 100.0, HistoryKind::Usage);

            let gpu_pct = m.gpu_usage.1 * 100.0;
            components::stat(f, top[1], "◈ GPU",
                format!("{gpu_pct:.0}%"),
                format!("{} MHz   {:.1} W", m.gpu_usage.0, m.gpu_power));
            components::mini_history(f, top[1], &h.gpu.to_vec(), 100.0, HistoryKind::Usage);

            match &s.collector.latest_mem {
                Some(a) => components::stat(f, top[2], "▣ RAM",
                    format!("{:.0}% used", a.used as f64 / a.total.max(1) as f64 * 100.0),
                    format!("{:.1}/{:.1} GB · {}", a.used as f64 / 1e9, a.total as f64 / 1e9, a.pressure_str())), 
                None => components::stat(f, top[2], "▣ RAM",
                    format!("{:.1} / {:.1} GB", m.memory.ram_usage as f64 / 1e9, m.memory.ram_total as f64 / 1e9),
                    format!("swap {:.1} GB", m.memory.swap_usage as f64 / 1e9)),
            }
            components::mini_history(f, top[2], &h.memory_pressure.to_vec(), 100.0, HistoryKind::Memory);

            let ct = m.temp.cpu_temp_avg;
            let gt = m.temp.gpu_temp_avg;
            let hot = ct.max(gt);
            components::stat(f, bottom[0], "° TEMP",
                format!("{ct:.0} °C"),
                format!("GPU {gt:.0} °C   peak {hot:.0} °C"));
            components::mini_history(f, bottom[0], &h.cpu_temp.to_vec(), 100.0, HistoryKind::Temp);

            components::stat(f, bottom[1], "⚡ POWER",
                format!("{:.1} W", m.all_power),
                format!("CPU {:.1}   GPU {:.1}   ANE {:.1}", m.cpu_power, m.gpu_power, m.ane_power));
            let power_max = h.total_power.to_vec().iter().copied().fold(1.0, f32::max);
            components::mini_history(f, bottom[1], &h.total_power.to_vec(), power_max, HistoryKind::Power);

            if s.fans.available && !s.fans.fans.is_empty() {
                let f0 = &s.fans.fans[0];
                let total: f32 = s.fans.fans.iter().map(|x| x.actual).sum();
                components::stat(f, bottom[2], "◌ FANS",
                    format!("{total:.0} RPM"),
                    format!("{} {}  +{} more", f0.name, crate::fans::FanTelemetry::mode_str(f0), s.fans.fans.len().saturating_sub(1)));
            } else {
                components::stat(f, bottom[2], "◌ FANS",
                    "—".to_string(),
                    "fanless Mac".to_string());
            }

            let charts = Layout::horizontal([
                Constraint::Percentage(50), Constraint::Percentage(50),
            ]).split(rows[2]);
            let cpu_chart = components::panel("CPU · HISTORY");
            let cpu_chart_inner = cpu_chart.inner(charts[0]);
            f.render_widget(cpu_chart, charts[0]);
            components::history(cpu_chart_inner, f.buffer_mut(), &h.cpu.to_vec(), 100.0, HistoryKind::Usage);
            let process_panel = components::panel("▤ PROCESSES");
            let process_inner = process_panel.inner(charts[1]);
            f.render_widget(process_panel, charts[1]);
            let lines = s.processes.procs.iter().take(6).map(|p| {
                Line::from(vec![
                    Span::styled(format!("{:<16}", p.name.chars().take(16).collect::<String>()), Style::new().fg(BRIGHT)),
                    Span::styled(format!(" {:>4.1}%", p.cpu), Style::new().fg(DIM)),
                ])
            }).collect::<Vec<_>>();
            f.render_widget(Paragraph::new(lines), process_inner);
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
            let buf = f.buffer_mut();
            components::history(v[1], buf, &h.cpu.to_vec(), 100.0, HistoryKind::Usage);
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
            let title = format!("NET  ↓ {}  ↑ {}", fmt_rate(rx0), fmt_rate(tx0));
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
                    Line::from(Span::styled("per-interface, no sudo · disk I/O needs powermetrics (later)", Style::new().fg(DIM))),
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
        "MEM" => {
            let am = s.collector.latest_mem.as_ref();
            let app_pct = am.map(|a| a.used as f64 / a.total.max(1) as f64 * 100.0).unwrap_or(0.0);
            let title = format!("▣ MEM  used {app_pct:.0}% — swap {:.1}GB", m.map(|m| m.memory.swap_usage as f64 / 1e9).unwrap_or(0.0));
            let b = components::panel(&title);
            let inner = b.inner(area);
            f.render_widget(b, area);
            if let Some(m) = m {
                let pct = h.ram_pct.last().copied().unwrap_or(0.0) / 100.0;
                let v = Layout::vertical([Constraint::Length(3), Constraint::Percentage(50), Constraint::Min(4)]).split(inner);
                if let Some(a) = am {
                    let g = |x: f64| format!("{x:.1}");
                    f.render_widget(
                        Paragraph::new(vec![
                            Line::from(vec![
                                Span::styled(format!("{:.1}% used", pct * 100.0), Style::new().fg(BRIGHT).bold()),
                                Span::styled(format!("   {:.1}/{:.1} GB", a.used as f64 / 1e9, a.total as f64 / 1e9), Style::new().fg(DIM)),
                                Span::styled(format!("   pressure {}", a.pressure_str()), Style::new().fg(
                                    match a.pressure { 2 => crate::theme::WARM, 4 => crate::theme::HOT, _ => DIM }
                                ).bold()),
                            ]),
                            Line::from(Span::styled(
                                format!("app {}  wired {}  compressed {} GB", g(a.app as f64 / 1e9), g(a.wired as f64 / 1e9), g(a.compressed as f64 / 1e9)),
                                Style::new().fg(DIM),
                            )),
                            Line::from(Span::styled(
                                format!("cached {:.1} GB (reclaimable)   swap {:.1}/{:.1} GB", a.cached as f64 / 1e9, a.swap_used as f64 / 1e9, a.swap_total as f64 / 1e9),
                                Style::new().fg(DIM),
                            )),
                        ]),
                        v[0],
                    );
                } else {
                    f.render_widget(
                        Paragraph::new(vec![
                            Line::from(vec![
                                Span::styled(format!("USED {app_pct:.1}%"), Style::new().fg(BRIGHT).bold()),
                                Span::styled(format!("   {:.2}/{:.2} GB · no cache", am.map(|a| a.used as f64 / 1e9).unwrap_or(0.0), am.map(|a| a.total as f64 / 1e9).unwrap_or(m.memory.ram_total as f64 / 1e9)), Style::new().fg(DIM)), 
                            ]),
                            Line::from(Span::styled(format!("SWAP {:.2}/{:.2} GB", m.memory.swap_usage as f64 / 1e9, m.memory.swap_total as f64 / 1e9), Style::new().fg(DIM))),
                        ]),
                        v[0],
                    );
                }
                let buf = f.buffer_mut();
                components::history(v[1], buf, &h.memory_pressure.to_vec(), 100.0, HistoryKind::Memory);
                let rest = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(v[2]);
                let pressure = am.map(|a| a.pressure_level() / 100.0).unwrap_or(0.0);
                let pressure_label = am.map(|a| a.pressure_str()).unwrap_or("Unknown");
                components::gauge(rest[0], buf, pressure, pressure_label.to_uppercase(), GaugeKind::Memory);
                let pline = match am {
                    Some(a) => format!("App {:.1} GB · cached {:.1} GB · {}", a.app as f64 / 1e9, a.cached as f64 / 1e9, a.pressure_str()),
                    None => "Apple detail unavailable — showing macmon fallback".to_string(),
                };
                f.render_widget(Paragraph::new(Span::styled(pline, Style::new().fg(DIM))), rest[1]);
            }
        }
        "POWER" => {
            let title = format!("⚡ POWER  {:.1}W total", m.map(|m| m.all_power).unwrap_or(0.0));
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
            let title = format!("° TEMP  CPU {ct0:.0}°C");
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
                let b = components::panel("◌ FANS · READ-ONLY");
                let inner = b.inner(area);
                f.render_widget(b, area);
                f.render_widget(Paragraph::new("No fans found (fanless Mac?) — nothing to control."), inner);
                return;
            }
            let title = format!("◌ FANS · READ-ONLY — {} fan(s)", s.fans.fans.len());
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
                "▤ PROCESSES {} — {n}{}",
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
                    Span::styled(format!("{:<7} {:<28} {:>6} {:>9}", "PID", "NAME", "CPU%", "MEM"), Style::new().fg(DIM)),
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
        if TABS[s.tab] == "PROCESSES" {
            " j/k move  / filter  Enter CPU/MEM  Esc clear  1-9 tabs  q quit".to_string()
        } else {
            format!(" {}    1-9 tabs  / processes  +/- {}ms  q quit", TABS[s.tab], s.interval_ms)
        },
        Style::new().fg(DIM),
    )));
    f.render_widget(footer, rows[3]);
}
