use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

use boxtune::optimizer::OptimizeProfile;

#[derive(Debug, Parser)]
#[command(
    name = "boxtune",
    version,
    about = "Diagnose, clean, AOT-compile, and tune Android TV boxes over ADB",
    long_about = "boxtune inspects Android TV boxes over USB or Wi-Fi ADB, detects real CPU/RAM/eMMC/ART bottlenecks, applies reversible optimizations, and benchmarks frame rendering."
)]
pub struct Cli {
    /// Target ADB device serial (required only when multiple devices are connected)
    #[arg(short, long, global = true)]
    pub serial: Option<String>,

    /// Explicit path to the adb executable
    #[arg(long, global = true)]
    pub adb_path: Option<PathBuf>,

    /// Subcommand to run (omit to launch the interactive TUI)
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ProfileArg {
    Safe,
    Balanced,
    Aggressive,
}

impl From<ProfileArg> for OptimizeProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Safe => OptimizeProfile::Safe,
            ProfileArg::Balanced => OptimizeProfile::Balanced,
            ProfileArg::Aggressive => OptimizeProfile::Aggressive,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Launch interactive terminal UI (default when no subcommand is passed)
    Tui,

    /// List connected ADB devices (USB and Wi-Fi)
    Devices,

    /// Connect to an Android TV box over Wi-Fi ADB (defaults to port 5555)
    Connect {
        /// IP address or host:port (for example 192.168.0.42 or 192.168.0.42:5555)
        address: String,
    },

    /// Disconnect Wi-Fi ADB device(s)
    Disconnect {
        /// Optional host:port (omit to disconnect all Wi-Fi ADB sessions)
        address: Option<String>,
    },

    /// Reboot the connected TV box
    Reboot,

    /// Inspect hardware, RAM/ZRAM, eMMC I/O, CPU governor, media apps, and bottlenecks
    Diagnose {
        /// Output full diagnostic report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Apply an optimization profile (supports --dry-run to preview actions)
    Optimize {
        /// Optimization preset: safe, balanced, or aggressive
        #[arg(long, value_enum, default_value_t = ProfileArg::Balanced)]
        profile: ProfileArg,

        /// Packages to AOT-compile with `speed` mode and prioritize (repeatable)
        #[arg(long = "compile")]
        compile_packages: Vec<String>,

        /// Install a persistent Magisk boot script (/data/adb/service.d/99_boxtune.sh)
        #[arg(long)]
        persist: bool,

        /// Preview planned actions without modifying the TV box
        #[arg(long)]
        dry_run: bool,
    },

    /// Safely clear caches without removing logins or user data
    Clean {
        /// Target a single package (omit to trim caches across the system)
        #[arg(short, long)]
        package: Option<String>,

        /// Preview cleanup commands without deleting files
        #[arg(long)]
        dry_run: bool,
    },

    /// AOT-compile an application to native machine code via ART dexopt
    Compile {
        /// Android package name (for example ru.kinopoisk.tv)
        package: String,

        /// ART compiler filter: speed, speed-profile, everything, quicken
        #[arg(short, long, default_value = "speed")]
        mode: String,

        /// Also whitelist from Doze, set active standby bucket, and allow background ops
        #[arg(long)]
        prioritize: bool,

        /// Preview without executing
        #[arg(long)]
        dry_run: bool,
    },

    /// Launch an installed app on the TV screen
    Launch {
        /// Android package name
        package: String,
    },

    /// Force-stop an installed app
    Stop {
        /// Android package name
        package: String,
    },

    /// Inspect, disable, or restore unused non-TV system packages
    Debloat {
        /// Disable detected non-TV system packages reversibly (pm disable-user)
        #[arg(long)]
        apply: bool,

        /// Re-enable previously disabled non-TV system packages
        #[arg(long)]
        restore: bool,

        /// Preview actions without modifying packages
        #[arg(long)]
        dry_run: bool,
    },

    /// Measure gfxinfo frame percentiles (p50/p90/p95/p99) and memory usage for a package
    Bench {
        /// Android package name
        package: String,

        /// Reset gfxinfo counters before or instead of reading
        #[arg(long)]
        reset: bool,

        /// Output benchmark metrics as JSON
        #[arg(long)]
        json: bool,
    },

    /// Restore default animations, cached process cap, background appops, debloated packages, and remove boot script
    Restore {
        /// Preview rollback actions without executing
        #[arg(long)]
        dry_run: bool,
    },
}
