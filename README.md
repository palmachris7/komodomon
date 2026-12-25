# komodomon

Apple Silicon performance, thermal, power, and fan monitor TUI written in Rust. Read-only, no `sudo` required.

## Install

```bash
brew tap palmachris7/tap
brew install palmachris7/tap/komodomon
```

Apple Silicon uses the prebuilt release binary.

### From source (Cargo)

```bash
cargo install --git https://github.com/palmachris7/komodomon
```

## Usage

```bash
komodomon                  # launch TUI (default 1000ms)
komodomon -i 500           # custom refresh interval (ms)
komodomon --fan-status     # print read-only fan status as JSON
komodomon --bar            # print CPU and RAM metrics as JSON
komodomon --bar --watch    # stream CPU and RAM as TSV lines
komodomon --version
```

### Keys

- Arrow keys (and `j` / `k`): navigate Overview cards and Processes (`PageUp` / `PageDown` jump)
- Mouse scroll & click: scroll Processes, select/inspect rows, sort `CPU%`/`MEM` headers
- `Enter` or click: open detail view / inspect process in Processes (`CMD`, `EXE`, `CWD`)
- `x`: kill selected process (with `[y]` `SIGTERM` / `[K]` `SIGKILL` confirmation)
- `c`: copy selected process command to clipboard
- `o`: reveal selected process executable in Finder
- `s`: toggle CPU/MEM sort in Processes
- `1`–`9`: jump directly to a view (`0` or `Esc`: back to Overview)
- `/`: filter processes
- `+` / `-`: adjust refresh interval
- `q` / `Ctrl-C`: quit

## Requirements

- macOS on Apple Silicon (M1/M2/M3/M4)

## License

MIT © 2026 palmachris7
