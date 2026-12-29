use std::collections::HashSet;

use anyhow::Result;

use crate::adb::AdbClient;
use crate::models::{
    AppInfo, BloatPackage, Bottleneck, CpuStats, DeviceSnapshot, DiagnosticReport, GfxStats,
    MemoryStats, ProcessEntry, RootAccess, Severity, StorageStats, UiSettings,
};

pub const KNOWN_MEDIA_APPS: &[&str] = &[
    "ru.kinopoisk.tv",
    "com.google.android.youtube.tv",
    "com.liskovsoft.smarttubetv.beta",
    "com.teamsmart.videomanager.tv",
    "ru.ivi.client",
    "ru.rt.video.app.tv",
    "ru.mts.mtstv",
    "ru.more.play",
    "ru.okko.tv",
    "ru.start.androidmobile",
    "limehd.ru.ctvshka",
    "mobi.zona",
    "top.rootu.prisma",
    "com.netflix.ninja",
    "com.amazon.amazonvideo.livingroom",
    "org.xbmc.kodi",
    "org.videolan.vlc",
    "com.plexapp.android",
    "org.jellyfin.androidtv",
    "com.stremio.one",
    "com.google.android.webview",
    "com.google.android.tvlauncher",
];

pub const SAFE_TV_BLOAT_PACKAGES: &[(&str, &str)] = &[
    (
        "com.android.providers.calendar",
        "Calendar storage provider",
    ),
    (
        "com.android.providers.contacts",
        "Contacts storage provider",
    ),
    (
        "com.google.android.syncadapters.calendar",
        "Google Calendar sync",
    ),
    (
        "com.google.android.syncadapters.contacts",
        "Google Contacts sync",
    ),
    ("com.android.wallpaperbackup", "Wallpaper backup service"),
    ("com.android.wallpapercropper", "Wallpaper cropper service"),
    ("com.android.printspooler", "Print spooler service"),
    ("com.android.bips", "Built-in print service"),
    ("com.android.dreams.basic", "Basic daydream screensaver"),
    ("com.android.dreams.phototable", "Photo table screensaver"),
    (
        "com.google.android.backdrop",
        "Ambient backdrop screensaver",
    ),
    ("com.google.android.feedback", "Google feedback reporter"),
    ("com.google.android.partnersetup", "Google partner setup"),
    (
        "com.google.android.tvrecommendations",
        "Home recommendations service",
    ),
    (
        "com.google.android.leanbacklauncher.recommendations",
        "Leanback recommendations",
    ),
    ("com.android.egg", "Android Easter egg"),
];

pub fn collect_device_snapshot(adb: &AdbClient) -> Result<DeviceSnapshot> {
    let root = adb.detect_root();
    let serial = adb.serial().unwrap_or("unknown").to_string();

    let probe = r#"
echo "@MODEL=$(getprop ro.product.model)"
echo "@MFR=$(getprop ro.product.manufacturer)"
echo "@REL=$(getprop ro.build.version.release)"
echo "@SDK=$(getprop ro.build.version.sdk)"
echo "@HW=$(getprop ro.hardware)"
echo "@PLAT=$(getprop ro.board.platform)"
echo "@ABI=$(getprop ro.product.cpu.abi)"
echo "@KERN=$(uname -r)"
echo "@MAGISK=$(magisk -v 2>/dev/null || true)"
echo "@LAUNCHER=$(cmd package resolve-activity --brief -c android.intent.category.HOME -a android.intent.action.MAIN 2>/dev/null | tail -n 1)"
echo "@IME=$(settings get secure default_input_method 2>/dev/null)"
echo "@FGAPP=$(dumpsys activity activities 2>/dev/null | grep -m 1 -E 'mResumedActivity|topResumedActivity' || true)"
echo "@WMSIZE=$(wm size 2>/dev/null | tail -n 1)"
echo "@WMDENS=$(wm density 2>/dev/null | tail -n 1)"
echo "@ANIM_W=$(settings get global window_animation_scale 2>/dev/null)"
echo "@ANIM_T=$(settings get global transition_animation_scale 2>/dev/null)"
echo "@ANIM_A=$(settings get global animator_duration_scale 2>/dev/null)"
echo "@AM_CONST=$(settings get global activity_manager_constants 2>/dev/null)"
echo "@LOADAVG=$(cat /proc/loadavg 2>/dev/null)"
echo "@GOV=$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null)"
echo "@CURFREQ=$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq 2>/dev/null)"
echo "@MAXFREQ=$(cat /sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq 2>/dev/null)"
echo "@TEMP=$(cat /sys/class/thermal/thermal_zone0/temp 2>/dev/null)"
echo "@GO_HI=$(cat /sys/devices/system/cpu/cpufreq/interactive/go_hispeed_load 2>/dev/null)"
echo "@T_LOADS=$(cat /sys/devices/system/cpu/cpufreq/interactive/target_loads 2>/dev/null)"
echo "@IO_BUSY=$(cat /sys/devices/system/cpu/cpufreq/interactive/io_is_busy 2>/dev/null)"
echo "@ZRAM_ALG=$(cat /sys/block/zram0/comp_algorithm 2>/dev/null)"
echo "@SWAPPINESS=$(cat /proc/sys/vm/swappiness 2>/dev/null)"
echo "@VFS_PRESS=$(cat /proc/sys/vm/vfs_cache_pressure 2>/dev/null)"
echo "@DIRTY_R=$(cat /proc/sys/vm/dirty_ratio 2>/dev/null)"
echo "@DIRTY_BG=$(cat /proc/sys/vm/dirty_background_ratio 2>/dev/null)"
BLK=""
for b in mmcblk0 mmcblk1 mmcblk2 sda; do
  if [ -f "/sys/block/$b/queue/scheduler" ]; then BLK="$b"; break; fi
done
echo "@BLK=$BLK"
if [ -n "$BLK" ]; then
  echo "@SCHED=$(cat /sys/block/$BLK/queue/scheduler 2>/dev/null)"
  echo "@RA=$(cat /sys/block/$BLK/queue/read_ahead_kb 2>/dev/null)"
  echo "@IOSTATS=$(cat /sys/block/$BLK/queue/iostats 2>/dev/null)"
fi
echo "@MEM_BEGIN"
cat /proc/meminfo 2>/dev/null | head -n 20
echo "@MEM_END"
echo "@DF_BEGIN"
df -h /data 2>/dev/null | tail -n 1
echo "@DF_END"
echo "@WIFI_BEGIN"
dumpsys wifi 2>/dev/null | grep -m 1 "mWifiInfo " || true
echo "@WIFI_END"
"#;

    let out = adb.shell(probe)?;
    Ok(parse_device_snapshot(&serial, root, &out))
}

