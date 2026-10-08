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

### Fan control

- Read-only by default.
- Explicit fan-control menu.
- Confirmation before the first SMC write.
- Manual and automatic modes.
- Per-fan or linked-fan control.
- RPM clamped to hardware-reported limits.
- Read-back verification after every write.
- `a` action to restore all fans to automatic mode.
- Automatic restoration on recoverable exit paths; no program can clean up after `SIGKILL`, power loss, or kernel failure.
- Clear warning that manual control writes directly to the SMC.
- No automatic fan changes based only on temperature in the first version.

## Safety model

1. Normal startup performs no SMC writes.
2. Fan control requires an explicit menu action and root privileges.
3. SMC writes run outside the render loop.
4. Every write is verified by reading the value back.
5. Sensor or SMC errors stop manual control and attempt automatic mode.
6. The control state is visible: `AUTO`, `MANUAL`, or `SYSTEM`.
7. Quit restores automatic control by default.
8. Keeping manual settings requires an explicit confirmation.
9. Provide a recovery command:

```bash
sudo komodomon --fan-auto
```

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

Preferred composition:

```text
┌ KomodoMon · MacBook Pro · Apple M3 Pro · 16 GB ───────────────  12:42 ┐
│                                                                       │
│  CPU                         GPU                 MEMORY               │
│  18%  3.21 GHz               4%  510 MHz         8.4 / 16 GB  52%     │
│  P  22%   E  11%             0.8 W               swap 0.0 GB          │
│  ─────────────── chart             ───────────── chart               │
│                                                                       │
│  THERMALS                    POWER               FANS                 │
│  47 °C  Nominal              8.4 W                AUTO                 │
│  hottest 63 °C               CPU 5.1 W            L 0 RPM              │
│  pressure normal             GPU 0.8 W            R 0 RPM              │
│                                                                       │
│  ↑↓/←→ focus   Tab panels   +/− interval   f fan control   h help  q quit │
└───────────────────────────────────────────────────────────────────────┘
```

The overview should show one current value per domain. Detailed history, per-core data, I/O, and process data belong in focused views rather than competing for the first screen.

### Navigation model

- `Tab` / `Shift+Tab`: move between major views.
- Arrow keys: move within the current view.
- `Enter`: open details or confirm an action.
- `Esc`: close overlay or cancel.
- `h`: help.
- `q`: quit.

Major views:

```text
Overview · CPU · GPU · Memory · Power · Thermals · Fans · Processes
```

The selected view uses the accent color. Unselected views remain visually quiet.

### Fan control view

Fan control is a separate view, never mixed with passive monitoring:

```text
FANS                                             READ-ONLY

Left fan      0 RPM       target —       AUTO
Right fan     0 RPM       target —       AUTO

Thermals      47 °C       hottest 63 °C  Nominal

Press Enter to enable fan control
```

After explicit confirmation:

```text
FANS                                             MANUAL CONTROL

Left fan      3120 RPM    target 3500     MANUAL
Right fan     3354 RPM    target 3500     MANUAL

↑↓ select   ←→ adjust   m auto/manual   a all auto   Esc back
```

The dangerous state must be obvious in text, not only color.

### Responsive behavior

- Wide terminal: two-column overview.
- Medium terminal: two rows of full-width domain groups.
- Narrow terminal: one focused panel at a time; never crush text into unreadable columns.
- Hide charts before hiding current values.
- Hide secondary metrics before hiding fan mode or thermal state.

## Proposed layout

```text
komodomon/
├── src/
│   ├── main.rs
│   ├── app.rs
│   ├── metrics.rs
│   ├── powermetrics.rs
│   ├── smc.rs
│   ├── fans.rs
│   ├── temperatures.rs
│   ├── processes.rs
│   └── ui/
│       ├── mod.rs
│       ├── overview.rs
│       ├── fans.rs
│       ├── thermal.rs
│       └── processes.rs
├── sources/
│   ├── basitop/
│   ├── macfan/
│   └── mactop/       # Go reference for features and metric collection
└── MAIN.md
```

## Proposed interaction

Normal dashboard:

```text
CPU  GPU  MEM  POWER  THERMALS  FANS  PROCESSES
```

