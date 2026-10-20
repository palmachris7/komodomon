use ratatui::DefaultTerminal;
use ratatui::layout::Rect;
use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyModifiers, MouseEventKind};

use crate::fans::FanTelemetry;
use crate::metrics::MetricsCollector;
use crate::processes::ProcessState;

pub const TABS: [&str; 9] = [
    "OVERVIEW", "CPU", "GPU", "MEM", "POWER", "NET", "DISK", "THERMALS", "PROCESSES",
];
/// Display labels: sentence case, acronyms kept uppercase.
pub const TAB_LABELS: [&str; 9] =
    ["Overview", "CPU", "GPU", "Mem", "Power", "Net", "Disk", "Thermals", "Processes"];

/// Inner content area: 1-row breadcrumb above, 1-row footer below.
fn content_rect(size: ratatui::layout::Size) -> Rect {
    Rect::new(0, 1, size.width, size.height.saturating_sub(2))
}

pub struct AppState {
    pub running: bool,
    pub tab: usize,
    /// Focused overview cell (0..8 in reading order). Stays put when
    /// returning from a detail view.
    pub focus: usize,
    pub interval_ms: u64,
    pub collector: MetricsCollector,
    pub fans: FanTelemetry,
    pub processes: ProcessState,
    proc_tick: u64,
    /// Fan selected in the Thermals view for manual control.
    pub fan_sel: usize,
    /// Last fan-control outcome, shown under the fan table.
    pub fan_msg: String,
    /// True once a manual fan write happened, so quitting restores auto.
    fan_dirty: bool,
    /// Set by `Q`: keep the manual targets after exit instead of restoring auto.
    fan_keep: bool,
    pub chip_name: String,
    pub ecpu_cores: u8,
    pub pcpu_cores: u8,
    pub ecpu_label: String,
    pub pcpu_label: String,
    pub gpu_cores: u8,
}

impl AppState {
    pub fn new(collector: MetricsCollector, interval_ms: u64) -> Self {
        Self {
            running: true,
            tab: 0,
            focus: 0,
            interval_ms,
            collector,
            fans: FanTelemetry::new(),
            processes: ProcessState::new(),
            proc_tick: 0,
            fan_sel: 0,
            fan_msg: String::new(),
            fan_dirty: false,
            fan_keep: false,
            chip_name: String::new(),
            ecpu_cores: 0,
            pcpu_cores: 0,
            ecpu_label: "E".into(),
            pcpu_label: "P".into(),
            gpu_cores: 0,
        }
    }

