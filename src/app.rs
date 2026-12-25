use ratatui::DefaultTerminal;
use ratatui::layout::Rect;
use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyModifiers, MouseEventKind};

use crate::sys::processes::{InspectField, ProcessState, SortKey};
use crate::telemetry::metrics::MetricsCollector;
use crate::telemetry::thermal::FanTelemetry;

pub const TABS: [&str; 9] = [
    "OVERVIEW", "CPU", "GPU", "MEM", "POWER", "NET", "DISK", "THERMALS", "PROCESSES",
];
/// Display labels: sentence case, acronyms kept uppercase.
pub const TAB_LABELS: [&str; 9] =
    ["Overview", "CPU", "GPU", "Mem", "Power", "Net", "Disk", "Thermals", "Processes"];

/// Inner content area: Overview starts at row 0; detail views keep a 1-row breadcrumb.
fn content_rect(size: ratatui::layout::Size, tab: usize) -> Rect {
    let top = if tab == 0 { 0 } else { 1 };
    Rect::new(0, top, size.width, size.height.saturating_sub(top + 1))
}

fn hit_rect(r: Rect, col: u16, row: u16) -> bool {
    r.width > 0 && r.height > 0 && col >= r.x && col < r.right() && row >= r.y && row < r.bottom()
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
            fans: FanTelemetry::spawn(interval_ms),
            processes: ProcessState::new(interval_ms),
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
                        if self.tab == 0 {
                            let ov = self.processes.overview_rect.get();
                            match mouse.kind {
                                MouseEventKind::ScrollUp if hit_rect(ov, mouse.column, mouse.row) => {
                                    let cur = self.processes.overview_scroll.get();
                                    self.processes.overview_scroll.set(cur.saturating_sub(3));
                                }
                                MouseEventKind::ScrollDown
                                    if hit_rect(ov, mouse.column, mouse.row) =>
                                {
                                    let cur = self.processes.overview_scroll.get();
                                    let max_off = self
                                        .processes
                                        .view()
                                        .len()
                                        .saturating_sub(ov.height.saturating_sub(1) as usize);
                                    self.processes
                                        .overview_scroll
                                        .set((cur + 3).min(max_off));
                                }
                                MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                                    if ov.height >= 2
                                        && hit_rect(ov, mouse.column, mouse.row)
                                        && mouse.row > ov.y
                                    {
                                        let idx = self.processes.overview_scroll.get()
                                            + (mouse.row - ov.y - 1) as usize;
                                        if let Some(pid) =
                                            self.processes.view().get(idx).map(|p| p.pid)
                                        {
                                            self.tab = TABS
                                                .iter()
                                                .position(|t| *t == "PROCESSES")
                                                .unwrap_or(0);
                                            self.processes.inspect_pid(pid);
                                            continue;
                                        }
                                    }
                                    let size = t.size()?;
                                    let content = content_rect(size, self.tab);
                                    let show_gpu = crate::ui::gpu_active(self);
                                    if let Some(cell) = crate::ui::focus_at(
                                        mouse.column,
                                        mouse.row,
                                        content,
                                        show_gpu,
                                    ) {
                                        self.focus = cell;
                                        self.tab = crate::ui::FOCUS_TABS[cell];
                                    }
                                }
                                _ => {}
                            }
                        } else if TABS[self.tab] == "PROCESSES" && !self.processes.filter_mode {
                            match mouse.kind {
                                MouseEventKind::ScrollUp => {
                                    if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.inspector_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.scroll_inspector_wheel(false);
                                    } else {
                                        self.processes.cancel_kill();
                                        if !self.processes.is_inspecting() {
                                            self.processes.follow_pid = None;
                                        }
                                        self.processes.move_sel(-3);
                                    }
                                }
                                MouseEventKind::ScrollDown => {
                                    if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.inspector_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.scroll_inspector_wheel(true);
                                    } else {
                                        self.processes.cancel_kill();
                                        if !self.processes.is_inspecting() {
                                            self.processes.follow_pid = None;
                                        }
                                        self.processes.move_sel(3);
                                    }
                                }
                                MouseEventKind::ScrollLeft if self.processes.is_inspecting() => {
                                    self.processes.scroll_inspect_x(-6);
                                }
                                MouseEventKind::ScrollRight if self.processes.is_inspecting() => {
                                    self.processes.scroll_inspect_x(6);
                                }
                                MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                                    if mouse.row == 0 {
                                        self.processes.cancel_kill();
                                        self.processes.close_inspector();
                                        self.tab = 0;
                                    } else if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.parent_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.inspect_parent();
                                    } else if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.cmd_row_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.set_inspect_field(InspectField::Cmd);
                                    } else if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.exe_row_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.set_inspect_field(InspectField::Exe);
                                    } else if self.processes.is_inspecting()
                                        && hit_rect(
                                            self.processes.cwd_row_rect.get(),
                                            mouse.column,
                                            mouse.row,
                                        )
                                    {
                                        self.processes.set_inspect_field(InspectField::Cwd);
                                    } else {
                                        let tr = self.processes.table_rect.get();
                                        if mouse.column >= tr.x && mouse.column < tr.right() {
                                            if mouse.row == tr.y {
                                                let mem_x = self.processes.mem_col_x.get();
                                                let cpu_x = self.processes.cpu_col_x.get();
                                                let time_x = self.processes.time_col_x.get();
                                                let user_x = self.processes.user_col_x.get();
                                                if mem_x > 0 && mouse.column >= mem_x {
                                                    self.processes.set_sort(SortKey::Mem);
                                                } else if cpu_x > 0 && mouse.column >= cpu_x {
                                                    self.processes.set_sort(SortKey::Cpu);
                                                } else if time_x > 0 && mouse.column >= time_x {
                                                    self.processes.set_sort(SortKey::Time);
                                                } else if user_x > 0 && mouse.column >= user_x {
                                                    self.processes.set_sort(SortKey::User);
                                                }
                                            } else if mouse.row > tr.y && mouse.row < tr.bottom() {
                                                self.processes.cancel_kill();
                                                let row_idx = (mouse.row - tr.y - 1) as usize;
                                                let target =
                                                    self.processes.scroll.get() + row_idx;
                                                let hit_info = self
                                                    .processes
                                                    .rows()
                                                    .get(target)
                                                    .map(|r| {
                                                        (
                                                            r.proc.pid,
                                                            r.collapsed.is_some(),
                                                            r.tree_prefix.chars().count() as u16,
                                                        )
                                                    });
                                                if let Some((pid, has_children, pref_chars)) =
                                                    hit_info
                                                {
                                                    let glyph_x = tr.x + 9 + pref_chars;
                                                    if self.processes.tree_mode
                                                        && has_children
                                                        && mouse.column
                                                            >= glyph_x.saturating_sub(1)
                                                        && mouse.column <= glyph_x + 1
                                                    {
                                                        self.processes.selected = target;
                                                        self.processes.toggle_collapse_pid(pid);
                                                    } else if self.processes.selected == target {
                                                        self.processes.toggle_inspect_selected();
                                                    } else {
                                                        self.processes.selected = target;
                                                        if self.processes.is_inspecting() {
                                                            self.processes.inspect_pid(pid);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        } else if matches!(
                            mouse.kind,
                            MouseEventKind::Down(crossterm::event::MouseButton::Left)
                        ) && mouse.row == 0
                        {
                            // Click the breadcrumb to go back.
                            self.processes.cancel_kill();
                            self.processes.close_inspector();
                            self.tab = 0;
                        }
                        continue;
                    }
                    let Event::Key(k) = event else { continue };
                    if self.processes.confirm_kill.is_some() {
                        match k.code {
                            KeyCode::Char('y') | KeyCode::Char('Y') => {
                                self.processes.execute_kill(false);
                            }
                            KeyCode::Char('K') => {
                                self.processes.execute_kill(true);
                            }
                            _ => {
                                self.processes.cancel_kill();
                            }
                        }
                        continue;
                    }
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
                        KeyCode::Char('c') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.copy_selected();
                            }
                        }
                        KeyCode::Char('x') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.request_kill_selected();
                            }
                        }
                        KeyCode::Char(' ') => {
                            self.processes.toggle_pause();
                        }
                        KeyCode::Char('o') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.reveal_selected_in_finder();
                            }
                        }
                        KeyCode::Char('t') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.toggle_tree();
                            }
                        }
                        KeyCode::Char('u') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.toggle_only_mine();
                            }
                        }
                        KeyCode::Char('f') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.toggle_follow();
                            }
                        }
                        KeyCode::Char('p') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.inspect_parent();
                            }
                        }
                        KeyCode::Tab => {
                            if TABS[self.tab] == "PROCESSES" && self.processes.is_inspecting() {
                                self.processes.cycle_inspect_field();
                            }
                        }
                        KeyCode::Char(c @ '1'..='9') => {
                            let i = (c as usize) - ('1' as usize);
                            if i < TABS.len() {
                                self.processes.cancel_kill();
                                if TABS[i] != "PROCESSES" {
                                    self.processes.close_inspector();
                                }
                                self.tab = i;
                            }
                        }
                        KeyCode::Char('0') => {
                            self.processes.cancel_kill();
                            self.processes.close_inspector();
                            self.tab = 0;
                        }
                        KeyCode::Right => {
                            if self.tab == 0 {
                                let show_gpu = crate::ui::gpu_active(self);
                                self.focus = crate::ui::neighbor(self.focus, 1, 0, show_gpu);
                            } else if TABS[self.tab] == "PROCESSES" {
                                if self.processes.tree_mode {
                                    self.processes.expand_selected();
                                } else if self.processes.is_inspecting() {
                                    self.processes.scroll_inspect_x(8);
                                }
                            }
                        }
                        KeyCode::Left => {
                            if self.tab == 0 {
                                let show_gpu = crate::ui::gpu_active(self);
                                self.focus = crate::ui::neighbor(self.focus, -1, 0, show_gpu);
                            } else if TABS[self.tab] == "PROCESSES" {
                                if self.processes.tree_mode {
                                    self.processes.collapse_selected();
                                } else if self.processes.is_inspecting() {
                                    self.processes.scroll_inspect_x(-8);
                                }
                            }
                        }
                        KeyCode::Char('h') | KeyCode::Char('[') => {
                            if TABS[self.tab] == "PROCESSES" && self.processes.is_inspecting() {
                                self.processes.scroll_inspect_x(-8);
                            }
                        }
                        KeyCode::Char('l') | KeyCode::Char(']') => {
                            if TABS[self.tab] == "PROCESSES" && self.processes.is_inspecting() {
                                self.processes.scroll_inspect_x(8);
                            }
                        }
                        KeyCode::Char('+') | KeyCode::Char('=') => {
                            self.set_interval_ms((self.interval_ms + 500).min(10000));
                        }
                        KeyCode::Char('-') => {
                            self.set_interval_ms(self.interval_ms.saturating_sub(500).max(200));
                        }
                        KeyCode::Char('/') => {
                            self.processes.cancel_kill();
                            self.tab = TABS.iter().position(|t| *t == "PROCESSES").unwrap_or(self.tab);
                            self.processes.filter_mode = true;
                        }
                        KeyCode::Char('s') => {
                            if TABS[self.tab] == "PROCESSES" {
                                self.processes.cycle_sort();
                            }
                        }
                        KeyCode::Enter => {
                            if self.tab == 0 {
                                self.tab = crate::ui::FOCUS_TABS[self.focus.min(crate::ui::FOCUS_TABS.len() - 1)];
                            } else if TABS[self.tab] == "PROCESSES" {
                                self.processes.toggle_inspect_selected();
                            }
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            if self.tab == 0 {
                                let show_gpu = crate::ui::gpu_active(self);
                                self.focus = crate::ui::neighbor(self.focus, 0, -1, show_gpu);
                            } else if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.move_sel(-1);
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            if self.tab == 0 {
                                let show_gpu = crate::ui::gpu_active(self);
                                self.focus = crate::ui::neighbor(self.focus, 0, 1, show_gpu);
                            } else if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.move_sel(1);
                            }
                        }
                        KeyCode::PageUp => {
                            if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.move_sel(-15);
                            }
                        }
                        KeyCode::PageDown => {
                            if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.move_sel(15);
                            }
                        }
                        KeyCode::Char('g') => {
                            if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.selected = 0;
                            }
                        }
                        KeyCode::Char('G') => {
                            if TABS[self.tab] == "PROCESSES" {
                                if !self.processes.is_inspecting() {
                                    self.processes.follow_pid = None;
                                }
                                self.processes.selected = self.processes.view_len().saturating_sub(1);
                            }
                        }
                        KeyCode::Esc => {
                            if TABS[self.tab] == "PROCESSES" && self.processes.is_inspecting() {
                                self.processes.close_inspector();
                            } else if self.tab != 0 {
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
                if !self.processes.paused {
                    self.fans.poll();
                    let (cpu_temp, gpu_temp) = self
                        .fans
                        .temps
                        .as_ref()
                        .map(|t| (t.cpu_avg, t.gpu_avg))
                        .unwrap_or((0.0, 0.0));
                    self.collector.poll(self.fans.sys_power_smc, cpu_temp, gpu_temp);
                }
                self.processes.set_interval(self.proc_interval_ms());
                self.processes.poll();
                last = Instant::now();
            }
        }
        self.collector.stop();
        self.fans.stop();
        self.processes.stop();
        Ok(())
    }

    fn set_interval_ms(&mut self, ms: u64) {
        self.interval_ms = ms;
        self.collector
            .set_sample_interval(ms.saturating_sub(50).max(250) as u32);
        self.fans.set_interval(ms);
        self.processes.set_interval(self.proc_interval_ms());
    }

    fn proc_interval_ms(&self) -> u64 {
        match TABS[self.tab] {
            "PROCESSES" => self.interval_ms.max(500),
            "OVERVIEW" => (self.interval_ms * 3).max(2500),
            _ => (self.interval_ms * 5).max(2500),
        }
    }
}
