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

### Fan control (implemented, root-only)

Control lives inside the Thermals view, not in a separate view: under the two
charts, one box per fan, drawn the way macfan draws it.

```text
┏▶ Left Fan  MANUAL  linked ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓
┃ 4120 RPM  target  4120    2317–7826   avg 4073  rising                       ┃
┃████████████████░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  33%                        ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛
┌  Right Fan  SYSTEM ────────────────────────────────────────────────────────┐
│ 2410 RPM  target  2400    2317–7826   avg 2400  steady                      │
│█░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░   2%                        │
└────────────────────────────────────────────────────────────────────────────┘
←→ ±100 RPM   ⇧←→ ±500   m auto/manual   f full   a all auto   space linked
```

The selected fan gets a thick border in the accent colour and a `▶` title mark;
the others stay plain. The bar is `(actual - F0Mn) / (F0Mx - F0Mn)`, so an idle fan
reads empty and full blast reads full, instead of a percentage of nothing the user
can act on. Kept from the old summary line: `avg` over the window and the net
trend, which macfan does not show.

The keys are macfan's, deliberately — no house dialect.

| key | action |
| --- | --- |
| `↑` / `↓` (or `j` / `k`) | select fan |
| `←` / `→` | target ∓ 100 RPM |
| `shift←` / `shift→` | target ∓ 500 RPM |
| `m` | toggle the selected fan between manual and automatic |
| `f` | full blast (target = `F0Mx`) |
| `space` | link the fans so they move together |
| `a` | every fan back to automatic |
| `Q` | keep the manual targets after quitting (default: restore auto) |

**No sudo to launch.** The TUI always runs as you. The first fan change suspends the
terminal, runs `sudo -v` so PAM can ask for Touch ID (with `pam_tid` configured for
`sudo`) or the password, then starts `komodomon --fan-daemon` with `sudo -n`. That
helper is the only process that touches the SMC write path; the TUI talks to it over
a line protocol on stdin/stdout (`src/daemon.rs` ↔ `src/control.rs`). Refusing the
prompt costs nothing: the panel says `fan changes need sudo (Touch ID) — cancelled`
and stays read-only. Before authorizing, the control line reads
`read-only — change a fan and macOS asks for Touch ID`.

The fingerprint comes from `sudo` itself, not from us: `/etc/pam.d/sudo` includes
`sudo_local` before any password module, and on a Mac with Touch ID enrolled that
file normally already carries `auth sufficient pam_tid.so`. Nothing to install, and
nothing for this app to do differently — `sudo -v` is what raises the dialog. Without
that line (or without a sensor) the same prompt asks for the password, in the same
place, with the same behaviour.

Stated before handing over the terminal, so a still screen is not mistaken for a
freeze: `komodomon: Touch ID (or password) once, to change fan speed`.

Guards, in `src/fan.rs`:

- The daemon refuses to start without root, so there is no unprivileged write path.
- `clamp_target` keeps every target inside the firmware band `F0Mn..F0Mx`. A `Mn`
  that reads as `0` is treated as a probe artefact and floored at 1000 RPM, so a
  bad read can never stop an impeller.
- `set_target` writes the mode first, then the target, so the hardware never takes
  a new RPM while still in auto.
- **Read-back, never trust the write.** After every write the fan is re-read and the
  result line reports what the hardware did: `Left Fan → 2400 RPM (manual)`, or
  `Left Fan did not stick — reads 2317 RPM AUTO` when the system reclaimed the fan.
  The setpoint is judged with macfan's 25 RPM tolerance; `Ac` is never used to judge,
  because the impeller ramps far slower than one poll.
- **The thermal manager must be released, but only when it refuses.** On M3/M4 the
  fans sit in `F0Md = 3` (`SYSTEM`) and are turned fully off while the machine is
  cool, which is why `Ac` reads 0 RPM at idle. Manual mode is then rejected with SMC
  `0x82`. The sequence, after macfan: try `F0Md = 1` directly (that is all M1, and
  most M3/M4, need); only on `0x82` write `Ftst = 1`, wait 3 s, then retry the mode
  write every 100 ms up to 60 times. Only `0x82` is retried; any other error is
  reported at once. Going back to auto writes `F0Md = 0` **and** clears the setpoint
  (`F0Tg = 0`, best effort), because the firmware keeps a fan manual while a target
  is still dialled in — the same trap macfan dodges in `fan_to_auto`, with the same
  ten retries 50 ms apart. `Ftst` is
  released as soon as no fan reads `MANUAL` any more.
- **Writes never block the render** (`src/control.rs`). Every fan write is a job on
  a worker thread with its own SMC connection; the panel sends and keeps drawing,
  then drains the reply at the top of the loop. The unlock therefore costs its 3 s
  plus up to 6 s of retries **in the worker**, and the keys stay live throughout.
  Same split as macfan, without its `Desired` state machine: the reply carries the
  fan as re-read from the hardware, which is the only state we trust.