    pub fn run(&mut self, t: &mut DefaultTerminal) -> io::Result<()> {
        let mut last = Instant::now();
        while self.running {
            t.draw(|f| crate::ui::draw(f, self))?;
            let tick = Duration::from_millis(self.interval_ms);
            let timeout = tick.saturating_sub(last.elapsed());
            if event::poll(timeout)?
                && let event = event::read()? {
                    if let Event::Mouse(mouse) = event {
                        if matches!(mouse.kind, MouseEventKind::Down(crossterm::event::MouseButton::Left)) {
                            let size = t.size()?;
                            let content = content_rect(size);
                            if self.tab == 0 {
                                if let Some(cell) = crate::ui::focus_at(mouse.column, mouse.row, content) {
                                    self.focus = cell;
                                    self.tab = crate::ui::FOCUS_TABS[cell];
                                }
                            } else if mouse.row == 0 {
                                // Click the breadcrumb to go back.
                                self.tab = 0;
                            }
                        }
                        continue;
                    }
                    let Event::Key(k) = event else { continue };
                    // Filter typing captures all keys while active.
                    if self.processes.filter_mode {
                        match k.code {
                            KeyCode::Esc => self.processes.filter_mode = false,
                            KeyCode::Enter => self.processes.filter_mode = false,
                            KeyCode::Backspace => {
                                self.processes.filter.pop();
                                self.processes.selected = 0;
                            }
                            KeyCode::Char(c) => {
                                self.processes.filter.push(c);
                                self.processes.selected = 0;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    match k.code {
                        KeyCode::Char('q') => self.running = false,
                        KeyCode::Char('c')
                            if k.modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            self.running = false
                        }
                        KeyCode::Char(c @ '1'..='9') => {
                            let i = (c as usize) - ('1' as usize);
                            if i < TABS.len() {
                                self.tab = i;
                            }
                        }
                        KeyCode::Char('0') => {
                            self.tab = 0;
                        }
                        KeyCode::Right if self.tab == 0 => {
                            if let Ok(size) = t.size() {
                                self.focus = crate::ui::neighbor(self.focus, 1, 0, content_rect(size));
                            }
                        }
                        KeyCode::Left if self.tab == 0 => {
                            if let Ok(size) = t.size() {
                                self.focus = crate::ui::neighbor(self.focus, -1, 0, content_rect(size));
                            }
                        }
                        KeyCode::Char(c @ ('[' | ']')) if TABS[self.tab] == "THERMALS" => {
                            let step = if c == ']' { 100.0 } else { -100.0 };
                            let Some(fan) = self.fans.fans.get(self.fan_sel) else { continue };
                            let base = if fan.mode == crate::fan::FanMode::Manual {
                                fan.target
                            } else {
                                fan.actual
                            };
                            self.fan_step(base + step);
                        }
                        KeyCode::Char('m') if TABS[self.tab] == "THERMALS" => {
                            let Some(cur) = self.fans.fans.get(self.fan_sel).map(|f| f.actual) else {
                                continue;
                            };
                            self.fan_step(cur);
                        }
                        KeyCode::Char('Q') if TABS[self.tab] == "THERMALS" => {
                            self.fan_keep = true;
                            self.fan_msg = "keeping manual fan targets on exit".into();
                        }
                        KeyCode::Char('a') if TABS[self.tab] == "THERMALS" => {
                            self.fan_msg = match self.fans.set_all_auto() {
                                Ok(n) => {
                                    self.fan_dirty = true;
                                    format!("{n} fans back to auto")
                                }
                                Err(e) => format!("fan write failed: {e}"),
                            };
                        }
                        KeyCode::Char('+') | KeyCode::Char('=') => {
                            self.interval_ms = (self.interval_ms + 500).min(10000);
                            self.collector
                                .set_sample_interval((self.interval_ms / 2).max(250) as u32);
                        }
                        KeyCode::Char('-') => {
                            self.interval_ms = self.interval_ms.saturating_sub(500).max(200);
                            self.collector
                                .set_sample_interval((self.interval_ms / 2).max(250) as u32);
                        }
                        KeyCode::Char('/') => {
                            self.tab = TABS.iter().position(|t| *t == "PROCESSES").unwrap_or(self.tab);
                            self.processes.filter_mode = true;
                        }
                        KeyCode::Enter => {
                            if self.tab == 0 {
                                self.tab = crate::ui::FOCUS_TABS[self.focus.min(7)];
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.sort_mem = !self.processes.sort_mem;
                            }
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            if self.tab == 0 {
                                if let Ok(size) = t.size() {
                                    self.focus = crate::ui::neighbor(self.focus, 0, -1, content_rect(size));
                                }
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.move_sel(-1);
                            } else if TABS[self.tab] == "THERMALS" {
                                let n = self.fans.fans.len();
                                if n > 0 {
                                    self.fan_sel = (self.fan_sel + n - 1) % n;
                                }
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if self.tab == 0 {
                                if let Ok(size) = t.size() {
                                    self.focus = crate::ui::neighbor(self.focus, 0, 1, content_rect(size));
                                }
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.move_sel(1);
                            } else if TABS[self.tab] == "THERMALS" {
                                let n = self.fans.fans.len();
                                if n > 0 {
                                    self.fan_sel = (self.fan_sel + 1) % n;
                                }
                            }
                        }
                        KeyCode::Char('g') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.selected = 0;
                            }
                        }
                        KeyCode::Char('G') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.selected = self.processes.view_len().saturating_sub(1);
                            }
                        }
                        KeyCode::Esc => {
                            if self.tab != 0 {
                                self.tab = 0;
                            } else {
                                self.processes.filter.clear();
                                self.processes.selected = 0;
                            }
                        }
                        _ => {}
                    }
            }
            if last.elapsed() >= tick {
                self.collector.poll();
                self.fans.poll();
                // refresh_processes walks every process: expensive at 1Hz.
                // Full rate only while watching it, background at ~1/5 rate.
                self.proc_tick += 1;
                let want = TABS[self.tab] == "PROCESSES";
                if want || (TABS[self.tab] == "OVERVIEW" && self.proc_tick % 2 == 0) || self.proc_tick % 5 == 0 {
                    self.processes.refresh();
                }
                self.fan_sel = self.fan_sel.min(self.fans.fans.len().saturating_sub(1));
                last = Instant::now();
            }
        }
        self.collector.stop();
        // Never leave the machine on a manual fan target we set ourselves,
        // unless `Q` asked for exactly that.
        if self.fan_dirty && !self.fan_keep && self.fans.writable() {
            let _ = self.fans.set_all_auto();
        }
        Ok(())
    }

    /// Apply a manual target to the selected fan, clamped by `fan::set_target`.
    fn fan_step(&mut self, rpm: f32) {
        let index = self.fan_sel;
        self.fan_msg = match self.fans.set_target(index, rpm) {
            Ok(applied) => {
                self.fan_dirty = true;
                format!("fan {} locked at {applied:.0} RPM", index + 1)
            }
            Err(e) => format!("fan write failed: {e}"),
        };
    }
}
