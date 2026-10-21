# KomodoMon

Rust terminal monitor for Apple Silicon performance, thermals, power, processes, and safe fan control.

## Project identity

- Name: `komodomon`
- Binary: `komodomon`
- Language: Rust
- Interface: Ratatui TUI
- Platform: Apple Silicon Macs
- Default mode: read-only
- Logo: monitor lizard / Komodo dragon
- First target: Apple Silicon Macs with physical fans.
- Fanless Macs remain fully supported in read-only mode.

## Goals

### Apple Silicon monitoring

- CPU usage and frequency.
- P-core and E-core activity.
- GPU usage and frequency.
- Neural Engine activity when available.
- Memory and swap.
- Battery and charging state.
- Process list with CPU and memory usage.

### Thermal and power monitoring

- CPU and GPU temperatures.
- Thermal pressure.
- CPU, GPU, ANE, and SoC power.
- Disk throughput.
- Network throughput.
- Fan RPM, target RPM, limits, and mode.
- Live charts and short history buffers.

### Fans (read-only)

- Fan reading only: RPM, target RPM, limits, and mode.
- **No fan control.** KomodoMon never writes to the SMC.
- If another tool holds a fan manual, the view says `MANUAL`; that is information, not an offer to change it.

## Safety model

1. No SMC writes anywhere in the program. The write path is deleted, not disabled, so no flag or key can reach it.
2. `--fan-status` reads fans and exits; it needs no privileges.
3. Errors in a sensor or SMC key only affect that panel.

## Design direction

KomodoMon should feel like an Apple utility, not a dense server dashboard.

### Principles

- **Clarity first:** show the current state before history and detail.
- **One visual hierarchy:** title, primary values, secondary values, then charts.
- **Quiet surface:** avoid a heavy border around every panel.
- **One accent:** use one system-blue accent for selection and interaction; reserve warm colors for warnings.
- **Color has meaning:** neutral = normal, blue = selected/info, yellow = elevated, red = critical.
- **Whitespace is structure:** use spacing and alignment instead of decorative boxes.
- **No visual noise:** no gradients by default, no excessive icons, no animated elements except live charts.
- **Stable layout:** values should not move when digits change; use fixed-width fields.
- **Progressive disclosure:** overview first; detail appears in focused panels or overlays.

### Visual language

- Background: terminal default or near-black, never a large colored canvas.
- Primary text: high-contrast white.
- Secondary text: muted gray.
- Labels: small uppercase or compact title case, consistently aligned.
- Borders: use only for the selected panel, dialogs, and important boundaries.
- Charts: thin, quiet, and subordinate to the numeric value.
- Units: always visible (`%`, `W`, `°C`, `RPM`, `GB/s`).
- Status: text plus color; never color alone.

### Main screen

The first screen should answer four questions immediately:

```text
Is the Mac healthy?  What is busy?  What is hot?  Are the fans normal?
```

Actual overview (5 cards + 3 lower panels). The top row is split 67/33 so CPU gets
the wider chart; the second row is Mem / Thermals / Power; Processes takes the left
65% of the lower section with Net and Disk stacked on the right.

```text
┌──────────────────────────────────────────────────────────────────────┐
│  CPU                           │  GPU                                 │
│  18%   3.21 GHz                │  4%   510 MHz                        │
│  P 22%  E 11%                  │  0.8 W                               │
│  ── usage ──                   │  ── usage ──                         │
│                                │                                      │
│  MEM      │  THERMALS          │  POWER                               │
│  8.4/16GB │  44 °C             │  8.4 W                               │
│  52%      │  GPU 41 · peak 63  │  CPU 5.1 · GPU 0.8                   │
│  ── usage │  3421 RPM          │  ── power ──                         │
│                                │                                      │
│  PROCESSES                     │  NET              DISK               │
│  ▶ 1234 Chrome  12.3%          │  ▼ 1.2 MB/s       ▲ 4.0 MB/s         │
└──────────────────────────────────────────────────────────────────────┘
 ↑↓←→ focus  Enter open  / processes  +/- 1000ms  q quit   Apple M4 Pro  LIVE
```

Thermals is a single card: die temperature as the headline value, fan RPM inline
(`passive` when the fans are stopped, omitted on fanless Macs).

The overview shows one current value per domain. Detailed history, per-core data,
I/O, and process data belong in the expanded views rather than competing for the
first screen.

### Navigation model

There is no tab bar. The overview is the root; every card expands into a full
screen detail, and the breadcrumb (`‹ Overview / X`) is the way back.