pub fn run_diagnostics(adb: &AdbClient) -> Result<DiagnosticReport> {
    let device = collect_device_snapshot(adb)?;
    let top_processes = collect_top_processes(adb, 15);
    let media_apps =
        collect_installed_apps(adb, device.root, device.active_launcher.as_deref(), true);
    let bloat_packages = collect_bloat_packages(adb);
    let bottlenecks = analyze_bottlenecks(&device, &media_apps, &bloat_packages);

    Ok(DiagnosticReport {
        device,
        bottlenecks,
        top_processes,
        media_apps,
        bloat_packages,
    })
}

pub fn collect_top_processes(adb: &AdbClient, limit: usize) -> Vec<ProcessEntry> {
    let out = adb.shell_lenient("dumpsys meminfo 2>/dev/null | grep -A 40 'Total PSS by process:'");
    parse_top_processes(&out, limit)
}

pub fn collect_bloat_packages(adb: &AdbClient) -> Vec<BloatPackage> {
    let enabled_out = adb.shell_lenient("pm list packages -e");
    let disabled_out = adb.shell_lenient("pm list packages -d");

    let enabled_set: HashSet<&str> = enabled_out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .collect();
    let disabled_set: HashSet<&str> = disabled_out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .collect();

    let mut list = Vec::new();
    for (pkg, desc) in SAFE_TV_BLOAT_PACKAGES {
        if enabled_set.contains(pkg) {
            list.push(BloatPackage {
                package: (*pkg).to_string(),
                description: (*desc).to_string(),
                enabled: true,
            });
        } else if disabled_set.contains(pkg) {
            list.push(BloatPackage {
                package: (*pkg).to_string(),
                description: (*desc).to_string(),
                enabled: false,
            });
        }
    }
    list
}

pub fn collect_enabled_bloat(adb: &AdbClient) -> Vec<String> {
    collect_bloat_packages(adb)
        .into_iter()
        .filter(|b| b.enabled)
        .map(|b| b.package)
        .collect()
}

