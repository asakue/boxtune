# boxtune

CLI, terminal UI, and native desktop GUI utility written in Rust for diagnosing, cleaning, AOT-compiling, and tuning Android TV boxes over ADB (USB or Wi-Fi).

Designed for low-RAM budget Android TV hardware (1-2 GB RAM, eMMC flash, Allwinner / Amlogic / Rockchip SoCs) where modern streaming applications suffer from UI frame drops, JIT compilation stalls, slow eMMC fsync latency, and background memory pressure.

## Binaries Included

Every release archive ships two standalone native binaries sharing the same core engine:

- `boxtune` -- CLI and interactive terminal UI (`ratatui`), ~1 MB stripped binary.
- `boxtune-gui` -- Native desktop graphical interface (`eframe`/`egui`) with device picker, Wi-Fi connect, bottleneck inspector, optimization checklist, app AOT/cache manager, frame benchmark view, and action log.

## Capabilities

Works on both non-rooted and rooted Android TV boxes. Root-only optimizations are detected automatically and skipped cleanly when root is unavailable.

### Standard ADB (no root required)

- Hardware and system diagnostics: RAM/ZRAM state, eMMC I/O scheduler, CPU governor and temperature, display mode, Wi-Fi link speed, top PSS memory consumers, and ART compilation status of installed apps.
- Automatic bottleneck detection with severity ranking (`HIGH`, `WARN`, `INFO`) and JSON export (`--json`).
- ART AOT compilation (`cmd package compile -m speed`) for heavy streaming apps, WebView, and the TV launcher to eliminate interpreter and JIT stalls.
- Safe cache cleanup (`pm trim-caches` and cache directory trimming) that never wipes logins, profiles, or app databases.
- UI animation scaling (`window`, `transition`, `animator` set to `0`) and cached background process cap (`max_cached_processes=8`).
- Background execution throttling (`appops RUN_IN_BACKGROUND` / `RUN_ANY_IN_BACKGROUND`) for idle third-party apps while keeping them functional on launch.
- Doze whitelisting and active standby bucket prioritization for target streaming apps.
- Reversible TV debloat (`pm disable-user --user 0`) for non-TV system providers (calendar, contacts, print spooler, screensaver dreams, wallpaper services).
- Frame rendering benchmark (`dumpsys gfxinfo` p50/p90/p95/p99 percentiles, jank percentage, slow UI/draw counters, PSS memory, and active View count).
- Full rollback (`boxtune restore` or Restore Defaults in GUI/TUI) to revert system settings, background policies, and disabled packages.

### Root ADB / Magisk (unlocked automatically when `uid=0` or `su` is available)

- eMMC I/O scheduler switching (`cfq`/`bfq` -> `noop`, `none`, or `mq-deadline`), `iostats=0`, `add_random=0`, `read_ahead_kb=256`.
- CPU governor responsiveness tuning (`interactive`: `go_hispeed_load=60`, `target_loads=65`, `io_is_busy=1`, `timer_rate=10000`; `schedutil`: reduced `up_rate_limit_us`).
- VM and ZRAM memory tuning (`swappiness=100` when ZRAM is present, `vfs_cache_pressure=60`, `dirty_ratio=10`, `dirty_background_ratio=5`, `page-cluster=0`).
- Optional persistent Magisk boot script (`/data/adb/service.d/99_boxtune.sh`) with a post-boot delay so `init` triggers do not overwrite I/O and CPU parameters.

## Prerequisites

- An Android TV / Google TV / AOSP TV box with **USB Debugging** or **Network/Wireless Debugging** enabled in Developer Options.
- `adb` (Android SDK Platform-Tools) in `PATH`, in a `platform-tools/` folder next to the binary, or passed via `--adb-path`.

## Installation

### Prebuilt binaries

