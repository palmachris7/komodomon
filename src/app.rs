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
    /// Linked fans move together, like macfan's space toggle.
    pub fan_linked: bool,
    /// Last fan-control outcome, shown under the fan table.
    pub fan_msg: String,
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
            fan_linked: true,
            fan_msg: String::new(),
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
            self.apply_fan_replies();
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
                        KeyCode::Right | KeyCode::Left if TABS[self.tab] == "THERMALS" => {
                            let dir = if matches!(k.code, KeyCode::Right) { 1.0 } else { -1.0 };
                            let step = if k.modifiers.contains(KeyModifiers::SHIFT) {
                                500.0
                            } else {
                                100.0
                            };
                            if !self.authorize_fans(t)? {
                                continue;
                            }
                            self.fan_nudge(dir * step);
                        }
                        KeyCode::Char('m') if TABS[self.tab] == "THERMALS" => {
                            let manual = self
                                .fans
                                .fans
                                .get(self.fan_sel)
                                .is_some_and(|f| f.mode == crate::fan::FanMode::Manual);
                            if !self.authorize_fans(t)? {
                                continue;
                            }
                            if manual {
                                self.set_auto(self.fan_sel);
                            } else {
                                let cur = self.fans.fans[self.fan_sel].actual;
                                self.write_target(self.fan_sel, cur);
                            }
                        }
                        KeyCode::Char('f') if TABS[self.tab] == "THERMALS" => {
                            if !self.authorize_fans(t)? {
                                continue;
                            }
                            let top = self.fans.fans[self.fan_sel].max;
                            self.fan_step(top);
                        }
                        KeyCode::Char(' ') if TABS[self.tab] == "THERMALS" => {
                            self.fan_linked = !self.fan_linked;
                            self.fan_msg = if self.fan_linked {
                                "fans linked".into()
                            } else {
                                "fans separate".into()
                            };
                        }
                        KeyCode::Char('Q') if TABS[self.tab] == "THERMALS" => {
                            self.fans.keep = true;
                            self.fan_msg = "keeping manual fan targets on exit".into();
                        }
                        KeyCode::Char('a') if TABS[self.tab] == "THERMALS" => {
                            if !self.authorize_fans(t)? {
                                continue;
                            }
                            self.fans.request_all_auto();
                            self.fan_msg = "applying…".to_string();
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
        Ok(())
    }

    /// Nudge the selected fan by `step`, starting from its setpoint when it is
    /// already manual, so repeated presses climb instead of re-clamping.
    /// Fan writes are root-only, and the TUI is not root. Ask for the privilege
    /// only when a change is actually requested: hand the terminal to sudo so PAM
    /// can show Touch ID (with `pam_tid`) or the password, then start the helper
    /// and take the terminal back.
    fn authorize_fans(&mut self, t: &mut DefaultTerminal) -> io::Result<bool> {
        if self.fans.ready() {
            return Ok(true);
        }
        if self.fans.fans.is_empty() {
            return Ok(false);
        }
        crate::terminal_suspend()?;
        // Touch ID shows a system dialog; the password fallback shows a prompt. Say
        // which one is coming, so a still screen is not mistaken for a freeze.
        eprintln!("komodomon: Touch ID (or password) once, to change fan speed");
        let ok = std::process::Command::new("sudo")
            .arg("-v")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        crate::terminal_resume()?;
        // The suspend/resume wrote to the screen behind the TUI's back.
        t.clear()?;
        if !ok {
            self.fan_msg = crate::daemon::NOT_PRIVILEGED.to_string();
            return Ok(false);
        }
        if !self.fans.connect() {
            self.fan_msg = "fan helper did not start".to_string();
            return Ok(false);
        }
        Ok(true)
    }

    /// Collect what the fan thread finished. Runs every loop turn, so a write that
    /// took seconds to unlock still lands the moment it is done, not on the next tick.
    fn apply_fan_replies(&mut self) {
        if let Some(msg) = self.fans.drain().pop() {
            self.fan_msg = msg;
        }
    }

    fn fan_nudge(&mut self, step: f32) {
        let Some(fan) = self.fans.fans.get(self.fan_sel) else { return };
        let base = if fan.mode == crate::fan::FanMode::Manual {
            fan.target
        } else {
            fan.actual
        };
        self.fan_step(base + step);
    }

    /// Linked fans move together, as in macfan.
    fn fan_step(&mut self, rpm: f32) {
        let targets: Vec<usize> = if self.fan_linked {
            (0..self.fans.fans.len()).collect()
        } else {
            vec![self.fan_sel]
        };
        for i in targets {
            self.write_target(i, rpm);
        }
    }

    /// Queue a target. The write happens on the fan thread, so a refusal that
    /// costs seconds of unlock no longer freezes the panel; `drain` reports back.
    fn write_target(&mut self, index: usize, rpm: f32) {
        self.fans.request_target(index, rpm);
        self.fan_msg = "applying…".to_string();
    }

    fn set_auto(&mut self, index: usize) {
        self.fans.request_auto(index);
        self.fan_msg = "applying…".to_string();
    }
}