pub fn collect_installed_apps(
    adb: &AdbClient,
    root: RootAccess,
    active_launcher: Option<&str>,
    media_priority_only: bool,
) -> Vec<AppInfo> {
    let third_party_out = adb.shell_lenient("pm list packages -3 -e");
    let mut pkgs: Vec<String> = third_party_out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(|s| s.to_string())
        .collect();

    let enabled_all = adb.shell_lenient("pm list packages -e");
    let enabled_set: HashSet<&str> = enabled_all
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .collect();

    let mut core_pkgs: Vec<&str> = vec!["com.google.android.webview"];
    if let Some(launcher) = active_launcher {
        core_pkgs.push(launcher);
    } else {
        core_pkgs.push("com.google.android.tvlauncher");
    }

    for sys_pkg in core_pkgs {
        if enabled_set.contains(sys_pkg) && !pkgs.iter().any(|p| p == sys_pkg) {
            pkgs.push(sys_pkg.to_string());
        }
    }

    let mut media_set: HashSet<&str> = KNOWN_MEDIA_APPS.iter().copied().collect();
    if let Some(launcher) = active_launcher {
        media_set.insert(launcher);
    }

    pkgs.sort_by(|a, b| {
        let a_media = media_set.contains(a.as_str());
        let b_media = media_set.contains(b.as_str());
        b_media.cmp(&a_media).then_with(|| a.cmp(b))
    });

    if media_priority_only {
        pkgs.retain(|p| media_set.contains(p.as_str()));
    }

    let whitelist_out = adb.shell_lenient("dumpsys deviceidle whitelist 2>/dev/null");
    let whitelisted: HashSet<String> = whitelist_out
        .lines()
        .filter_map(|l| l.split(',').nth(1))
        .map(|s| s.trim().to_string())
        .collect();

    let mut result = Vec::with_capacity(pkgs.len());
    if pkgs.is_empty() {
        return result;
    }

    let mut script = String::new();
    for pkg in &pkgs {
        script.push_str(&format!(
            "echo \"@APP:{pkg}\"\n\
             dumpsys package {pkg} 2>/dev/null | grep -m 1 'status=' || true\n\
             cmd appops get {pkg} RUN_ANY_IN_BACKGROUND 2>/dev/null | grep -m 1 'RUN_ANY_IN_BACKGROUND' || true\n"
        ));
        if root.is_available() {
            script.push_str(&format!(
                "du -sk /data/data/{pkg}/cache /data/data/{pkg}/code_cache /sdcard/Android/data/{pkg}/cache 2>/dev/null | awk '{{s+=$1}} END {{print \"@CACHE:\" s+0}}'\n"
            ));
        } else {
            script.push_str(&format!(
                "du -sk /sdcard/Android/data/{pkg}/cache 2>/dev/null | awk '{{s+=$1}} END {{print \"@CACHE:\" s+0}}'\n"
            ));
        }
    }

    let batch_out = if root.is_available() {
        adb.root_shell(root, &script)
            .unwrap_or_else(|_| adb.shell_lenient(&script))
    } else {
        adb.shell_lenient(&script)
    };

    let mut current_pkg: Option<String> = None;
    let mut dexopt = String::from("unknown");
    let mut restricted = false;
    let mut cache_kb: Option<u64> = None;

    let flush = |pkg: String,
                 dexopt: &mut String,
                 restricted: &mut bool,
                 cache_kb: &mut Option<u64>,
                 out: &mut Vec<AppInfo>| {
        let is_media_app = media_set.contains(pkg.as_str());
        let doze_whitelisted = whitelisted.contains(&pkg);
        out.push(AppInfo {
            package: pkg,
            is_media_app,
            dexopt_status: std::mem::replace(dexopt, "unknown".to_string()),
            cache_kb: cache_kb.take(),
            background_restricted: *restricted,
            doze_whitelisted,
        });
        *restricted = false;
    };

    for line in batch_out.lines() {
        let trimmed = line.trim();
        if let Some(pkg) = trimmed.strip_prefix("@APP:") {
            if let Some(prev) = current_pkg.take() {
                flush(
                    prev,
                    &mut dexopt,
                    &mut restricted,
                    &mut cache_kb,
                    &mut result,
                );
            }
            current_pkg = Some(pkg.to_string());
        } else if let Some(val) = trimmed.strip_prefix("@CACHE:") {
            cache_kb = val.trim().parse::<u64>().ok();
        } else if trimmed.contains("status=") {
            if let Some(parsed) = extract_bracket_value(trimmed, "status=") {
                dexopt = parsed;
            }
        } else if trimmed.contains("RUN_ANY_IN_BACKGROUND") && trimmed.contains("ignore") {
            restricted = true;
        }
    }

    if let Some(last) = current_pkg.take() {
        flush(
            last,
            &mut dexopt,
            &mut restricted,
            &mut cache_kb,
            &mut result,
        );
    }

    result
}

pub fn collect_gfx_benchmark(adb: &AdbClient, package: &str) -> Result<GfxStats> {
    let gfx_out = adb.shell_lenient(&format!(
        "dumpsys gfxinfo {package} 2>/dev/null | head -n 30"
    ));
    let mem_out = adb.shell_lenient(&format!(
        "dumpsys meminfo {package} 2>/dev/null | grep -E 'TOTAL:|Views:' | head -n 6"
    ));

    Ok(parse_gfx_and_mem(package, &gfx_out, &mem_out))
}