- Arrow keys: move focus over the 8 overview cells (spatial, not row-order).
- `Enter` / left click: expand the focused card to its detail view.
- `Esc` / click the breadcrumb: return to the overview.
- `1`–`9`: jump straight to a view (see below); `0` also returns to the overview.
- `+` / `-`: change the sample interval by 500 ms.
- `q` / `Ctrl-C`: quit.

Major views:

```text
1 Overview · 2 CPU · 3 GPU · 4 Mem · 5 Power · 6 Net · 7 Disk · 8 Thermals · 9 Processes
```

Processes keys (both in the overview card and in its detail):

- `j` / `k`: move the selection; the list scrolls to keep it visible.
- `g` / `G`: first / last row.
- `Enter`: toggle CPU / MEM sort.
- `/`: jump to Processes and start filtering (typing captures keys, `Esc` clears).

### Thermals view

Thermals is one view, not two: temperature on the left, the fans reacting to it
on the right. Splitting them made the fans unreachable at 0 RPM and duplicated the
thermal story.

```text
┌ ◌ Thermals  44°C ────────────────────────────────────────────────────┐
│ CPU 43.6°C    GPU 44.2°C                                             │
│ SMC 279 sensors  avg 43.0°C  hot TVMr 82.1°C                         │
│ ┌ TEMPERATURE ───────┐ ┌ FANS ────────────────┐                      │
│ │ 43.6 °C            │ │ 2400 RPM             │                      │
│ │ ⣀⠤⣀⠤⠤⣀⠤⣀⠤⣀⠤     │ │ ⣀⠤⣀⠤⠤⣀⠤⣀⠤⣀⠤⣀⠤⣀⠤      │  ← one line per fan │
│ └────────────────────┘ └──────────────────────┘                      │
│ Fan        RPM  Load              %  Mode    Range                   │
│ Left Fan  2400  █████░░░░░░░░░   52  SYSTEM  2317–7826               │
│ Right Fan 2400  █████░░░░░░░░░   52  SYSTEM  2317–7826               │
│ Left Fan   avg 2310   peak 2600   min 1800   target 2400   steady   │
│ Right Fan  avg 2310   peak 2600   min 1800   target 2400   steady   │
└──────────────────────────────────────────────────────────────────────┘
```

The skeleton matches the CPU view: 2-line header, two boxed charts side by side,
numbers underneath. `fan_overview_chart` is `overview_chart` with the fan chart
inside, so the FANS box carries one coloured line per fan.

The `steady`/`rising`/`falling` column is the net move across the window (last
sample vs the oldest one still buffered), not a comparison against its own average.

Two temperature sources are shown deliberately and labelled: macmon die averages
(`CPU` / `GPU`) and the full SMC `T*` scan (`SMC  N sensors  avg  hot`). They are
different granularities, not a contradiction.

### Responsive behavior

- Wide terminal: two-column overview.
- Medium terminal: two rows of full-width domain groups.
- Narrow terminal: one focused panel at a time; never crush text into unreadable columns.
- Hide charts before hiding current values.
- Hide secondary metrics before hiding fan mode or thermal state.

## Layout (as built)

```text
komodomon/
├── src/
│   ├── main.rs              # CLI: --fan-status, interval
│   ├── app.rs               # AppState, key/mouse handling, 9 views, FOCUS_TABS
│   ├── ui.rs                # overview grid, hit-testing, all detail views
│   ├── components.rs        # panel/stat/gauge/history widgets
│   ├── theme.rs             # Nord-ish palette, usage/temp color ramps
│   ├── metrics.rs           # macmon worker thread + history buffers
│   ├── smc.rs               # AppleSMC key iteration/read (read-only)
│   ├── fans.rs              # FanTelemetry: fans + SMC temps + RPM history
│   ├── fan.rs               # Fan model, modes, limits (read-only)
│   ├── temps.rs             # SMC `T*` sensor scan: count, avg, hottest
│   ├── apple_mem.rs         # Activity Monitor-style memory math
│   ├── processes.rs         # process list, sort, filter, selection
│   └── widgets/
│       ├── braille.rs
│       ├── braille_chart.rs # filled/sparkline/pulse charts, two series
│       ├── gradient.rs
│       └── gradient_gauge.rs
├── sources/                 # reference projects (git-ignored)
└── MAIN.md
```

## Interaction (as built)

```text
arrows       move focus over the overview cells
Enter        expand the focused card
Esc          back / clear filter
0-9          jump to a view
+ / -        sample interval ±500 ms
j/k g/G      move selection in Processes
/            Processes + filter
q / Ctrl-C   quit
```

Fan writes, a control menu, and `space`
to link fans are still future work: no SMC write path exists in v1.

## Data architecture