The fan panel displays telemetry only. A dedicated key opens the control menu:

```text
f       open fan-control confirmation
m       toggle manual/automatic for selected fan
space   link/unlink fans
arrows  adjust target RPM
a       restore all fans to automatic
q       leave and restore automatic mode
Q       leave while keeping manual settings, after confirmation
```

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

- Fan CLI shape (`fan_cli.go:35-248`): `--fan-status` JSON without root, target-spec parsing `RPM|pct|min|max` with validate-all-before-write and clamp to `F0Mn–F0Mx`, 25 RPM read-back tolerance, idempotent `--fan-auto` on fanless. Maps to `main.rs` + `fans.rs`. Do not take headless `--fan-set` leave-pinned-after-exit as default behavior.
- Memory pressure via `kern.memorystatus_vm_pressure_level` 1/2/4 + approx history (`memory_pressure.go:7-106`). Maps to memory panel.
- Full SMC temp enumeration + avg/hottest with labels. Maps to `temperatures.rs`.
- Battery via `IOPSCopyPowerSourcesInfo` / `AppleSmartBattery` (`power_source.go:27-167`). Maps to metrics.
- Process list model (`processes.go`): htop format, `/` filter, `F9` kill with confirm, `f` freeze, `g/G/j/k`. Maps to `processes.rs` / PROCESSES panel.
- DRAM R/W bandwidth concept (AMC DCS, PMP on M4 Pro/Max) and S-core-aware per-core usage. Maps to `metrics.rs` when feasible without sudo.

### Deferred (not v1)

- Headless `--headless --count --format --pretty`, Prometheus exporter, menubar/overlay, Thunderbolt/RDMA tree, 22 layouts, persistent themes, i18n. Keep v1 TUI-only and read-only by default.

Rust mapping: IOReport/SMC reads -> `metrics.rs`/`temperatures.rs`; fan CLI flags (`--fan-auto`, `--fan-status`) -> `main.rs` + `fans.rs`; headless `--fan-set` / prometheus -> future, not v1 default.

## Decision: fan control baseline (best option)

Baseline is `macfan`, not `mactop`. `mactop` alone is not safe enough for this project.

- Why `macfan`: dedicated control thread outside render loop (`sources/macfan/src/control.rs:50-121`), `Drop` restore on all paths except explicit keep (`control.rs:115-121`, `app.rs:98-150`), M3/M4 `Ftst` unlock with 3s wait + 300x100ms retry (`control.rs:220-254`), sleep/wake re-assert (`control.rs:283-326`), eager dirty tracking + conservative `Ftst` release (`control.rs:268-281,328-341`), clamp to `F0Mn–F0Mx` (`control.rs:187`, `fan.rs:140`), interruptible quit, `q` restore vs `Q` keep (`ui.rs:268-277`, `main.rs:111-120`).
- Fan-control baseline: use `macfan` safety behavior. Use `mactop` as a feature and hardware-behavior reference, but do not copy its less-safe control paths without adding the same restoration, retry, and read-back guarantees.
- v1 scope: TUI manual control + `q` restore / `Q` keep with confirm + `a` all-auto. CLI: `--fan-status` (read-only, no root) and `--fan-auto` (recovery, requires root). No headless `--fan-set` in v1 because it cannot honor restore-on-exit.

```bash
komodomon --fan-status   # read-only, no sudo
sudo komodomon --fan-auto
```

## Non-goals for v1

- No automatic fan curve or temperature-based control.
- No background daemon.
- No kernel extension.
- No write access during normal read-only monitoring.
- No headless manual fan mode that leaves fans pinned after exit.
- No promise of support for untested hardware or future macOS firmware.

## Validation requirements

Before enabling fan writes on a new machine:

1. Confirm the machine has physical fans.
2. Run `komodomon --fan-status` without `sudo`.
3. Verify fan count, names, RPM, and hardware limits.
4. Test `--fan-auto`.
5. Test manual mode at the lowest safe target.
6. Verify read-back after every write.
7. Test normal quit, Ctrl-C, panic cleanup, and sleep/wake recovery.
8. Document the tested model and macOS version.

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