pub fn analyze_bottlenecks(
    device: &DeviceSnapshot,
    media_apps: &[AppInfo],
    bloat_packages: &[BloatPackage],
) -> Vec<Bottleneck> {
    let mut issues = Vec::new();

    // 1. Uncompiled media apps
    let uncompiled: Vec<&str> = media_apps
        .iter()
        .filter(|a| a.is_media_app && a.dexopt_status != "speed" && a.dexopt_status != "everything")
        .map(|a| a.package.as_str())
        .collect();
    if !uncompiled.is_empty() {
        issues.push(Bottleneck {
            id: "aot_uncompiled".to_string(),
            severity: Severity::High,
            requires_root: false,
            title: format!(
                "{} media/core app(s) not fully AOT-compiled",
                uncompiled.len()
            ),
            detail: format!("Not using speed AOT: {}", uncompiled.join(", ")),
            recommendation:
                "Run `boxtune compile <pkg>` or `boxtune optimize` to compile to native code (`speed`)."
                    .to_string(),
        });
    }

    // 2. Large app caches
    let total_cache_mb: u64 = media_apps.iter().filter_map(|a| a.cache_kb).sum::<u64>() / 1024;
    if total_cache_mb >= 64 {
        issues.push(Bottleneck {
            id: "cache_bloat".to_string(),
            severity: Severity::Warn,
            requires_root: false,
            title: format!("{total_cache_mb} MB accumulated in app caches"),
            detail: "Large caches fragment slow eMMC storage and trigger long fsync/I/O stalls."
                .to_string(),
            recommendation: "Run `boxtune clean` to clear caches without losing logins."
                .to_string(),
        });
    }

    // 3. eMMC I/O scheduler
    if let Some(sched) = &device.storage.io_scheduler {
        if sched == "cfq" || sched == "bfq" {
            issues.push(Bottleneck {
                id: "io_scheduler".to_string(),
                severity: Severity::High,
                requires_root: true,
                title: format!("High-latency eMMC I/O scheduler (`{sched}`)"),
                detail:
                    "Rotational/fair-queueing schedulers add fsync stalls on budget eMMC flash."
                        .to_string(),
                recommendation:
                    "Switch scheduler to `noop`, `none`, or `mq-deadline` with `iostats=0`."
                        .to_string(),
            });
        }
    }

    // 4. Sluggish CPU interactive governor
    if device.cpu.governor.as_deref() == Some("interactive") {
        let hi = device.cpu.go_hispeed_load.unwrap_or(0);
        let io_busy = device.cpu.io_is_busy.unwrap_or(1);
        if hi >= 85 || io_busy == 0 {
            issues.push(Bottleneck {
                id: "cpu_governor".to_string(),
                severity: Severity::Warn,
                requires_root: true,
                title: "Conservative phone-battery CPU governor settings".to_string(),
                detail: format!(
                    "interactive governor has go_hispeed_load={hi}, io_is_busy={io_busy}."
                ),
                recommendation:
                    "Lower go_hispeed_load to 60, target_loads to 65, and set io_is_busy=1."
                        .to_string(),
            });
        }
    }

    // 5. Memory & ZRAM tuning on <= 2GB boxes
    if device.memory.total_mb > 0 && device.memory.total_mb <= 2300 {
        if device.memory.swap_total_mb > 256 && device.memory.swappiness.unwrap_or(100) < 85 {
            issues.push(Bottleneck {
                id: "zram_swappiness".to_string(),
                severity: Severity::Warn,
                requires_root: true,
                title: format!(
                    "Low swappiness ({}) with {} MB ZRAM on {} MB RAM box",
                    device.memory.swappiness.unwrap_or(60),
                    device.memory.swap_total_mb,
                    device.memory.total_mb
                ),
                detail: "Idle background pages stay uncompressed instead of freeing page cache for native app code.".to_string(),
                recommendation: "Set vm.swappiness=100, vfs_cache_pressure=60, dirty_ratio=10."
                    .to_string(),
            });
        }

        if device.ui.max_cached_processes.unwrap_or(32) > 12 {
            issues.push(Bottleneck {
                id: "cached_procs".to_string(),
                severity: Severity::Warn,
                requires_root: false,
                title: format!(
                    "High cached process limit ({})",
                    device.ui.max_cached_processes.unwrap_or(32)
                ),
                detail: "Android keeps up to 32 idle apps resident, causing memory pressure and long GC pauses on 2 GB RAM.".to_string(),
                recommendation: "Cap `max_cached_processes=8` via `activity_manager_constants`."
                    .to_string(),
            });
        }
    }

    // 6. UI animations still active (unset/null defaults to 1.0 on stock Android)
    let anims_enabled = [
        device.ui.window_animation_scale,
        device.ui.transition_animation_scale,
        device.ui.animator_duration_scale,
    ]
    .into_iter()
    .any(|v| v.unwrap_or(1.0) > 0.01);
    if anims_enabled {
        issues.push(Bottleneck {
            id: "ui_animations".to_string(),
            severity: Severity::Info,
            requires_root: false,
            title: "System UI animations are enabled".to_string(),
            detail:
                "Animations add extra GPU/Skia composition frames on low-end Mali/Adreno TV GPUs."
                    .to_string(),
            recommendation: "Set window/transition/animator scales to 0.".to_string(),
        });
    }

    // 7. Unused system bloat
    let enabled_bloat: Vec<&str> = bloat_packages
        .iter()
        .filter(|b| b.enabled)
        .map(|b| b.package.as_str())
        .collect();
    if !enabled_bloat.is_empty() {
        issues.push(Bottleneck {
            id: "system_bloat".to_string(),
            severity: Severity::Info,
            requires_root: false,
            title: format!(
                "{} unused non-TV system package(s) enabled",
                enabled_bloat.len()
            ),
            detail: enabled_bloat.join(", "),
            recommendation: "Run `boxtune debloat --apply` to disable them reversibly.".to_string(),
        });
    }

    // 8. Thermal warning
    if let Some(temp) = device.cpu.temp_c {
        if temp >= 78.0 {
            issues.push(Bottleneck {
                id: "thermal".to_string(),
                severity: Severity::High,
                requires_root: false,
                title: format!("Elevated SoC temperature ({temp:.1} C)"),
                detail: "Thermal throttling can cut CPU/GPU clocks sharply on passive TV boxes."
                    .to_string(),
                recommendation:
                    "Improve ventilation around the box or place it on a raised surface."
                        .to_string(),
            });
        }
    }

    issues.sort_by_key(|a| std::cmp::Reverse(a.severity));
    issues
}

