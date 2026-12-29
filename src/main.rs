mod cli;
mod tui;

use anyhow::Result;
use clap::Parser;

use boxtune::adb::AdbClient;
use boxtune::diagnostics::{
    collect_bloat_packages, collect_device_snapshot, collect_gfx_benchmark, run_diagnostics,
};
use boxtune::models::{ActionResult, DiagnosticReport};
use boxtune::optimizer::{
    apply_safe_debloat, clean_caches, compile_package, execute_plan, force_stop_package,
    launch_package, prioritize_package, reset_gfxinfo, restore_all_defaults, restore_safe_debloat,
    OptimizePlan, OptimizeProfile,
};

use crate::cli::{Cli, Commands};

fn main() -> Result<()> {
    let cli = Cli::parse();
    let adb = AdbClient::discover(cli.adb_path, cli.serial)?;

    match cli.command {
        None | Some(Commands::Tui) => {
            let bound = adb.resolve_default_device()?;
            tui::run_tui(bound)?;
        }
        Some(Commands::Devices) => {
            let devices = adb.list_devices()?;
            if devices.is_empty() {
                println!("No ADB devices found.");
            } else {
                println!(
                    "{:<24} {:<13} {:<6} {:<20}",
                    "SERIAL", "STATE", "LINK", "MODEL"
                );
                for d in devices {
                    println!(
                        "{:<24} {:<13} {:<6} {:<20}",
                        d.serial,
                        d.state,
                        d.transport,
                        d.model.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        Some(Commands::Connect { address }) => {
            let msg = adb.connect(&address)?;
            println!("{msg}");
        }
        Some(Commands::Disconnect { address }) => {
            let msg = adb.disconnect(address.as_deref())?;
            println!("{msg}");
        }
        Some(Commands::Reboot) => {
            let bound = adb.resolve_default_device()?;
            let msg = bound.reboot()?;
            println!("{msg}");
        }
        Some(Commands::Diagnose { json }) => {
            let bound = adb.resolve_default_device()?;
            let report = run_diagnostics(&bound)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_diagnostic_report(&report);
            }
        }
        Some(Commands::Optimize {
            profile,
            compile_packages,
            persist,
            dry_run,
        }) => {
            let bound = adb.resolve_default_device()?;
            let device = collect_device_snapshot(&bound)?;
            let mut plan = OptimizePlan::from_profile(
                OptimizeProfile::from(profile),
                device.root.is_available(),
                dry_run,
            );
            plan.aot_compile_packages = compile_packages;
            if persist {
                plan.persist_magisk_boot = true;
            }
            println!(
                "Target: {} ({}, Android {}, {})",
                device.model,
                device.serial,
                device.android_version,
                device.root.label()
            );
            let results = execute_plan(&bound, &device, &plan);
            print_action_results(&results);
        }
        Some(Commands::Clean { package, dry_run }) => {
            let bound = adb.resolve_default_device()?;
            let root = bound.detect_root();
            let res = clean_caches(&bound, root, package.as_deref(), dry_run);
            print_action_results(&[res]);
        }
        Some(Commands::Compile {
            package,
            mode,
            prioritize,
            dry_run,
        }) => {
            let bound = adb.resolve_default_device()?;
            let mut results = vec![compile_package(&bound, &package, &mode, dry_run)];
            if prioritize {
                results.push(prioritize_package(&bound, &package, dry_run));
            }
            print_action_results(&results);
        }
        Some(Commands::Launch { package }) => {
            let bound = adb.resolve_default_device()?;
            let res = launch_package(&bound, &package, false);
            print_action_results(&[res]);
        }
        Some(Commands::Stop { package }) => {
            let bound = adb.resolve_default_device()?;
            let res = force_stop_package(&bound, &package, false);
            print_action_results(&[res]);
        }
        Some(Commands::Debloat {
            apply,
            restore,
            dry_run,
        }) => {
            let bound = adb.resolve_default_device()?;
            if apply {
                let res = apply_safe_debloat(&bound, dry_run);
                print_action_results(&[res]);
            } else if restore {
                let res = restore_safe_debloat(&bound, dry_run);
                print_action_results(&[res]);
            } else {
                let pkgs = collect_bloat_packages(&bound);
                if pkgs.is_empty() {
                    println!("No known non-TV bloat packages present on this device.");
                } else {
                    println!("{:<10} {:<48} DESCRIPTION", "STATE", "PACKAGE");
                    for b in pkgs {
                        let st = if b.enabled { "enabled" } else { "disabled" };
                        println!("{:<10} {:<48} {}", st, b.package, b.description);
                    }
                    println!(
                        "\nUse `boxtune debloat --apply` to disable or `boxtune debloat --restore` to re-enable."
                    );
                }
            }
        }
        Some(Commands::Bench {
            package,
            reset,
            json,
        }) => {
            let bound = adb.resolve_default_device()?;
            if reset {
                let res = reset_gfxinfo(&bound, &package);
                print_action_results(&[res]);
                return Ok(());
            }
            let stats = collect_gfx_benchmark(&bound, &package)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                println!("Benchmark for {}", stats.package);
                println!("  Frames rendered:     {}", stats.total_frames);
                println!(
                    "  Janky frames:        {} ({:.2}%)",
                    stats.janky_frames, stats.janky_pct
                );
                println!(
                    "  Frame percentiles:   p50={}ms  p90={}ms  p95={}ms  p99={}ms",
                    stats.p50_ms, stats.p90_ms, stats.p95_ms, stats.p99_ms
                );
                println!(
                    "  Stall counters:      slow_ui={}  slow_draw={}  bitmap={}  missed_vsync={}",
                    stats.slow_ui_thread,
                    stats.slow_draw_commands,
                    stats.slow_bitmap_uploads,
                    stats.missed_vsync
                );
                if let Some(pss) = stats.total_pss_mb {
                    println!("  Total PSS memory:    {pss:.1} MB");
                }
                if let Some(views) = stats.views {
                    println!("  Active View count:   {views}");
                }
            }
        }
        Some(Commands::Restore { dry_run }) => {
            let bound = adb.resolve_default_device()?;
            let device = collect_device_snapshot(&bound)?;
            let results = restore_all_defaults(&bound, &device, dry_run)?;
            print_action_results(&results);
        }
    }

    Ok(())
}

fn print_diagnostic_report(report: &DiagnosticReport) {
    let d = &report.device;
    println!("=== Device ===");
    println!(
        "Model:      {} (serial: {}, {})",
        d.model,
        d.serial,
        d.root.label()
    );
    println!(
        "OS / SoC:   Android {} (API {}), {}, ABI {}, kernel {}",
        d.android_version, d.sdk_int, d.hardware, d.abi, d.kernel
    );
    if let Some(m) = &d.magisk_version {
        println!("Magisk:     {m}");
    }
    println!(
        "Active:     launcher={} | foreground={} | ime={}",
        d.active_launcher.as_deref().unwrap_or("n/a"),
        d.foreground_app.as_deref().unwrap_or("n/a"),
        d.active_ime.as_deref().unwrap_or("n/a")
    );
    println!(
        "Memory:     {} MB used / {} MB total ({} MB available) | ZRAM: {} / {} MB ({})",
        d.memory.used_mb,
        d.memory.total_mb,
        d.memory.available_mb,
        d.memory.swap_used_mb,
        d.memory.swap_total_mb,
        d.memory.zram_comp_algorithm.as_deref().unwrap_or("none")
    );
    println!(
        "Storage:    {} used / {} ({}%) | block={} sched={} read_ahead={}KB",
        d.storage.data_used,
        d.storage.data_total,
        d.storage.data_use_pct,
        d.storage.block_device.as_deref().unwrap_or("n/a"),
        d.storage.io_scheduler.as_deref().unwrap_or("n/a"),
        d.storage
            .read_ahead_kb
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".into())
    );
    println!(
        "CPU:        governor={} freq={}/{} MHz temp={} load={}",
        d.cpu.governor.as_deref().unwrap_or("n/a"),
        d.cpu
            .cur_freq_mhz
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into()),
        d.cpu
            .max_freq_mhz
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into()),
        d.cpu
            .temp_c
            .map(|t| format!("{t:.1}C"))
            .unwrap_or_else(|| "n/a".into()),
        d.cpu.load_avg.as_deref().unwrap_or("n/a")
    );
    println!(
        "UI / Net:   {} ({} dpi) | cached_cap={} | Wi-Fi={} Mbps",
        d.ui.display_size.as_deref().unwrap_or("n/a"),
        d.ui.display_density.as_deref().unwrap_or("n/a"),
        d.ui.max_cached_processes
            .map(|v| v.to_string())
            .unwrap_or_else(|| "default(32)".into()),
        d.wifi_link_mbps
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".into())
    );

    println!(
        "\n=== Detected Bottlenecks ({}) ===",
        report.bottlenecks.len()
    );
    if report.bottlenecks.is_empty() {
        println!("  None. System looks well-tuned.");
    } else {
        for b in &report.bottlenecks {
            let scope = if b.requires_root { "root" } else { "adb" };
            println!("  [{}][{}] {}", b.severity.tag(), scope, b.title);
            println!("      Cause: {}", b.detail);
            println!("      Fix:   {}", b.recommendation);
        }
    }

    if !report.media_apps.is_empty() {
        println!("\n=== Media & Core Apps ===");
        println!(
            "  {:<34} {:<15} {:<10} {:<12}",
            "PACKAGE", "DEXOPT", "CACHE", "BACKGROUND"
        );
        for a in &report.media_apps {
            let cache = a
                .cache_kb
                .map(|kb| format!("{:.1} MB", kb as f64 / 1024.0))
                .unwrap_or_else(|| "n/a".into());
            let bg = if a.background_restricted {
                "restricted"
            } else {
                "allowed"
            };
            println!(
                "  {:<34} {:<15} {:<10} {:<12}",
                a.package, a.dexopt_status, cache, bg
            );
        }
    }

    if !report.top_processes.is_empty() {
        println!("\n=== Top Memory Consumers (PSS) ===");
        for p in report.top_processes.iter().take(8) {
            println!("  {:>6.1} MB  (pid {:<5})  {}", p.pss_mb, p.pid, p.name);
        }
    }
}

fn print_action_results(results: &[ActionResult]) {
    for r in results {
        let tag = if r.dry_run {
            "DRY-RUN"
        } else if r.skipped {
            "SKIPPED"
        } else if r.ok {
            "OK"
        } else {
            "FAILED"
        };
        println!("[{tag:<7}] {}: {}", r.step, r.detail);
    }
}
