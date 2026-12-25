use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Widget};

use crate::app::{AppState, TABS};
use crate::sys::fans::Fan;
use crate::sys::processes::{InspectField, ProcDetail, ProcessState, SortKey, shorten_home};
use crate::telemetry::thermal::FanTelemetry;
use super::components::{self, HistoryKind};
use super::overview::fan_overview_chart;
use super::theme::{
    ACCENT, BORDER_NORMAL, BRIGHT, COOL, DIM, FROST, HOT, SEL_BG, TITLE, WARM, nord_gradient,
    temp_color, usage_color,
};
use super::widgets::braille::{BRAILLE_BASE, DOT_BITS};
use super::widgets::{BrailleChart, ChartMode};
use super::{GIB, MIB, fmt_rate, gradient_braille_bar, pressure_color, resolve_power};

fn fmt_cpu_time(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    let centis = (ms % 1000) / 10;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}.{centis:02}")
    }
}

fn fmt_elapsed(secs: u64) -> String {
    let days = secs / 86_400;
    let h = (secs % 86_400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if days > 0 {
        format!("{days}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}

fn fmt_bytes_total(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / GIB)
    } else if bytes >= 1_048_576 {
        format!("{:.0} MB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn draw_process_inspector(
    f: &mut Frame,
    area: Rect,
    detail: &ProcDetail,
    procs: &ProcessState,
    total_ram: u64,
) {
    procs.parent_rect.set(Rect::default());
    procs.cmd_row_rect.set(Rect::default());
    procs.exe_row_rect.set(Rect::default());
    procs.cwd_row_rect.set(Rect::default());
    procs.inspector_rect.set(Rect::default());
    procs.inspect_val_w.set(0);
    let hist = &procs.inspected_cpu_hist;
    if area.height < 4 || area.width < 30 {
        return;
    }
    procs.inspector_rect.set(area);
    let border_color = if detail.alive { ACCENT } else { HOT };
    let badge = if detail.alive {
        Span::styled(" Esc close ", Style::new().fg(DIM))
    } else {
        Span::styled(" EXITED ", Style::new().fg(HOT).bold())
    };
    let block = Block::bordered()
        .border_style(Style::new().fg(border_color))
        .title(Line::from(Span::styled(
            format!(" {} · {} ", detail.pid, detail.name),
            Style::new().fg(BRIGHT).bold(),
        )))
        .title(Line::from(badge).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 || inner.width < 24 {
        return;
    }

    let cols = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Length(3),
        Constraint::Min(0),
    ])
    .split(inner);
    let left = cols[0];
    let right = cols[2];

    // Vertical divider
    let div_x = cols[1].x + 1;
    let buf = f.buffer_mut();
    for y in cols[1].y..cols[1].bottom() {
        if let Some(cell) = buf.cell_mut((div_x, y)) {
            cell.set_char('│');
            cell.set_style(Style::new().fg(BORDER_NORMAL));
        }
    }

    // Left pane: CPU % + Braille area chart
    let peak = hist.iter().copied().fold(detail.cpu, f32::max);
    let cpu_fg = if detail.cpu >= 80.0 {
        HOT
    } else if detail.cpu >= 25.0 {
        WARM
    } else if detail.cpu >= 1.0 {
        COOL
    } else {
        BRIGHT
    };
    let mut cpu_line = vec![
        Span::styled("CPU ", Style::new().fg(DIM)),
        Span::styled(format!("{:.1}%", detail.cpu), Style::new().fg(cpu_fg).bold()),
    ];
    if left.width >= 22 {
        cpu_line.push(Span::styled(
            format!("  peak {peak:.1}%"),
            Style::new().fg(DIM),
        ));
    }
    f.render_widget(
        Paragraph::new(Line::from(cpu_line)),
        Rect::new(left.x, left.y, left.width, 1),
    );
    if left.height >= 2 {
        let chart_area = Rect::new(left.x, left.y + 1, left.width, left.height - 1);
        let pal = nord_gradient();
        BrailleChart::new(hist, ChartMode::FilledArea)
            .max(peak.max(20.0))
            .palette(&pal)
            .render(chart_area, f.buffer_mut());
    }

    // Right pane: metadata lines
    let status_fg = match detail.status.as_str() {
        "Running" => COOL,
        "Sleeping" | "Idle" => FROST,
        "Stopped" => WARM,
        "Exited" | "Zombie" | "Dead" => HOT,
        _ => DIM,
    };
    let threads_str = detail
        .threads
        .map(|t| t.to_string())
        .unwrap_or_else(|| "—".to_string());
    let rh = right.height as usize;

    if rh >= 1 {
        let mut line0 = vec![
            Span::styled("Status ", Style::new().fg(DIM)),
            Span::styled(detail.status.clone(), Style::new().fg(status_fg).bold()),
            Span::styled("   Elapsed ", Style::new().fg(DIM)),
            Span::styled(fmt_elapsed(detail.run_time_secs), Style::new().fg(BRIGHT)),
            Span::styled("   Threads ", Style::new().fg(DIM)),
            Span::styled(threads_str, Style::new().fg(BRIGHT)),
        ];
        if !detail.ports.is_empty() {
            let shown: Vec<String> = detail.ports.iter().take(4).map(|p| format!(":{p}")).collect();
            let mut ports_str = shown.join(", ");
            if detail.ports.len() > 4 {
                ports_str.push_str(&format!(" +{}", detail.ports.len() - 4));
            }
            line0.push(Span::styled("   Ports ", Style::new().fg(DIM)));
            line0.push(Span::styled(ports_str, Style::new().fg(ACCENT).bold()));
        }
        f.render_widget(
            Paragraph::new(Line::from(line0)),
            Rect::new(right.x, right.y, right.width, 1),
        );
    }
    if rh >= 2 {
        let io_r = detail
            .io_read_bytes
            .map(fmt_bytes_total)
            .unwrap_or_else(|| "—".to_string());
        let io_w = detail
            .io_write_bytes
            .map(fmt_bytes_total)
            .unwrap_or_else(|| "—".to_string());
        let parent_disp = truncate_ellipsis(&detail.parent_name, 16);
        let parent_label = "   Parent ";
        let io_prefix_w = ("IO/R ".len() + io_r.chars().count() + "   IO/W ".len() + io_w.chars().count()) as u16;
        let parent_x = right.x + io_prefix_w + 3; // skip leading 3 spaces
        let parent_w = ("Parent ".len() + parent_disp.chars().count()) as u16;
        if detail.ppid > 0 && parent_x < right.right() {
            procs.parent_rect.set(Rect::new(
                parent_x,
                right.y + 1,
                parent_w.min(right.right().saturating_sub(parent_x)),
                1,
            ));
        }
        let parent_fg = if detail.ppid > 0 { FROST } else { BRIGHT };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("IO/R ", Style::new().fg(DIM)),
                Span::styled(io_r, Style::new().fg(BRIGHT)),
                Span::styled("   IO/W ", Style::new().fg(DIM)),
                Span::styled(io_w, Style::new().fg(BRIGHT)),
                Span::styled(parent_label, Style::new().fg(DIM)),
                Span::styled(parent_disp, Style::new().fg(parent_fg)),
                Span::styled("   User ", Style::new().fg(DIM)),
                Span::styled(truncate_ellipsis(&detail.user, 14), Style::new().fg(BRIGHT)),
            ])),
            Rect::new(right.x, right.y + 1, right.width, 1),
        );
    }
    if rh >= 3 {
        let mem_pct = if total_ram > 0 {
            (detail.mem_bytes as f64 / total_ram as f64 * 100.0) as f32
        } else {
            0.0
        };
        let ratio = (mem_pct / 100.0).clamp(0.0, 1.0);
        let bar_w = (right.width as usize).saturating_sub(26).clamp(6, 32);
        let filled = (ratio * bar_w as f32).round() as usize;
        let mut mem_spans = vec![Span::styled("Memory ", Style::new().fg(DIM))];
        mem_spans.extend(gradient_braille_bar(filled, bar_w));
        mem_spans.push(Span::styled(
            format!(" {mem_pct:.1}% · {}", fmt_mem_compact(detail.mem_bytes)),
            Style::new().fg(BRIGHT),
        ));
        f.render_widget(
            Paragraph::new(Line::from(mem_spans)),
            Rect::new(right.x, right.y + 2, right.width, 1),
        );
    }
    if rh >= 4 {
        let val_w = (right.width as usize).saturating_sub(5);
        procs.inspect_val_w.set(val_w);
        let render_field = |f: &mut Frame,
                            row_y: u16,
                            field: InspectField,
                            label: &str,
                            text: &str,
                            default_fg: Color| {
            let row_rect = Rect::new(right.x, row_y, right.width, 1);
            match field {
                InspectField::Cmd => procs.cmd_row_rect.set(row_rect),
                InspectField::Exe => procs.exe_row_rect.set(row_rect),
                InspectField::Cwd => procs.cwd_row_rect.set(row_rect),
            }
            let active = procs.inspect_field == field;
            let prefix = if active {
                format!("▸{label} ")
            } else {
                format!(" {label} ")
            };
            let shown = if active {
                slice_hscroll(text, procs.inspect_hscroll, val_w)
            } else {
                truncate_ellipsis(text, val_w)
            };
            let shown_len = shown.chars().count();
            let pad = val_w.saturating_sub(shown_len);
            let lbl_style = if active {
                Style::new().fg(ACCENT).bg(SEL_BG).bold()
            } else {
                Style::new().fg(DIM)
            };
            let val_style = if active {
                Style::new().fg(BRIGHT).bg(SEL_BG)
            } else {
                Style::new().fg(default_fg)
            };
            let mut spans = vec![
                Span::styled(prefix, lbl_style),
                Span::styled(shown, val_style),
            ];
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), val_style));
            }
            f.render_widget(Paragraph::new(Line::from(spans)), row_rect);
        };

        render_field(
            f,
            right.y + 3,
            InspectField::Cmd,
            "CMD",
            &detail.full_cmd,
            DIM,
        );

        let show_exe = detail
            .exe_path
            .as_deref()
            .filter(|exe| !exe.is_empty() && !detail.full_cmd.starts_with(exe));
        let cwd_text = detail.cwd.as_deref().unwrap_or("—");

        if let Some(exe) = show_exe {
            if rh >= 5 {
                let home = std::env::var("HOME").ok();
                let exe_short = shorten_home(exe, home.as_deref());
                render_field(f, right.y + 4, InspectField::Exe, "EXE", &exe_short, DIM);
            }
            if rh >= 6 {
                render_field(f, right.y + 5, InspectField::Cwd, "CWD", cwd_text, FROST);
            }
        } else if rh >= 5 {
            render_field(f, right.y + 4, InspectField::Cwd, "CWD", cwd_text, FROST);
        }
    }
}