pub fn parse_device_snapshot(serial: &str, root: RootAccess, raw: &str) -> DeviceSnapshot {
    let mut model = String::new();
    let mut manufacturer = String::new();
    let mut android_version = String::from("unknown");
    let mut sdk_int = 0u32;
    let mut hardware = String::from("unknown");
    let mut platform = String::from("unknown");
    let mut abi = String::from("unknown");
    let mut kernel = String::from("unknown");
    let mut magisk_version = None;
    let mut active_launcher = None;
    let mut active_ime = None;
    let mut foreground_app = None;

    let mut memory = MemoryStats::default();
    let mut storage = StorageStats::default();
    let mut cpu = CpuStats::default();
    let mut ui = UiSettings::default();
    let mut wifi_link_mbps = None;
    let mut wifi_rssi = None;

    let mut section = "";

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == "@MEM_BEGIN" {
            section = "mem";
            continue;
        } else if trimmed == "@MEM_END" || trimmed == "@DF_END" || trimmed == "@WIFI_END" {
            section = "";
            continue;
        } else if trimmed == "@DF_BEGIN" {
            section = "df";
            continue;
        } else if trimmed == "@WIFI_BEGIN" {
            section = "wifi";
            continue;
        }

        match section {
            "mem" => {
                if let Some(kb) = parse_meminfo_kb(trimmed, "MemTotal:") {
                    memory.total_mb = kb / 1024;
                } else if let Some(kb) = parse_meminfo_kb(trimmed, "MemFree:") {
                    memory.free_mb = kb / 1024;
                } else if let Some(kb) = parse_meminfo_kb(trimmed, "MemAvailable:") {
                    memory.available_mb = kb / 1024;
                } else if let Some(kb) = parse_meminfo_kb(trimmed, "SwapTotal:") {
                    memory.swap_total_mb = kb / 1024;
                } else if let Some(kb) = parse_meminfo_kb(trimmed, "SwapFree:") {
                    let free_mb = kb / 1024;
                    memory.swap_used_mb = memory.swap_total_mb.saturating_sub(free_mb);
                }
            }
            "df" => {
                let parts: Vec<&str> = trimmed.split_whitespace().collect();
                if parts.len() >= 5 {
                    let offset = if parts.len() >= 6 { 1 } else { 0 };
                    storage.data_total = parts[offset].to_string();
                    storage.data_used = parts[offset + 1].to_string();
                    storage.data_avail = parts[offset + 2].to_string();
                    storage.data_use_pct = parts[offset + 3]
                        .trim_end_matches('%')
                        .parse::<u8>()
                        .unwrap_or(0);
                }
            }
            "wifi" => {
                if let Some(pos) = trimmed.find("Link speed: ") {
                    let rest = &trimmed[pos + 12..];
                    wifi_link_mbps = rest
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|s| s.parse::<u32>().ok());
                }
                if let Some(pos) = trimmed.find("RSSI: ") {
                    let rest = &trimmed[pos + 6..];
                    wifi_rssi = rest
                        .split(',')
                        .next()
                        .and_then(|s| s.trim().parse::<i32>().ok());
                }
            }
            _ => {
                if let Some((k, v)) = trimmed.split_once('=') {
                    let val = v.trim();
                    match k {
                        "@MODEL" if !val.is_empty() => model = val.to_string(),
                        "@MFR" if !val.is_empty() => manufacturer = val.to_string(),
                        "@REL" if !val.is_empty() => android_version = val.to_string(),
                        "@SDK" => sdk_int = val.parse().unwrap_or(0),
                        "@HW" if !val.is_empty() => hardware = val.to_string(),
                        "@PLAT" if !val.is_empty() => platform = val.to_string(),
                        "@ABI" if !val.is_empty() => abi = val.to_string(),
                        "@KERN" if !val.is_empty() => kernel = val.to_string(),
                        "@MAGISK" if !val.is_empty() => magisk_version = Some(val.to_string()),
                        "@LAUNCHER" => active_launcher = extract_component_package(val),
                        "@IME" => active_ime = extract_component_package(val),
                        "@FGAPP" => foreground_app = extract_resumed_package(val),
                        "@WMSIZE" if !val.is_empty() => {
                            ui.display_size =
                                Some(val.split(':').next_back().unwrap_or(val).trim().to_string());
                        }
                        "@WMDENS" if !val.is_empty() => {
                            ui.display_density =
                                Some(val.split(':').next_back().unwrap_or(val).trim().to_string());
                        }
                        "@ANIM_W" => ui.window_animation_scale = parse_opt_f32(val),
                        "@ANIM_T" => ui.transition_animation_scale = parse_opt_f32(val),
                        "@ANIM_A" => ui.animator_duration_scale = parse_opt_f32(val),
                        "@AM_CONST" => {
                            for item in val.split(',') {
                                if let Some(n) = item.trim().strip_prefix("max_cached_processes=") {
                                    ui.max_cached_processes = n.parse().ok();
                                }
                            }
                        }
                        "@LOADAVG" if !val.is_empty() => {
                            let first3 =
                                val.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
                            if !first3.is_empty() {
                                cpu.load_avg = Some(first3);
                            }
                        }
                        "@GOV" if !val.is_empty() => cpu.governor = Some(val.to_string()),
                        "@CURFREQ" => {
                            cpu.cur_freq_mhz = val.parse::<u32>().ok().map(|khz| khz / 1000);
                        }
                        "@MAXFREQ" => {
                            cpu.max_freq_mhz = val.parse::<u32>().ok().map(|khz| khz / 1000);
                        }
                        "@TEMP" => {
                            if let Ok(raw_t) = val.parse::<f32>() {
                                cpu.temp_c = Some(if raw_t > 1000.0 {
                                    raw_t / 1000.0
                                } else {
                                    raw_t
                                });
                            }
                        }
                        "@GO_HI" => cpu.go_hispeed_load = val.parse().ok(),
                        "@T_LOADS" if !val.is_empty() => cpu.target_loads = Some(val.to_string()),
                        "@IO_BUSY" => cpu.io_is_busy = val.parse().ok(),
                        "@ZRAM_ALG" if !val.is_empty() => {
                            memory.zram_comp_algorithm =
                                extract_active_bracket(val).or_else(|| Some(val.to_string()));
                        }
                        "@SWAPPINESS" => memory.swappiness = val.parse().ok(),
                        "@VFS_PRESS" => memory.vfs_cache_pressure = val.parse().ok(),
                        "@DIRTY_R" => memory.dirty_ratio = val.parse().ok(),
                        "@DIRTY_BG" => memory.dirty_background_ratio = val.parse().ok(),
                        "@BLK" if !val.is_empty() => storage.block_device = Some(val.to_string()),
                        "@SCHED" if !val.is_empty() => {
                            storage.io_scheduler = extract_active_bracket(val);
                            storage.available_schedulers = val
                                .split_whitespace()
                                .map(|s| s.trim_matches(|c| c == '[' || c == ']').to_string())
                                .collect();
                        }
                        "@RA" => storage.read_ahead_kb = val.parse().ok(),
                        "@IOSTATS" => storage.iostats = val.parse().ok(),
                        _ => {}
                    }
                }
            }
        }
    }

    if model.is_empty() {
        model = if !manufacturer.is_empty() {
            manufacturer
        } else {
            serial.to_string()
        };
    }

    memory.used_mb = memory.total_mb.saturating_sub(memory.available_mb);

    DeviceSnapshot {
        serial: serial.to_string(),
        model,
        android_version,
        sdk_int,
        hardware,
        platform,
        abi,
        kernel,
        root,
        magisk_version,
        active_launcher,
        active_ime,
        foreground_app,
        memory,
        storage,
        cpu,
        ui,
        wifi_link_mbps,
        wifi_rssi,
    }
}

