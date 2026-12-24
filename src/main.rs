mod app;
mod apple_mem;
mod apple_soc;
mod components;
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
#[command(name = "komodomon", version, about = "KomodoMon — Apple Silicon monitor")]
struct Cli {
    /// Update interval in milliseconds
    #[arg(short, long, default_value = "1000")]
    interval: u64,
    /// Read-only fan status as JSON and exit (no sudo)
    #[arg(long)]
    fan_status: bool,
    /// Print CPU and RAM metrics as JSON for status bars and exit (no sudo)
    #[arg(long)]
    bar: bool,
    /// With --bar, stream CPU and RAM as TSV lines whenever values change
    #[arg(long)]
    watch: bool,
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();

    if cli.bar {
        use std::io::Write;
        let mut sys = sysinfo::System::new();
        sys.refresh_cpu_usage();
        if cli.watch {
            let dur = std::time::Duration::from_millis(cli.interval.max(250));
            let mut stdout = io::stdout().lock();
            let mut last: Option<(u32, u32)> = None;
            loop {
                std::thread::sleep(dur);
                sys.refresh_cpu_usage();
                let cpu = sys.global_cpu_usage().clamp(0.0, 100.0).round() as u32;
                let ram = apple_mem::read()
                    .map(|a| a.used_pct().clamp(0.0, 100.0).round() as u32)
                    .unwrap_or(0);
                if last != Some((cpu, ram)) {
                    if writeln!(stdout, "{cpu}\t{ram}").is_err() || stdout.flush().is_err() {
                        break;
                    }
                    last = Some((cpu, ram));
                }
            }
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        sys.refresh_cpu_usage();
        let cpu_pct = sys.global_cpu_usage().clamp(0.0, 100.0);
        let (ram_pct, ram_used_gb, ram_total_gb) = match apple_mem::read() {
            Some(a) => (
                a.used_pct().clamp(0.0, 100.0),
                a.used as f64 / 1073741824.0,
                a.total as f64 / 1073741824.0,
            ),
            None => (0.0, 0.0, 0.0),
        };
        println!(
            "{{\"cpu_pct\":{cpu_pct:.0},\"ram_pct\":{ram_pct:.0},\"ram_used_gb\":{ram_used_gb:.1},\"ram_total_gb\":{ram_total_gb:.1}}}"
        );
        return Ok(());
    }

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
    let soc = match apple_soc::SocInfo::detect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("komodomon requires Apple Silicon: {e}");
            std::process::exit(1);
        }
    };
    let sample_ms = cli.interval.saturating_sub(50).max(250) as u32;
    let collector = match MetricsCollector::new(256, sample_ms, soc.clone()) {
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