fn fmt_mem_compact(bytes: u64) -> String {
    if bytes >= 1_000 * 1_048_576 {
        format!("{:.1}G", bytes as f64 / GIB)
    } else if bytes >= 1_048_576 {
        format!("{:.0}M", bytes as f64 / MIB)
    } else {
        format!("{:.0}K", bytes as f64 / 1024.0)
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn slice_hscroll(s: &str, offset: usize, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_w {
        return s.to_string();
    }
    let max_start = chars.len().saturating_sub(max_w.saturating_sub(1));
    let start = offset.min(max_start);
    if start == 0 {
        return truncate_ellipsis(s, max_w);
    }
    if max_w == 1 {
        return "‹".to_string();
    }
    let mut out = String::with_capacity(max_w * 3);
    out.push('‹');
    let avail = max_w - 1;
    let remaining = chars.len() - start;
    if remaining > avail {
        for &ch in &chars[start..start + avail - 1] {
            out.push(ch);
        }
        out.push('…');
    } else {
        for &ch in &chars[start..] {
            out.push(ch);
        }
    }
    out
}

fn mini_braille_sparkline(hist: &[f32], width_chars: usize, bg: Option<Color>) -> Vec<Span<'static>> {
    let n_dots = width_chars * 2;
    let mut samples = vec![0.0_f32; n_dots];
    let take = hist.len().min(n_dots);
    if take > 0 {
        samples[n_dots - take..].copy_from_slice(&hist[hist.len() - take..]);
    }
    let local_max = samples.iter().copied().fold(20.0_f32, f32::max);
    let pal = nord_gradient();
    let mut spans = Vec::with_capacity(width_chars);
    for c in 0..width_chars {
        let v0 = samples[c * 2];
        let v1 = samples[c * 2 + 1];
        let mut bits = 0u8;
        for (col, v) in [(0usize, v0), (1usize, v1)] {
            if v <= 0.1 {
                bits |= DOT_BITS[col][3];
            } else {
                let dots = (((v / local_max).clamp(0.0, 1.0) * 4.0).ceil() as usize).clamp(1, 4);
                for row in (4 - dots)..4 {
                    bits |= DOT_BITS[col][row];
                }
            }
        }
        let glyph = char::from_u32(BRAILLE_BASE + bits as u32).unwrap_or('⣀');
        let peak = v0.max(v1);
        let fg = if peak <= 0.1 {
            DIM
        } else {
            pal.color_at((peak / 100.0).clamp(0.0, 1.0))
        };
        let mut style = Style::new().fg(fg);
        if let Some(b) = bg {
            style = style.bg(b);
        }
        spans.push(Span::styled(glyph.to_string(), style));
    }
    spans
}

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

fn detail_sections(inner: Rect) -> [Rect; 3] {
    let v = Layout::vertical([
        Constraint::Length(2),
        Constraint::Percentage(55),
        Constraint::Min(4),
    ])
    .split(inner);
    [v[0], v[1], v[2]]
}

/// One fan as macfan draws it: border thickens for the selected fan, the bar spans
/// the firmware band `min..max` so an idle fan reads as empty and full blast as
/// full, and the window's net move is kept from the old summary line.
fn fan_box(f: &mut Frame, area: Rect, fan: &Fan, hist: &[f32]) {
    if area.width < 24 || area.height < 4 {
        return;
    }
    let mode = FanTelemetry::mode_str(fan);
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
        ("falling", COOL)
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

pub(super) fn draw(f: &mut Frame, area: Rect, s: &AppState) {
    let m = s.collector.latest.as_ref();
    let h = &s.collector.history;

    match TABS[s.tab] {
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
            if m.is_none() {
                f.render_widget(Paragraph::new("waiting for sampler…"), inner);
                return;
            }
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
                        COOL,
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
                    "—".into(),
                    "RAM unavailable".into(),
                    0.0,
                );
                metric_box(
                    f,
                    card_rows[1],
                    "Swap",
                    "VM",
                    "—".into(),
                    String::new(),
                    0.0,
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
            s.processes.parent_rect.set(Rect::default());
            s.processes.cmd_row_rect.set(Rect::default());
            s.processes.exe_row_rect.set(Rect::default());
            s.processes.cwd_row_rect.set(Rect::default());
            s.processes.inspector_rect.set(Rect::default());
            s.processes.inspect_val_w.set(0);
            let table_area = if let Some(ref detail) = s.processes.inspected
                && area.height >= 13
            {
                let split = Layout::vertical([Constraint::Length(8), Constraint::Min(5)])
                    .split(area);
                let total_ram = s
                    .collector
                    .latest_mem
                    .as_ref()
                    .map(|a| a.total)
                    .unwrap_or(0);
                draw_process_inspector(f, split[0], detail, &s.processes, total_ram);
                split[1]
            } else {
                area
            };

            let rows = s.processes.rows();
            let n = rows.len();
            let pos = if n == 0 {
                "0/0".to_string()
            } else {
                format!("{}/{n}", s.processes.selected.min(n - 1) + 1)
            };
            let mut title = format!("▤ Processes · {pos}");
            if s.processes.tree_mode {
                title.push_str(" · tree");
            }
            if s.processes.only_mine {
                title.push_str(&format!(" · {}", s.processes.current_user));
            }
            if s.processes.follow_pid.is_some() {
                title.push_str(" · follow");
            }
            if s.processes.filter_mode {
                title.push_str(&format!(" — filter: {}▌", s.processes.filter));
            } else if !s.processes.filter.is_empty() {
                title.push_str(&format!(" — [{}] (Esc clears)", s.processes.filter));
            }
            let b = components::panel(&title);
            let inner = b.inner(table_area);
            f.render_widget(b, table_area);
            if inner.height < 2 || inner.width < 20 {
                return;
            }
            if rows.is_empty() {
                f.render_widget(
                    Paragraph::new(Span::styled(
                        "no matches — Esc clears filter",
                        Style::new().fg(DIM),
                    )),
                    inner,
                );
                return;
            }

            // Keep the selection on screen: move within the viewport window
            // before scrolling instead of pinning selection to the bottom row.
            let visible = inner.height.saturating_sub(1) as usize;
            let scrollable = rows.len() > visible;
            let scrollbar_w = usize::from(scrollable);
            let table_w = (inner.width as usize).saturating_sub(scrollbar_w);
            let max_offset = rows.len().saturating_sub(visible);
            let offset = scroll_offset(s.processes.selected, s.processes.scroll.get(), visible)
                .min(max_offset);
            s.processes.scroll.set(offset);

            let show_user = table_w >= 62;
            let show_time = table_w >= 74;
            let show_spark = table_w >= 92;
            let user_w = if show_user { 12 } else { 0 };
            let time_w = if show_time { 10 } else { 0 };
            let spark_w = if show_spark { 10 } else { 0 };
            let name_w = table_w
                .saturating_sub(27 + user_w + time_w + spark_w)
                .max(6);
            s.processes
                .table_rect
                .set(Rect::new(inner.x, inner.y, table_w as u16, inner.height));
            let user_x = if show_user {
                inner.x + (1 + 6 + 2 + name_w + 2) as u16
            } else {
                0
            };
            let time_x = if show_time {
                inner.x + (1 + 6 + 2 + name_w + user_w + 2) as u16
            } else {
                0
            };
            let cpu_x = inner.x + (1 + 6 + 2 + name_w + user_w + time_w + spark_w + 2) as u16;
            s.processes.user_col_x.set(user_x);
            s.processes.time_col_x.set(time_x);
            s.processes.cpu_col_x.set(cpu_x);
            s.processes.mem_col_x.set(cpu_x + 9);

            let arrow = if s.processes.sort_desc { "↓" } else { "↑" };
            let mut hdr = vec![
                Span::styled(format!(" {:>6}  ", "PID"), Style::new().fg(DIM)),
                Span::styled(format!("{:<name_w$}", "NAME"), Style::new().fg(DIM)),
            ];
            if show_user {
                let (u_hdr, u_style) = if s.processes.sort_key == SortKey::User {
                    (format!("USER {arrow}"), Style::new().fg(TITLE).bold())
                } else {
                    ("USER".to_string(), Style::new().fg(DIM))
                };
                hdr.push(Span::styled(format!("  {u_hdr:<10}"), u_style));
            }
            if show_time {
                let (t_hdr, t_style) = if s.processes.sort_key == SortKey::Time {
                    (format!("TIME {arrow}"), Style::new().fg(TITLE).bold())
                } else {
                    ("TIME".to_string(), Style::new().fg(DIM))
                };
                hdr.push(Span::styled(format!("  {t_hdr:>8}"), t_style));
            }
            if show_spark {
                hdr.push(Span::styled("          ", Style::new().fg(DIM)));
            }
            let (cpu_hdr, cpu_hdr_style) = if s.processes.sort_key == SortKey::Cpu {
                (format!("CPU% {arrow}"), Style::new().fg(TITLE).bold())
            } else {
                ("CPU%".to_string(), Style::new().fg(DIM))
            };
            let (mem_hdr, mem_hdr_style) = if s.processes.sort_key == SortKey::Mem {
                (format!("MEM {arrow}"), Style::new().fg(TITLE).bold())
            } else {
                ("MEM".to_string(), Style::new().fg(DIM))
            };
            hdr.push(Span::styled("  ", Style::new().fg(DIM)));
            hdr.push(Span::styled(format!("{cpu_hdr:>7}"), cpu_hdr_style));
            hdr.push(Span::styled("  ", Style::new().fg(DIM)));
            hdr.push(Span::styled(format!("{mem_hdr:>6}"), mem_hdr_style));
            hdr.push(Span::styled(" ", Style::new().fg(DIM)));
            f.render_widget(
                Paragraph::new(Line::from(hdr)),
                Rect::new(inner.x, inner.y, table_w as u16, 1),
            );

            for (row_idx, (i, row)) in rows
                .iter()
                .enumerate()
                .skip(offset)
                .take(visible)
                .enumerate()
            {
                let p = row.proc;
                let sel = i == s.processes.selected;
                let bg = sel.then_some(SEL_BG);
                let st = |fg: Color, bold: bool| {
                    let mut style = Style::new().fg(fg);
                    if bold {
                        style = style.bold();
                    }
                    if let Some(b) = bg {
                        style = style.bg(b);
                    }
                    style
                };

                let mut spans = vec![Span::styled(format!(" {:>6}  ", p.pid), st(DIM, false))];
                let mut used = 0usize;

                if !row.tree_prefix.is_empty() && used < name_w {
                    let pref = truncate_ellipsis(&row.tree_prefix, name_w - used);
                    used += pref.chars().count();
                    spans.push(Span::styled(pref, st(DIM, false)));
                }
                if let Some(is_collapsed) = row.collapsed
                    && name_w.saturating_sub(used) >= 2
                {
                    let (glyph, fg) = if is_collapsed {
                        ("▸ ", ACCENT)
                    } else {
                        ("▾ ", DIM)
                    };
                    used += 2;
                    spans.push(Span::styled(glyph, st(fg, false)));
                }
                if p.run_time_secs < 10 && name_w.saturating_sub(used) >= 2 {
                    used += 2;
                    spans.push(Span::styled("• ", st(COOL, false)));
                }

                let rem = name_w.saturating_sub(used);
                let name_disp = truncate_ellipsis(&p.name, rem);
                let name_len = name_disp.chars().count();
                used += name_len;
                spans.push(Span::styled(name_disp, st(BRIGHT, sel)));

                if row.collapsed == Some(true) && row.child_count > 0 && name_w > used + 3 {
                    let badge = truncate_ellipsis(&format!(" ({})", row.child_count), name_w - used);
                    used += badge.chars().count();
                    spans.push(Span::styled(badge, st(ACCENT, false)));
                } else if !p.args.is_empty() && name_w > used + 2 {
                    let args_disp = truncate_ellipsis(&p.args, name_w - used - 1);
                    used += 1 + args_disp.chars().count();
                    spans.push(Span::styled(format!(" {args_disp}"), st(DIM, false)));
                }
                if name_w > used {
                    spans.push(Span::styled(" ".repeat(name_w - used), st(DIM, false)));
                }

                if show_user {
                    spans.push(Span::styled(
                        format!("  {:<10}", truncate_ellipsis(&p.user, 10)),
                        st(if sel { BRIGHT } else { DIM }, false),
                    ));
                }
                if show_time {
                    spans.push(Span::styled(
                        format!("  {:>8}", fmt_cpu_time(row.eff_time_ms)),
                        st(DIM, false),
                    ));
                }
                if show_spark {
                    spans.push(Span::styled("  ", st(DIM, false)));
                    spans.extend(mini_braille_sparkline(s.processes.history(p.pid), 8, bg));
                }

                let cpu_fg = if row.eff_cpu >= 80.0 {
                    HOT
                } else if row.eff_cpu >= 25.0 {
                    WARM
                } else if row.eff_cpu >= 1.0 {
                    COOL
                } else {
                    DIM
                };
                let mem_fg = if row.eff_mem >= 1_073_741_824 {
                    WARM
                } else if row.eff_mem >= 104_857_600 {
                    COOL
                } else {
                    DIM
                };
                spans.push(Span::styled(
                    format!("  {:>6.1}%", row.eff_cpu),
                    st(cpu_fg, sel),
                ));
                spans.push(Span::styled(
                    format!("  {:>6} ", fmt_mem_compact(row.eff_mem)),
                    st(mem_fg, sel),
                ));

                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(inner.x, inner.y + 1 + row_idx as u16, table_w as u16, 1),
                );
            }

            if scrollable && visible > 0 {
                let sb_x = inner.x + inner.width - 1;
                let thumb_h = ((visible * visible) / rows.len()).clamp(1, visible);
                let thumb_top = if max_offset == 0 {
                    0
                } else {
                    (offset * (visible - thumb_h)) / max_offset
                };
                let buf = f.buffer_mut();
                for r in 0..visible {
                    if r >= thumb_top
                        && r < thumb_top + thumb_h
                        && let Some(cell) = buf.cell_mut((sb_x, inner.y + 1 + r as u16))
                    {
                        cell.set_char('┃');
                        cell.set_style(Style::new().fg(ACCENT));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn fmt_cpu_time_formats_sub_hour_and_hours() {
        assert_eq!(fmt_cpu_time(0), "0:00.00");
        assert_eq!(fmt_cpu_time(65_430), "1:05.43");
        assert_eq!(fmt_cpu_time(3_661_990), "1:01:01");
    }

    #[test]
    fn fmt_mem_compact_formats_k_m_g() {
        assert_eq!(fmt_mem_compact(512 * 1024), "512K");
        assert_eq!(fmt_mem_compact(25 * 1_048_576), "25M");
        assert_eq!(fmt_mem_compact(1_500 * 1_048_576), "1.5G");
    }

    #[test]
    fn truncate_ellipsis_handles_unicode() {
        assert_eq!(truncate_ellipsis("abc", 5), "abc");
        assert_eq!(truncate_ellipsis("palmachris7", 10), "palmachri…");
        assert_eq!(truncate_ellipsis("áéíóú", 4), "áéí…");
        assert_eq!(truncate_ellipsis("hello", 1), "…");
        assert_eq!(truncate_ellipsis("hello", 0), "");
    }

    #[test]
    fn slice_hscroll_windows_long_paths() {
        assert_eq!(slice_hscroll("short", 0, 10), "short");
        assert_eq!(slice_hscroll("short", 5, 10), "short");
        assert_eq!(slice_hscroll("abcdefghijkl", 0, 8), "abcdefg…");
        assert_eq!(slice_hscroll("abcdefghijkl", 2, 8), "‹cdefgh…");
        assert_eq!(slice_hscroll("abcdefghijkl", 5, 8), "‹fghijkl");
        assert_eq!(slice_hscroll("abcdefghijkl", 99, 8), "‹fghijkl");
    }

    #[test]
    fn fmt_bytes_total_formats_units() {
        assert_eq!(fmt_bytes_total(500), "500 B");
        assert_eq!(fmt_bytes_total(2048), "2 KB");
        assert_eq!(fmt_bytes_total(233 * 1_048_576), "233 MB");
        assert_eq!(fmt_bytes_total(2_147_483_648), "2.0 GB");
    }

    #[test]
    fn fmt_elapsed_formats_hms_and_days() {
        assert_eq!(fmt_elapsed(0), "00:00:00");
        assert_eq!(fmt_elapsed(8_595), "02:23:15");
        assert_eq!(fmt_elapsed(90_061), "1d 01:01:01");
    }

    #[test]
    fn mini_braille_sparkline_emits_exact_width_braille() {
        let spans = mini_braille_sparkline(&[0.0, 5.0, 20.0, 80.0], 8, Some(SEL_BG));
        assert_eq!(spans.len(), 8);
        for sp in &spans {
            assert_eq!(sp.content.chars().count(), 1);
            let ch = sp.content.chars().next().unwrap() as u32;
            assert!((BRAILLE_BASE..=BRAILLE_BASE + 0xFF).contains(&ch));
            assert_eq!(sp.style.bg, Some(SEL_BG));
        }
    }
}