pub fn parse_top_processes(raw: &str, limit: usize) -> Vec<ProcessEntry> {
    let mut entries = Vec::new();
    for line in raw.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("K:") {
            continue;
        }
        let Some((kb_part, rest)) = trimmed.split_once("K:") else {
            continue;
        };
        let kb: u64 = kb_part.trim().replace(',', "").parse().unwrap_or(0);
        if kb == 0 {
            continue;
        }
        let rest = rest.trim();
        let name = rest
            .split_whitespace()
            .next()
            .unwrap_or("unknown")
            .to_string();
        let pid = rest
            .find("pid ")
            .and_then(|idx| {
                rest[idx + 4..]
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
            })
            .unwrap_or(0);

        entries.push(ProcessEntry {
            pid,
            pss_mb: kb as f32 / 1024.0,
            name,
        });
        if entries.len() >= limit {
            break;
        }
    }
    entries
}

pub fn parse_gfx_and_mem(package: &str, gfx_raw: &str, mem_raw: &str) -> GfxStats {
    let mut stats = GfxStats {
        package: package.to_string(),
        ..Default::default()
    };

    for line in gfx_raw.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Total frames rendered:") {
            stats.total_frames = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = t.strip_prefix("Janky frames:") {
            let mut parts = v.split_whitespace();
            if let Some(n) = parts.next() {
                stats.janky_frames = n.parse().unwrap_or(0);
            }
            if let Some(pct) = parts.next() {
                stats.janky_pct = pct
                    .trim_matches(|c| c == '(' || c == ')' || c == '%')
                    .parse()
                    .unwrap_or(0.0);
            }
        } else if let Some(v) = t.strip_prefix("50th percentile:") {
            stats.p50_ms = parse_ms(v);
        } else if let Some(v) = t.strip_prefix("90th percentile:") {
            stats.p90_ms = parse_ms(v);
        } else if let Some(v) = t.strip_prefix("95th percentile:") {
            stats.p95_ms = parse_ms(v);
        } else if let Some(v) = t.strip_prefix("99th percentile:") {
            stats.p99_ms = parse_ms(v);
        } else if let Some(v) = t.strip_prefix("Number Missed Vsync:") {
            stats.missed_vsync = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = t.strip_prefix("Number Slow UI thread:") {
            stats.slow_ui_thread = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = t.strip_prefix("Number Slow bitmap uploads:") {
            stats.slow_bitmap_uploads = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = t.strip_prefix("Number Slow issue draw commands:") {
            stats.slow_draw_commands = v.trim().parse().unwrap_or(0);
        }
    }

    for line in mem_raw.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("TOTAL:") {
            if let Some(kb) = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                stats.total_pss_mb = Some(kb as f32 / 1024.0);
            }
        } else if let Some(v) = t.strip_prefix("Views:") {
            stats.views = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        }
    }

    stats
}