- The exit path is the exception: `Drop` joins the worker first (so the restore is
  the last thing touching the fans), then restores auto synchronously.
- **`Ftst` is one byte.** Measured on an M4 Pro: `Ftst` exists as `ui8`, size 1. It
  is written as one byte. mactop pushes it as a 4-byte float, the write fails, and
  its source concludes the key is absent on Apple Silicon
  (`sources/mactop/internal/app/ioreport.m:2589`) — that conclusion is wrong.
- **Write with the type the key declares.** `encode_num` covers `flt `, `fpe2`,
  `ui8 ` and `ui16`, the same set `smc.rs` already decoded. Measured keys on an M4
  Pro: `F0Tg` is `flt ` size 4, `F0Md` is `ui8 ` size 1.
- **One owner for the restore.** The root helper owns `Ftst` and hands it back on
  every exit except an explicit keep, not only on the restore path. `drop`
  announces the keep with `K`; after that the helper releases the manager. Any other
  way out — `Q`, EOF when the TUI dies, a panic — releases it, because a held `Ftst`
  with nobody asserting a target is the state that makes the fans hunt up and down
  while the safety loop chases the temperature. `FanTelemetry::drop` writes every fan
  back to auto when this process made it manual (`touched`) and `Q` did not ask to
  keep, so a manual mode set by another fan app is not stomped.
- **Re-assert every 2 s, like macfan.** The helper remembers `Desired::{Untouched,
  Auto, Manual(rpm)}` per fan and, on each idle timeout, puts back what the system
  reclaimed: a manual fan that fell back is re-engaged at the remembered setpoint, an
  auto fan that came back manual is released. A fan never written stays
  `Untouched` and is not touched. Without this pass macOS silently takes a fan back
  and the target sits in `F0Tg` doing nothing.

`Q` (keep) deliberately leaves `Ftst` held and the target dialled in, exactly as
macfan does. Nothing is asserting it after the process exits, so the recovery is the
same as for any stuck state:

```sh
sudo komodomon --fan-auto
```

CLI: `--fan-auto` is the recovery path and needs root:

```sh
komodomon --fan-status        # read-only JSON, no sudo
sudo komodomon --fan-auto     # every fan back to automatic
```

Headless `--fan-set` stays out of v1: it cannot honour restore-on-exit.

The dangerous state must be obvious in text, not only color.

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
│   ├── main.rs              # CLI: --fan-status, --fan-auto, interval
│   ├── app.rs               # AppState, key/mouse handling, 9 views, FOCUS_TABS
│   ├── ui.rs                # overview grid, hit-testing, all detail views
│   ├── components.rs        # panel/stat/gauge/history widgets
│   ├── theme.rs             # Nord-ish palette, usage/temp color ramps
│   ├── metrics.rs           # macmon worker thread + history buffers
│   ├── smc.rs               # AppleSMC key iteration/read (read-only)
│   ├── fans.rs              # FanTelemetry: fans + SMC temps + RPM history
│   ├── fan.rs               # Fan model, modes, limits, root-only write path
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

- Fan CLI shape (`fan_cli.go:35-248`): `--fan-status` JSON without root, target-spec parsing `RPM|pct|min|max` with validate-all-before-write and clamp to `F0Mn–F0Mx`, 25 RPM read-back tolerance, idempotent `--fan-auto` on fanless. Maps to `main.rs` + `fans.rs`. Do not take headless `--fan-set` leave-pinned-after-exit as default behavior.
- Memory pressure via `kern.memorystatus_vm_pressure_level` 1/2/4 + approx history (`memory_pressure.go:7-106`). Maps to memory panel.
- Full SMC temp enumeration + avg/hottest with labels. Maps to `temps.rs`.
- Battery via `IOPSCopyPowerSourcesInfo` / `AppleSmartBattery` (`power_source.go:27-167`). Maps to metrics.
- Process list model (`processes.go`): htop format, `/` filter, `F9` kill with confirm, `f` freeze, `g/G/j/k`. Maps to `processes.rs` / PROCESSES panel.
- DRAM R/W bandwidth concept (AMC DCS, PMP on M4 Pro/Max) and S-core-aware per-core usage. Maps to `metrics.rs` when feasible without sudo.

### Deferred (not v1)

- Headless `--headless --count --format --pretty`, Prometheus exporter, menubar/overlay, Thunderbolt/RDMA tree, 22 layouts, persistent themes, i18n. Keep v1 TUI-only and read-only by default.

Rust mapping: IOReport/SMC reads -> `metrics.rs`/`temps.rs`; fan CLI flags (`--fan-auto`, `--fan-status`) -> `main.rs` + `fans.rs`; headless `--fan-set` / prometheus -> future, not v1 default.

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