Download the archive for your operating system from the [Releases](https://github.com/asakue/boxtune/releases) page. Each archive contains both `boxtune` and `boxtune-gui`:

- Linux x86_64 (`boxtune-*-linux-x86_64.tar.gz`)
- Linux ARM64 (`boxtune-*-linux-aarch64.tar.gz`)
- Windows x86_64 (`boxtune-*-windows-x86_64.zip`)
- macOS Apple Silicon (`boxtune-*-macos-aarch64.tar.gz`)
- macOS Intel (`boxtune-*-macos-x86_64.tar.gz`)

Verify integrity against `SHA256SUMS.txt`.

### Build from source

Requires Rust 1.75 or newer:

```bash
git clone https://github.com/asakue/boxtune.git
cd boxtune

# CLI / TUI only
cargo build --release --bin boxtune

# Desktop GUI
cargo build --release --bin boxtune-gui --features gui
```

Compiled binaries are placed in `target/release/` (`boxtune` / `boxtune-gui`, with `.exe` on Windows).

## Quick Start

### Desktop GUI

Launch `boxtune-gui` (double-click `boxtune-gui.exe` on Windows or run `./boxtune-gui` on Linux/macOS):

```bash
./boxtune-gui
# or specify a custom adb binary:
./boxtune-gui --adb-path /path/to/adb
```

Select a USB device from the top bar or enter a Wi-Fi IP (`192.168.0.42`) and click **Connect**. All ADB operations run on a background worker thread so the window stays responsive during AOT compilation.

### Interactive TUI and CLI

Connect your TV box via USB, or connect over Wi-Fi:

```bash
boxtune connect 192.168.0.42
boxtune devices
```

Launch the interactive terminal UI:

```bash
boxtune
```

Or run headless CLI workflows:

```bash
# Audit hardware, apps, and bottlenecks
boxtune diagnose

# Preview a balanced optimization pass without modifying the device
boxtune optimize --profile balanced --compile ru.kinopoisk.tv --dry-run

# Apply optimizations and AOT-compile a streaming app
boxtune optimize --profile balanced --compile ru.kinopoisk.tv --compile com.google.android.webview

# Apply with persistent Magisk boot script (rooted devices)
boxtune optimize --profile aggressive --compile ru.kinopoisk.tv --persist

# Measure frame percentiles and memory footprint
boxtune bench ru.kinopoisk.tv

# Revert all reversible changes
boxtune restore
```

## CLI Reference

Global options:

- `-s, --serial <SERIAL>` -- Target a specific ADB device when multiple devices are connected.
- `--adb-path <PATH>` -- Explicit path to the `adb` binary.

| Command | Description |
| --- | --- |
| `boxtune` / `boxtune tui` | Launch interactive terminal UI |
| `boxtune devices` | List connected USB and Wi-Fi ADB devices |
| `boxtune connect <IP[:PORT]>` | Connect over Wi-Fi ADB (default port `5555`) |
| `boxtune disconnect [IP[:PORT]]` | Disconnect Wi-Fi ADB session(s) |
| `boxtune reboot` | Reboot the connected TV box |
| `boxtune diagnose [--json]` | Run full hardware, memory, I/O, app, and bottleneck audit |
| `boxtune optimize [--profile safe\|balanced\|aggressive] [--compile <PKG>...] [--persist] [--dry-run]` | Execute optimization profile |
| `boxtune clean [--package <PKG>] [--dry-run]` | Clear caches safely without touching user data or logins |
| `boxtune compile <PKG> [--mode speed\|speed-profile\|everything\|quicken] [--prioritize] [--dry-run]` | AOT-compile an app via ART `dexopt` |
| `boxtune launch <PKG>` | Launch an app on the TV screen |
| `boxtune stop <PKG>` | Force-stop an app |
| `boxtune debloat [--apply \| --restore] [--dry-run]` | List, disable, or re-enable unused non-TV system packages |
| `boxtune bench <PKG> [--reset] [--json]` | Reset or print `gfxinfo` frame percentiles and `meminfo` summary |
| `boxtune restore [--dry-run]` | Restore animations, cached process limit, appops, debloated packages, and remove Magisk script |

## Optimization Profiles

| Action | Scope | `safe` | `balanced` | `aggressive` |
| --- | --- | --- | --- | --- |
| Disable UI animations | ADB | Yes | Yes | Yes |
| Cap `max_cached_processes` (6-8) | ADB | Yes | Yes | Yes |
| Trim application caches | ADB | Yes | Yes | Yes |
| Reversible non-TV debloat | ADB | No | Yes | Yes |
| Restrict idle 3rd-party background apps | ADB | No | Yes | Yes |
| eMMC I/O scheduler (`noop`/`none`) | Root | Yes | Yes | Yes |
| VM / ZRAM tuning | Root | Yes | Yes | Yes |
| CPU governor responsiveness tuning | Root | No | Yes | Yes |
| Magisk boot persistence (`99_boxtune.sh`) | Root | No | No | Yes |

## Interactive TUI Controls

| Key | Context | Action |
| --- | --- | --- |
| `1`-`5`, `Tab`, `Left`/`Right` | Global | Switch between Dashboard, Optimize, Apps/AOT, Monitor, and Log tabs |
| `r` | Global | Refresh telemetry and diagnostics |
| `q`, `Esc` | Global | Quit |
| `Up`/`Down`, `j`/`k` | Optimize / Apps | Move selection cursor |
| `Space` | Optimize | Toggle selected optimization |
| `Enter` | Optimize | Apply all checked optimizations |
| `c` | Apps/AOT | AOT-compile selected app (`speed`) |
| `x` | Apps/AOT | Clear cache for selected app (preserves login) |
| `b` | Apps/AOT | Toggle background restriction (`appops`) |
| `w` | Apps/AOT | Whitelist app from Doze and set standby bucket `active` |
| `l` | Apps/AOT | Launch selected app on the TV |
| `f` | Apps/AOT | Force-stop selected app |
| `Shift+R` | Log & Rollback | Restore all default settings |

## Safety and Rollback

- `boxtune` never runs `pm clear` and never deletes `shared_prefs` or `databases`. Logins, profiles, and app settings remain intact.
- Debloat uses `pm disable-user --user 0` instead of uninstalling system partitions. Every package disabled by `boxtune` can be re-enabled with `boxtune debloat --restore` or `boxtune restore`.
- Kernel sysfs changes (`scheduler`, `cpufreq`, `vm.*`) are volatile until `--persist` is explicitly requested. Removing `/data/adb/service.d/99_boxtune.sh` (done automatically by `boxtune restore`) and rebooting restores stock kernel defaults.
- Every mutating CLI command and the Optimize tab in `boxtune-gui` support dry-run preview before execution.

## License

MIT License. See [LICENSE](LICENSE).