fn extract_component_package(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return None;
    }
    let pkg = trimmed.split('/').next()?.trim();
    if pkg.contains('.') && !pkg.contains(' ') {
        Some(pkg.to_string())
    } else {
        None
    }
}

fn extract_resumed_package(raw: &str) -> Option<String> {
    for tok in raw.split_whitespace() {
        if tok.contains('/') {
            let clean = tok.trim_matches(|c| c == '{' || c == '}');
            if let Some(pkg) = extract_component_package(clean) {
                return Some(pkg);
            }
        }
    }
    None
}

fn parse_ms(raw: &str) -> u32 {
    raw.trim()
        .trim_end_matches("ms")
        .trim()
        .parse()
        .unwrap_or(0)
}

fn parse_opt_f32(raw: &str) -> Option<f32> {
    if raw.is_empty() || raw == "null" {
        None
    } else {
        raw.parse::<f32>().ok()
    }
}

fn parse_meminfo_kb(line: &str, prefix: &str) -> Option<u64> {
    let rest = line.strip_prefix(prefix)?;
    rest.split_whitespace().next()?.parse::<u64>().ok()
}

fn extract_active_bracket(s: &str) -> Option<String> {
    let start = s.find('[')?;
    let end = s[start + 1..].find(']')?;
    Some(s[start + 1..start + 1 + end].to_string())
}