```text
macmon / powermetrics / AppleSMC
                    ↓
             background workers
                    ↓
             typed application state
                    ↓
                 Ratatui UI
```

Fan control commands should use a dedicated channel:

```rust
enum FanCommand {
    SetTarget { fan: usize, rpm: f32 },
    SetManual { fan: usize },
    SetAuto { fan: usize },
    SetAllAuto,
    RestoreOnExit,
}
```

## Source projects

- `sources/basitop`: Apple Silicon metrics dashboard and Ratatui structure.
- `sources/macfan`: AppleSMC fan control, thermal sensors, safety cleanup, and M3/M4 unlock handling.
- `sources/mactop` (Go reference): `github.com/metaspartan/mactop` MIT © Carsen Klock. Use its features, metric coverage, CLI design, and hardware behavior as references. Reimplement the needed parts in Rust; do not copy Go code directly.

Both Rust projects retain their original licenses. Preserve their attribution when code is merged. `mactop` retains its MIT license in `sources/mactop/LICENSE`.

## Go reference (mactop) — adopted

Reference data path from `mactop`: SMC + IOReport + IOKit + Mach `host_processor_info`, plus `NSProcessInfo.thermalState` (`sources/mactop/internal/app/ioreport.m`, `native_stats.go`, `metrics.go`). KomodoMon should use the best native Rust implementation available for each metric.

### Take for v1

- Fan read shape (`fan_cli.go:35-248`): `--fan-status` JSON without root. Maps to `main.rs` + `fans.rs`. The write half of that CLI is deliberately not ported.
- Memory pressure via `kern.memorystatus_vm_pressure_level` 1/2/4 + approx history (`memory_pressure.go:7-106`). Maps to memory panel.
- Full SMC temp enumeration + avg/hottest with labels. Maps to `temps.rs`.
- Battery via `IOPSCopyPowerSourcesInfo` / `AppleSmartBattery` (`power_source.go:27-167`). Maps to metrics.
- Process list model (`processes.go`): htop format, `/` filter, `F9` kill with confirm, `f` freeze, `g/G/j/k`. Maps to `processes.rs` / PROCESSES panel.
- DRAM R/W bandwidth concept (AMC DCS, PMP on M4 Pro/Max) and S-core-aware per-core usage. Maps to `metrics.rs` when feasible without sudo.

### Deferred (not v1)

- Headless `--headless --count --format --pretty`, Prometheus exporter, menubar/overlay, Thunderbolt/RDMA tree, 22 layouts, persistent themes, i18n. Keep v1 TUI-only and read-only by default.

Rust mapping: IOReport/SMC reads -> `metrics.rs`/`temps.rs`; read-only `--fan-status` -> `main.rs` + `fans.rs`. Fan writes are out of scope.

## Decision: no fan control

Fan writes were implemented and then removed. Keeping them was the wrong trade:

- A held `Ftst` (force-test mode) with no process asserting a target leaves the fans
  to the firmware's safety loop, which reads as the fans hunting up and down.
- Recovering from that state is not reliable: the thermal manager rejects mode writes
  with SMC `0x82`, so the tool that caused the state may be unable to undo it.
- Watching the fans is cheap and safe. Changing them is a different product with a
  different failure mode, and it does not belong in a monitor.

`sources/macfan` stays as the reference for *reading* fans.

## Non-goals for v1

- No fan writes of any kind: no manual targets, no curves, no `--fan-set`.
- No background daemon.
- No kernel extension.
- No write access during normal read-only monitoring.
- No headless manual fan mode that leaves fans pinned after exit.
- No promise of support for untested hardware or future macOS firmware.

## Validation requirements

1. `komodomon --fan-status` without `sudo` reports fan count, names, RPM, limits, and mode.
2. A fan held manual by another tool shows `MANUAL`; nothing here changes it.
3. `cargo check` is warning-free and `cargo test` passes.

## Merge strategy

1. Build the copied `basitop` source unchanged.
2. Build the copied `macfan` source unchanged.
3. Extract SMC, fan, control, and temperature modules.
4. Add fan telemetry to the `basitop` application state.
5. Add a read-only fan panel.
6. Add the explicit fan-control menu.
7. Add cleanup and recovery tests.
8. Test read-only mode on supported and fanless Macs.
9. Test manual control only on known supported hardware.
10. Add documentation for hardware limitations and recovery.
11. Keep `basitop`, `macfan`, and any optional `mactop` reference attribution and licenses.
12. Do not claim unconditional restoration after `SIGKILL`, power loss, kernel panic, or SMC failure.

## Positioning

> KomodoMon — Apple Silicon performance, thermal, power, and fan monitoring in Rust.
