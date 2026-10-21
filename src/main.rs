mod app;
mod apple_mem;
mod components;
mod control;
mod daemon;
mod fan;
mod fans;
mod metrics;
mod processes;
mod smc;
mod temps;
mod theme;
mod ui;
mod widgets;

use clap::Parser;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use std::io;

use metrics::MetricsCollector;

#[derive(Parser)]
#[command(name = "komodomon", about = "KomodoMon — Apple Silicon monitor")]
struct Cli {
    /// Update interval in milliseconds
    #[arg(short, long, default_value = "1000")]
    interval: u64,
    /// Read-only fan status as JSON and exit (no sudo)
    #[arg(long)]
    fan_status: bool,
    /// Restore all fans to automatic control and exit (requires sudo)
    #[arg(long)]
    fan_auto: bool,
    /// Internal: root-side fan writer, spawned by the TUI after authorization
    #[arg(long, hide = true)]
    fan_daemon: bool,
}

/// Give the terminal back to the normal screen so an external program (sudo, and
/// whatever PAM uses for Touch ID) can read and print like a person expects.
pub fn terminal_suspend() -> io::Result<()> {
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        crossterm::cursor::Show
    )
}

/// Take it back, exactly as `main` set it up.
pub fn terminal_resume() -> io::Result<()> {
    crossterm::terminal::enable_raw_mode()?;
    crossterm::execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();

    if cli.fan_daemon {
        if !smc::is_root() {
            eprintln!("komodomon --fan-daemon: requires root");
            std::process::exit(1);
        }
        return daemon::run();
    }

    // v1 CLI scope: status (read-only) + auto (recovery). No headless --fan-set.
    if cli.fan_status {
        let t = fans::FanTelemetry::new();
        if !t.available {
            println!("[]");
            return Ok(());
        }
        let mut out = String::from("[");
        for (i, fan) in t.fans.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":{},\"name\":\"{}\",\"actual_rpm\":{:.0},\"target_rpm\":{:.0},\"min_rpm\":{:.0},\"max_rpm\":{:.0},\"mode\":\"{}\"}}",
                fan.index, fan.name, fan.actual, fan.target, fan.min, fan.max, fans::FanTelemetry::mode_str(fan),
            ));
        }
        out.push(']');
        println!("{out}");
        return Ok(());
    }
    if cli.fan_auto {
        if !smc::is_root() {
            eprintln!("komodomon --fan-auto: requires sudo (fan writes are root-only)");
            std::process::exit(1);
        }
        let mut t = fans::FanTelemetry::new();
        if !t.available {
            eprintln!("komodomon --fan-auto: AppleSMC unavailable");
            std::process::exit(1);
        }
        match t.set_all_auto() {
            Ok(msg) => println!("{msg}"),
            Err(e) => {
                eprintln!("komodomon --fan-auto failed: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    let soc = match macmon::SocInfo::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("komodomon requires Apple Silicon: {e}");
            std::process::exit(1);
        }
    };
    let sample_ms = ((cli.interval / 2).max(250)) as u32;
    let collector = match MetricsCollector::new(256, sample_ms) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("metrics init failed: {e}");
            std::process::exit(1);
        }
    };

    let mut state = app::AppState::new(collector, cli.interval);
    state.chip_name = soc.chip_name.clone();
    state.ecpu_cores = soc.ecpu_cores;
    state.pcpu_cores = soc.pcpu_cores;
    state.ecpu_label = soc.ecpu_label.clone();
    state.pcpu_label = soc.pcpu_label.clone();
    state.gpu_cores = soc.gpu_cores;

    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        original_hook(info);
    }));

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;
    let res = state.run(&mut terminal);
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(terminal.backend_mut(), LeaveAlternateScreen, DisableMouseCapture)?;
    terminal.show_cursor()?;
    res
}