fn extract_bracket_value(line: &str, key: &str) -> Option<String> {
    let idx = line.find(key)?;
    let rest = &line[idx + key.len()..];
    let end = rest
        .find(|c: char| c == ']' || c.is_whitespace())
        .unwrap_or(rest.len());
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_snapshot_and_detects_bottlenecks() {
        let raw = "\
@MODEL=Yumix X96Q
@REL=10
@SDK=29
@HW=sun50iw9p1
@PLAT=cupid
@ABI=armeabi-v7a
@KERN=4.9.170
@MAGISK=24.3:MAGISK
@LAUNCHER=com.google.android.tvlauncher/.MainActivity
@IME=org.liskovsoft.androidtv.rukeyboard/org.liskovsoft.leankeyboard.ime.LeanbackImeService
@FGAPP=mResumedActivity: ActivityRecord{691e584 u0 ru.kinopoisk.tv/.hd.presentation.home.HomeActivity t3036}
@WMSIZE=Physical size: 1280x720
@WMDENS=Physical density: 213
@ANIM_W=null
@ANIM_T=null
@ANIM_A=null
@AM_CONST=null
@LOADAVG=3.02 3.65 3.49 1/1334 9122
@GOV=interactive
@CURFREQ=1344000
@MAXFREQ=1344000
@TEMP=64457
@GO_HI=99
@T_LOADS=90
@IO_BUSY=0
@ZRAM_ALG=lzo [lz4] deflate
@SWAPPINESS=60
@VFS_PRESS=100
@DIRTY_R=20
@DIRTY_BG=5
@BLK=mmcblk0
@SCHED=noop deadline [cfq]
@RA=128
@IOSTATS=1
@MEM_BEGIN
MemTotal:        2024368 kB
MemFree:           62188 kB
MemAvailable:     812156 kB
SwapTotal:       1518272 kB
SwapFree:        1514344 kB
@MEM_END
@DF_BEGIN
/dev/block/by-name/UDISK 11.8G 2.7G 9.0G 23% /data
@DF_END
@WIFI_BEGIN
mWifiInfo SSID: TP-Link, RSSI: -28, Link speed: 65Mbps, Frequency: 2447MHz
@WIFI_END
";
        let snap = parse_device_snapshot("abc123", RootAccess::AdbRoot, raw);
        assert_eq!(snap.model, "Yumix X96Q");
        assert_eq!(
            snap.active_launcher.as_deref(),
            Some("com.google.android.tvlauncher")
        );
        assert_eq!(
            snap.active_ime.as_deref(),
            Some("org.liskovsoft.androidtv.rukeyboard")
        );
        assert_eq!(snap.foreground_app.as_deref(), Some("ru.kinopoisk.tv"));
        assert_eq!(snap.memory.total_mb, 1976);
        assert_eq!(snap.storage.io_scheduler.as_deref(), Some("cfq"));

        let apps = vec![AppInfo {
            package: "ru.kinopoisk.tv".to_string(),
            is_media_app: true,
            dexopt_status: "speed-profile".to_string(),
            cache_kb: Some(170 * 1024),
            background_restricted: false,
            doze_whitelisted: false,
        }];
        let bloat = vec![BloatPackage {
            package: "com.android.providers.calendar".to_string(),
            description: "Calendar storage provider".to_string(),
            enabled: true,
        }];
        let issues = analyze_bottlenecks(&snap, &apps, &bloat);
        let ids: Vec<&str> = issues.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"aot_uncompiled"));
        assert!(ids.contains(&"io_scheduler"));
        assert!(ids.contains(&"cpu_governor"));
        assert!(ids.contains(&"zram_swappiness"));
        assert!(ids.contains(&"cached_procs"));
        assert!(ids.contains(&"cache_bloat"));
        assert!(ids.contains(&"ui_animations"));
        assert!(ids.contains(&"system_bloat"));
    }

    #[test]
    fn parses_gfxinfo_percentiles() {
        let gfx = "\
Total frames rendered: 19171
Janky frames: 6978 (36.40%)
50th percentile: 11ms
90th percentile: 53ms
95th percentile: 85ms
99th percentile: 200ms
Number Missed Vsync: 1219
Number Slow UI thread: 2441
Number Slow bitmap uploads: 88
Number Slow issue draw commands: 1680
";
        let mem = "TOTAL: 226463 TOTAL SWAP (KB): 0\nViews: 13 ViewRootImpl: 2\n";
        let parsed = parse_gfx_and_mem("ru.kinopoisk.tv", gfx, mem);
        assert_eq!(parsed.total_frames, 19171);
        assert_eq!(parsed.p95_ms, 85);
        assert_eq!(parsed.p99_ms, 200);
        assert_eq!(parsed.views, Some(13));
        assert!((parsed.total_pss_mb.unwrap_or(0.0) - 221.15).abs() < 0.1);
    }
}
