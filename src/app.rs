use ratatui::DefaultTerminal;
use ratatui::layout::Rect;
use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyModifiers, MouseEventKind};

use crate::fans::FanTelemetry;
use crate::metrics::MetricsCollector;
use crate::processes::ProcessState;

pub const TABS: [&str; 10] = [
    "OVERVIEW", "CPU", "GPU", "MEM", "POWER", "NET", "DISK", "THERMALS", "FANS", "PROCESSES",
];
/// Display labels: sentence case, acronyms kept uppercase.
pub const TAB_LABELS: [&str; 10] =
    ["Overview", "CPU", "GPU", "Mem", "Power", "Net", "Disk", "Thermals", "Fans", "Processes"];

/// Frame-to-frame card<->panel morph. Content swaps instantly; the accent
/// border flies from the origin card to the full area (and back on Esc).
/// ponytail: border morph only — true content cross-zoom would need
/// render-to-buffer, add only if the instant swap ever feels wrong.
pub const TRANSITION_MS: u64 = 180;

pub struct Transition {
    pub from: Rect,
    pub to: Rect,
    pub start: Instant,
}

impl Transition {
    fn new(from: Rect, to: Rect) -> Self {
        Self { from, to, start: Instant::now() }
    }
}

fn content_rect(size: ratatui::layout::Size) -> Rect {
    Rect::new(0, 1, size.width, size.height.saturating_sub(2))
}

pub struct AppState {
    pub running: bool,
    pub tab: usize,
    /// Focused overview card (0..5). Stays put when returning from a detail view.
    pub focus: usize,
    /// Active expand/collapse morph, cleared once it finishes.
    pub transition: Option<Transition>,
    pub interval_ms: u64,
    pub collector: MetricsCollector,
    pub fans: FanTelemetry,
    pub processes: ProcessState,
    proc_tick: u64,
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
            transition: None,
            interval_ms,
            collector,
            fans: FanTelemetry::new(),
            processes: ProcessState::new(),
            proc_tick: 0,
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
            let animating = self
                .transition
                .as_ref()
                .is_some_and(|tr| tr.start.elapsed() < Duration::from_millis(TRANSITION_MS));
            if !animating && self.transition.is_some() {
                self.transition = None;
            }
            let tick = Duration::from_millis(self.interval_ms);
            let mut timeout = tick.saturating_sub(last.elapsed());
            if animating {
                // ~60 fps while morphing; the tick still drives data refresh.
                timeout = timeout.min(Duration::from_millis(16));
            }
            if event::poll(timeout)?
                && let event = event::read()? {
                    if let Event::Mouse(mouse) = event {
                        if matches!(mouse.kind, MouseEventKind::Down(crossterm::event::MouseButton::Left)) {
                            let size = t.size()?;
                            let content = content_rect(size);
                            if self.tab == 0 {
                                if let Some(card) = crate::ui::card_at(mouse.column, mouse.row, content) {
                                    self.focus = card;
                                    let from = crate::ui::overview_layout(content).cards[card];
                                    self.transition = Some(Transition::new(from, content));
                                    self.tab = crate::ui::CARD_TABS[card];
                                } else if let Some(tab) = crate::ui::panel_at(mouse.column, mouse.row, content) {
                                    self.transition = None;
                                    self.tab = tab;
                                }
                            } else if mouse.row == 0 {
                                // Click the breadcrumb to go back.
                                let to = crate::ui::overview_layout(content).cards[self.focus.min(5)];
                                self.transition = Some(Transition::new(content, to));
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
                                self.transition = None;
                                self.tab = i;
                            }
                        }
                        KeyCode::Char('0') => {
                            self.transition = None;
                            self.tab = 0;
                        }
                        KeyCode::Right if self.tab == 0 && self.focus % 3 < 2 => self.focus += 1,
                        KeyCode::Left if self.tab == 0 && self.focus % 3 > 0 => self.focus -= 1,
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
                            self.transition = None;
                            self.tab = TABS.iter().position(|t| *t == "PROCESSES").unwrap_or(self.tab);
                            self.processes.filter_mode = true;
                        }
                        KeyCode::Enter => {
                            if self.tab == 0 {
                                let card = self.focus.min(5);
                                if let Ok(size) = t.size() {
                                    let content = content_rect(size);
                                    let from = crate::ui::overview_layout(content).cards[card];
                                    self.transition = Some(Transition::new(from, content));
                                }
                                self.tab = crate::ui::CARD_TABS[card];
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.sort_mem = !self.processes.sort_mem;
                            }
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            if self.tab == 0 && self.focus >= 3 {
                                self.focus -= 3;
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.move_sel(-1);
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if self.tab == 0 && self.focus < 3 {
                                self.focus += 3;
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.move_sel(1);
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
                                if let Ok(size) = t.size() {
                                    let content = content_rect(size);
                                    let to = crate::ui::overview_layout(content).cards[self.focus.min(5)];
                                    self.transition = Some(Transition::new(content, to));
                                }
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
                last = Instant::now();
            }
        }
        self.collector.stop();
        Ok(())
    }
}
