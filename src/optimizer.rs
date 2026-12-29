use anyhow::Result;

use crate::adb::AdbClient;
use crate::diagnostics::{collect_enabled_bloat, collect_installed_apps, SAFE_TV_BLOAT_PACKAGES};
use crate::models::{ActionResult, DeviceSnapshot, RootAccess};

pub const MAGISK_SCRIPT_PATH: &str = "/data/adb/service.d/99_boxtune.sh";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimizeProfile {
    Safe,
    Balanced,
    Aggressive,
}

#[derive(Debug, Clone)]
pub struct OptimizePlan {
    pub disable_animations: bool,
    pub cap_cached_processes: bool,
    pub clean_caches: bool,
    pub debloat_system: bool,
    pub restrict_background_apps: bool,
    pub aot_compile_packages: Vec<String>,
    pub tune_io_scheduler: bool,
    pub tune_cpu_governor: bool,
    pub tune_vm_zram: bool,
    pub persist_magisk_boot: bool,
    pub dry_run: bool,
}

impl OptimizePlan {
    pub fn from_profile(profile: OptimizeProfile, has_root: bool, dry_run: bool) -> Self {
        match profile {
            OptimizeProfile::Safe => Self {
                disable_animations: true,
                cap_cached_processes: true,
                clean_caches: true,
                debloat_system: false,
                restrict_background_apps: false,
                aot_compile_packages: Vec::new(),
                tune_io_scheduler: has_root,
                tune_cpu_governor: false,
                tune_vm_zram: has_root,
                persist_magisk_boot: false,
                dry_run,
            },
            OptimizeProfile::Balanced => Self {
                disable_animations: true,
                cap_cached_processes: true,
                clean_caches: true,
                debloat_system: true,
                restrict_background_apps: true,
                aot_compile_packages: Vec::new(),
                tune_io_scheduler: has_root,
                tune_cpu_governor: has_root,
                tune_vm_zram: has_root,
                persist_magisk_boot: false,
                dry_run,
            },
            OptimizeProfile::Aggressive => Self {
                disable_animations: true,
                cap_cached_processes: true,
                clean_caches: true,
                debloat_system: true,
                restrict_background_apps: true,
                aot_compile_packages: Vec::new(),
                tune_io_scheduler: has_root,
                tune_cpu_governor: has_root,
                tune_vm_zram: has_root,
                persist_magisk_boot: has_root,
                dry_run,
            },
        }
    }
}

pub fn execute_plan(
    adb: &AdbClient,
    device: &DeviceSnapshot,
    plan: &OptimizePlan,
) -> Vec<ActionResult> {
    let mut results = Vec::new();
    let root = device.root;

    if plan.disable_animations {
        results.push(set_animations(adb, 0.0, plan.dry_run));
    }

    if plan.cap_cached_processes {
        let cap = if device.memory.total_mb > 0 && device.memory.total_mb <= 1200 {
            6
        } else {
            8
        };
        results.push(set_cached_process_limit(adb, Some(cap), plan.dry_run));
    }

    if plan.clean_caches {
        results.push(clean_caches(adb, root, None, plan.dry_run));
    }

    if plan.debloat_system {
        results.push(apply_safe_debloat(adb, plan.dry_run));
    }

    if plan.restrict_background_apps {
        results.push(restrict_third_party_background(
            adb,
            device,
            &plan.aot_compile_packages,
            plan.dry_run,
        ));
    }

    if plan.tune_io_scheduler {
        results.push(tune_io_scheduler(adb, device, plan.dry_run));
    }

    if plan.tune_cpu_governor {
        results.push(tune_cpu_governor(adb, device, plan.dry_run));
    }

    if plan.tune_vm_zram {
        results.push(tune_vm_zram(adb, device, plan.dry_run));
    }

    for pkg in &plan.aot_compile_packages {
        results.push(compile_package(adb, pkg, "speed", plan.dry_run));
        results.push(prioritize_package(adb, pkg, plan.dry_run));
    }

    if plan.persist_magisk_boot {
        results.push(install_magisk_persistence(adb, device, plan.dry_run));
    }

    results
}

pub fn set_animations(adb: &AdbClient, scale: f32, dry_run: bool) -> ActionResult {
    let val = if (scale - 0.0).abs() < 0.001 {
        "0".to_string()
    } else {
        format!("{scale}")
    };
    let cmd = format!(
        "settings put global window_animation_scale {val} && \
         settings put global transition_animation_scale {val} && \
         settings put global animator_duration_scale {val}"
    );
    if dry_run {
        return ActionResult {
            step: "UI animations".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {cmd}"),
        };
    }
    match adb.shell(&cmd) {
        Ok(_) => ActionResult {
            step: "UI animations".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Set window/transition/animator scales to {val}"),
        },
        Err(e) => ActionResult {
            step: "UI animations".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn set_cached_process_limit(
    adb: &AdbClient,
    limit: Option<u32>,
    dry_run: bool,
) -> ActionResult {
    let cmd = match limit {
        Some(n) => {
            format!("settings put global activity_manager_constants max_cached_processes={n}")
        }
        None => "settings delete global activity_manager_constants".to_string(),
    };
    if dry_run {
        return ActionResult {
            step: "Cached process limit".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {cmd}"),
        };
    }
    match adb.shell(&cmd) {
        Ok(_) => ActionResult {
            step: "Cached process limit".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: match limit {
                Some(n) => format!("Set max_cached_processes={n}"),
                None => "Restored default activity_manager_constants".to_string(),
            },
        },
        Err(e) => ActionResult {
            step: "Cached process limit".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn clean_caches(
    adb: &AdbClient,
    root: RootAccess,
    package: Option<&str>,
    dry_run: bool,
) -> ActionResult {
    if let Some(pkg) = package {
        if !is_valid_package_name(pkg) {
            return ActionResult {
                step: format!("Clean cache ({pkg})"),
                ok: false,
                skipped: false,
                dry_run,
                detail: "Invalid Android package name".to_string(),
            };
        }
        let script = if root.is_available() {
            format!(
                "am force-stop {pkg}; \
                 rm -rf /data/data/{pkg}/cache/* /data/data/{pkg}/code_cache/* \
                        /sdcard/Android/data/{pkg}/cache/* 2>/dev/null || true"
            )
        } else {
            format!(
                "am force-stop {pkg}; \
                 rm -rf /sdcard/Android/data/{pkg}/cache/* 2>/dev/null || true; \
                 pm trim-caches 1G 2>/dev/null || true"
            )
        };

        if dry_run {
            return ActionResult {
                step: format!("Clean cache ({pkg})"),
                ok: true,
                skipped: false,
                dry_run: true,
                detail: format!("Would run: {script}"),
            };
        }

        let res = if root.is_available() {
            adb.root_shell(root, &script)
        } else {
            adb.shell(&script)
        };
        return match res {
            Ok(_) => ActionResult {
                step: format!("Clean cache ({pkg})"),
                ok: true,
                skipped: false,
                dry_run: false,
                detail: "Cleared app cache without touching login or user data".to_string(),
            },
            Err(e) => ActionResult {
                step: format!("Clean cache ({pkg})"),
                ok: false,
                skipped: false,
                dry_run: false,
                detail: e.to_string(),
            },
        };
    }

    let script = if root.is_available() {
        "pm trim-caches 4G 2>/dev/null || true; \
         for d in /sdcard/Android/data/*/cache; do [ -d \"$d\" ] && rm -rf \"$d\"/* 2>/dev/null || true; done"
    } else {
        "pm trim-caches 4G 2>/dev/null || true"
    };

    if dry_run {
        return ActionResult {
            step: "System cache trim".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {script}"),
        };
    }

    let res = if root.is_available() {
        adb.root_shell(root, script)
    } else {
        adb.shell(script)
    };
    match res {
        Ok(_) => ActionResult {
            step: "System cache trim".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: "Trimmed application caches safely (logins preserved)".to_string(),
        },
        Err(e) => ActionResult {
            step: "System cache trim".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn compile_package(adb: &AdbClient, pkg: &str, mode: &str, dry_run: bool) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("AOT compile ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    let allowed = ["speed", "speed-profile", "everything", "quicken"];
    if !allowed.contains(&mode) {
        return ActionResult {
            step: format!("AOT compile ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: format!("Unsupported compilation mode: {mode}"),
        };
    }

    let cmd = format!("cmd package compile -m {mode} -f {pkg}");
    if dry_run {
        return ActionResult {
            step: format!("AOT compile ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {cmd}"),
        };
    }

    match adb.shell(&cmd) {
        Ok(out) => {
            let trimmed = out.trim();
            let ok = trimmed.contains("Success") || trimmed.is_empty();
            ActionResult {
                step: format!("AOT compile ({pkg})"),
                ok,
                skipped: false,
                dry_run: false,
                detail: if trimmed.is_empty() {
                    format!("Compiled with mode `{mode}`")
                } else {
                    format!("{trimmed} (mode `{mode}`)")
                },
            }
        }
        Err(e) => ActionResult {
            step: format!("AOT compile ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn prioritize_package(adb: &AdbClient, pkg: &str, dry_run: bool) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Prioritize ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    let cmd = format!(
        "dumpsys deviceidle whitelist +{pkg} 2>/dev/null || true; \
         am set-standby-bucket {pkg} active 2>/dev/null || true; \
         cmd appops set {pkg} RUN_IN_BACKGROUND allow 2>/dev/null || true; \
         cmd appops set {pkg} RUN_ANY_IN_BACKGROUND allow 2>/dev/null || true"
    );
    if dry_run {
        return ActionResult {
            step: format!("Prioritize ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {cmd}"),
        };
    }
    match adb.shell(&cmd) {
        Ok(_) => ActionResult {
            step: format!("Prioritize ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: "Whitelisted from Doze, set standby bucket active, allowed background ops"
                .to_string(),
        },
        Err(e) => ActionResult {
            step: format!("Prioritize ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn force_stop_package(adb: &AdbClient, pkg: &str, dry_run: bool) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Force-stop ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    if dry_run {
        return ActionResult {
            step: format!("Force-stop ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: am force-stop {pkg}"),
        };
    }
    match adb.shell(&format!("am force-stop {pkg}")) {
        Ok(_) => ActionResult {
            step: format!("Force-stop ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: "Process stopped".to_string(),
        },
        Err(e) => ActionResult {
            step: format!("Force-stop ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn launch_package(adb: &AdbClient, pkg: &str, dry_run: bool) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Launch ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    let script = format!(
        "ACT=$(cmd package resolve-activity --brief -c android.intent.category.LEANBACK_LAUNCHER {pkg} 2>/dev/null | tail -n 1); \
         if echo \"$ACT\" | grep -q '/'; then am start -n \"$ACT\"; \
         else ACT=$(cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {pkg} 2>/dev/null | tail -n 1); \
           if echo \"$ACT\" | grep -q '/'; then am start -n \"$ACT\"; \
           else monkey -p {pkg} 1; fi; \
         fi"
    );
    if dry_run {
        return ActionResult {
            step: format!("Launch ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would launch {pkg}"),
        };
    }
    match adb.shell(&script) {
        Ok(_) => ActionResult {
            step: format!("Launch ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Started {pkg} on TV display"),
        },
        Err(e) => ActionResult {
            step: format!("Launch ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn reset_gfxinfo(adb: &AdbClient, pkg: &str) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Reset gfxinfo ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: "Invalid package name".to_string(),
        };
    }
    match adb.shell(&format!("dumpsys gfxinfo {pkg} reset")) {
        Ok(_) => ActionResult {
            step: format!("Reset gfxinfo ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: "Cleared frame counters; scroll or play video then run benchmark again"
                .to_string(),
        },
        Err(e) => ActionResult {
            step: format!("Reset gfxinfo ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn set_package_enabled(
    adb: &AdbClient,
    pkg: &str,
    enable: bool,
    dry_run: bool,
) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Package state ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    let cmd = if enable {
        format!("pm enable {pkg}")
    } else {
        format!("pm disable-user --user 0 {pkg}")
    };
    let verb = if enable { "Enable" } else { "Disable" };
    if dry_run {
        return ActionResult {
            step: format!("{verb} ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would run: {cmd}"),
        };
    }
    match adb.shell(&cmd) {
        Ok(out) => ActionResult {
            step: format!("{verb} ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: out.trim().to_string(),
        },
        Err(e) => ActionResult {
            step: format!("{verb} ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn set_background_restriction(
    adb: &AdbClient,
    pkg: &str,
    restrict: bool,
    dry_run: bool,
) -> ActionResult {
    if !is_valid_package_name(pkg) {
        return ActionResult {
            step: format!("Background policy ({pkg})"),
            ok: false,
            skipped: false,
            dry_run,
            detail: "Invalid package name".to_string(),
        };
    }
    let mode = if restrict { "ignore" } else { "allow" };
    let cmd = format!(
        "cmd appops set {pkg} RUN_IN_BACKGROUND {mode} 2>/dev/null || true; \
         cmd appops set {pkg} RUN_ANY_IN_BACKGROUND {mode} 2>/dev/null || true"
    );
    if dry_run {
        return ActionResult {
            step: format!("Background policy ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would set RUN_*_IN_BACKGROUND={mode}"),
        };
    }
    match adb.shell(&cmd) {
        Ok(_) => ActionResult {
            step: format!("Background policy ({pkg})"),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Set background execution to `{mode}`"),
        },
        Err(e) => ActionResult {
            step: format!("Background policy ({pkg})"),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn restrict_third_party_background(
    adb: &AdbClient,
    device: &DeviceSnapshot,
    exempt_packages: &[String],
    dry_run: bool,
) -> ActionResult {
    let apps = collect_installed_apps(adb, device.root, device.active_launcher.as_deref(), false);
    let targets: Vec<String> = apps
        .into_iter()
        .filter(|a| !a.doze_whitelisted)
        .map(|a| a.package)
        .filter(|p| {
            p != "com.google.android.webview"
                && device.active_launcher.as_deref() != Some(p.as_str())
                && device.active_ime.as_deref() != Some(p.as_str())
                && !p.contains("magisk")
                && !p.contains("keyboard")
                && !p.contains("netspeed")
                && !exempt_packages.iter().any(|e| e == p)
        })
        .collect();

    if targets.is_empty() {
        return ActionResult {
            step: "Restrict background apps".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "No eligible third-party apps to restrict".to_string(),
        };
    }

    if dry_run {
        return ActionResult {
            step: "Restrict background apps".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would restrict {} third-party app(s)", targets.len()),
        };
    }

    let mut script = String::new();
    for pkg in &targets {
        script.push_str(&format!(
            "cmd appops set {pkg} RUN_IN_BACKGROUND ignore 2>/dev/null || true\n\
             cmd appops set {pkg} RUN_ANY_IN_BACKGROUND ignore 2>/dev/null || true\n"
        ));
    }

    match adb.shell(&script) {
        Ok(_) => ActionResult {
            step: "Restrict background apps".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!(
                "Restricted background activity for {} app(s)",
                targets.len()
            ),
        },
        Err(e) => ActionResult {
            step: "Restrict background apps".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn apply_safe_debloat(adb: &AdbClient, dry_run: bool) -> ActionResult {
    let targets = collect_enabled_bloat(adb);
    if targets.is_empty() {
        return ActionResult {
            step: "Safe TV debloat".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "No enabled non-TV bloat packages found".to_string(),
        };
    }

    if dry_run {
        return ActionResult {
            step: "Safe TV debloat".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would disable: {}", targets.join(", ")),
        };
    }

    let mut disabled = Vec::new();
    for pkg in &targets {
        if adb
            .shell(&format!("pm disable-user --user 0 {pkg}"))
            .is_ok()
        {
            disabled.push(pkg.as_str());
        }
    }

    ActionResult {
        step: "Safe TV debloat".to_string(),
        ok: true,
        skipped: false,
        dry_run: false,
        detail: format!(
            "Disabled {} package(s): {}",
            disabled.len(),
            disabled.join(", ")
        ),
    }
}

pub fn restore_safe_debloat(adb: &AdbClient, dry_run: bool) -> ActionResult {
    let disabled_out = adb.shell_lenient("pm list packages -d");
    let targets: Vec<&str> = SAFE_TV_BLOAT_PACKAGES
        .iter()
        .map(|(p, _)| *p)
        .filter(|p| {
            disabled_out
                .lines()
                .any(|l| l.trim() == format!("package:{p}"))
        })
        .collect();

    if targets.is_empty() {
        return ActionResult {
            step: "Restore debloated packages".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "No disabled bloat packages to restore".to_string(),
        };
    }

    if dry_run {
        return ActionResult {
            step: "Restore debloated packages".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would re-enable: {}", targets.join(", ")),
        };
    }

    for pkg in &targets {
        let _ = adb.shell(&format!("pm enable {pkg}"));
    }

    ActionResult {
        step: "Restore debloated packages".to_string(),
        ok: true,
        skipped: false,
        dry_run: false,
        detail: format!("Re-enabled {} package(s)", targets.len()),
    }
}

pub fn tune_io_scheduler(adb: &AdbClient, device: &DeviceSnapshot, dry_run: bool) -> ActionResult {
    if !device.root.is_available() {
        return ActionResult {
            step: "eMMC I/O scheduler".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "Skipped (requires root)".to_string(),
        };
    }

    let preferred = pick_best_scheduler(&device.storage.available_schedulers);
    let script = format!(
        "for b in /sys/block/mmcblk0 /sys/block/mmcblk1 /sys/block/mmcblk2 /sys/block/sda; do \
           if [ -d \"$b/queue\" ]; then \
             [ -f \"$b/queue/scheduler\" ] && echo {preferred} > \"$b/queue/scheduler\" 2>/dev/null || true; \
             [ -f \"$b/queue/iostats\" ] && echo 0 > \"$b/queue/iostats\" 2>/dev/null || true; \
             [ -f \"$b/queue/add_random\" ] && echo 0 > \"$b/queue/add_random\" 2>/dev/null || true; \
             [ -f \"$b/queue/read_ahead_kb\" ] && echo 256 > \"$b/queue/read_ahead_kb\" 2>/dev/null || true; \
           fi; \
         done"
    );

    if dry_run {
        return ActionResult {
            step: "eMMC I/O scheduler".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!("Would set scheduler={preferred}, iostats=0, read_ahead_kb=256"),
        };
    }

    match adb.root_shell(device.root, &script) {
        Ok(_) => ActionResult {
            step: "eMMC I/O scheduler".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Set scheduler=`{preferred}`, iostats=0, read_ahead_kb=256"),
        },
        Err(e) => ActionResult {
            step: "eMMC I/O scheduler".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn tune_cpu_governor(adb: &AdbClient, device: &DeviceSnapshot, dry_run: bool) -> ActionResult {
    if !device.root.is_available() {
        return ActionResult {
            step: "CPU governor tuning".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "Skipped (requires root)".to_string(),
        };
    }

    let script = "\
if [ -d /sys/devices/system/cpu/cpufreq/interactive ]; then \
  G=/sys/devices/system/cpu/cpufreq/interactive; \
  echo 60 > $G/go_hispeed_load 2>/dev/null || true; \
  echo 65 > $G/target_loads 2>/dev/null || true; \
  echo 1 > $G/io_is_busy 2>/dev/null || true; \
  echo 10000 > $G/above_hispeed_delay 2>/dev/null || true; \
  echo 10000 > $G/timer_rate 2>/dev/null || true; \
  echo 80000 > $G/min_sample_time 2>/dev/null || true; \
  echo tuned:interactive; \
elif [ -d /sys/devices/system/cpu/cpufreq/schedutil ]; then \
  G=/sys/devices/system/cpu/cpufreq/schedutil; \
  echo 1000 > $G/up_rate_limit_us 2>/dev/null || true; \
  echo 20000 > $G/down_rate_limit_us 2>/dev/null || true; \
  echo tuned:schedutil; \
else \
  echo tuned:none; \
fi";

    if dry_run {
        return ActionResult {
            step: "CPU governor tuning".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: "Would tune interactive/schedutil responsiveness parameters".to_string(),
        };
    }

    match adb.root_shell(device.root, script) {
        Ok(out) => {
            let trimmed = out.trim();
            if trimmed.contains("tuned:none") {
                ActionResult {
                    step: "CPU governor tuning".to_string(),
                    ok: true,
                    skipped: true,
                    dry_run: false,
                    detail: format!(
                        "Governor `{}` does not expose interactive/schedutil tunables",
                        device.cpu.governor.as_deref().unwrap_or("unknown")
                    ),
                }
            } else {
                ActionResult {
                    step: "CPU governor tuning".to_string(),
                    ok: true,
                    skipped: false,
                    dry_run: false,
                    detail: format!("Applied responsive TV governor profile ({trimmed})"),
                }
            }
        }
        Err(e) => ActionResult {
            step: "CPU governor tuning".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn tune_vm_zram(adb: &AdbClient, device: &DeviceSnapshot, dry_run: bool) -> ActionResult {
    if !device.root.is_available() {
        return ActionResult {
            step: "VM & ZRAM tuning".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "Skipped (requires root)".to_string(),
        };
    }

    let swappiness = if device.memory.swap_total_mb > 128 {
        100
    } else {
        60
    };
    let script = format!(
        "echo {swappiness} > /proc/sys/vm/swappiness 2>/dev/null || true; \
         echo 60 > /proc/sys/vm/vfs_cache_pressure 2>/dev/null || true; \
         echo 5 > /proc/sys/vm/dirty_background_ratio 2>/dev/null || true; \
         echo 10 > /proc/sys/vm/dirty_ratio 2>/dev/null || true; \
         echo 500 > /proc/sys/vm/dirty_writeback_centisecs 2>/dev/null || true; \
         echo 1000 > /proc/sys/vm/dirty_expire_centisecs 2>/dev/null || true; \
         echo 0 > /proc/sys/vm/page-cluster 2>/dev/null || true"
    );

    if dry_run {
        return ActionResult {
            step: "VM & ZRAM tuning".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!(
                "Would set swappiness={swappiness}, vfs_cache_pressure=60, dirty_ratio=10, page-cluster=0"
            ),
        };
    }

    match adb.root_shell(device.root, &script) {
        Ok(_) => ActionResult {
            step: "VM & ZRAM tuning".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Set swappiness={swappiness}, vfs_cache_pressure=60, dirty_ratio=10"),
        },
        Err(e) => ActionResult {
            step: "VM & ZRAM tuning".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn install_magisk_persistence(
    adb: &AdbClient,
    device: &DeviceSnapshot,
    dry_run: bool,
) -> ActionResult {
    if !device.root.is_available() {
        return ActionResult {
            step: "Magisk boot script".to_string(),
            ok: true,
            skipped: true,
            dry_run,
            detail: "Skipped (requires root + Magisk)".to_string(),
        };
    }

    let preferred = pick_best_scheduler(&device.storage.available_schedulers);
    let swappiness = if device.memory.swap_total_mb > 128 {
        100
    } else {
        60
    };

    if dry_run {
        return ActionResult {
            step: "Magisk boot script".to_string(),
            ok: true,
            skipped: false,
            dry_run: true,
            detail: format!(
                "Would install {MAGISK_SCRIPT_PATH} (scheduler={preferred}, swappiness={swappiness})"
            ),
        };
    }

    let boot_script = generate_magisk_script(preferred, swappiness);
    let cmd = format!(
        "if [ ! -d /data/adb/service.d ]; then echo NO_MAGISK; exit 0; fi; \
         cat << 'BOXTUNE_EOF' > {MAGISK_SCRIPT_PATH}\n{boot_script}\nBOXTUNE_EOF\n\
         chmod 755 {MAGISK_SCRIPT_PATH} && sh -n {MAGISK_SCRIPT_PATH} && echo INSTALLED"
    );

    match adb.root_shell(device.root, &cmd) {
        Ok(out) if out.contains("NO_MAGISK") => ActionResult {
            step: "Magisk boot script".to_string(),
            ok: true,
            skipped: true,
            dry_run: false,
            detail: "/data/adb/service.d not found (Magisk not installed)".to_string(),
        },
        Ok(out) if out.contains("INSTALLED") => ActionResult {
            step: "Magisk boot script".to_string(),
            ok: true,
            skipped: false,
            dry_run: false,
            detail: format!("Installed persistent script at {MAGISK_SCRIPT_PATH}"),
        },
        Ok(out) => ActionResult {
            step: "Magisk boot script".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: format!("Unexpected output: {}", out.trim()),
        },
        Err(e) => ActionResult {
            step: "Magisk boot script".to_string(),
            ok: false,
            skipped: false,
            dry_run: false,
            detail: e.to_string(),
        },
    }
}

pub fn restore_all_defaults(
    adb: &AdbClient,
    device: &DeviceSnapshot,
    dry_run: bool,
) -> Result<Vec<ActionResult>> {
    let mut results = Vec::new();
    results.push(set_animations(adb, 1.0, dry_run));
    results.push(set_cached_process_limit(adb, None, dry_run));
    results.push(restore_safe_debloat(adb, dry_run));

    let third_party = adb.shell_lenient("pm list packages -3");
    let pkgs: Vec<&str> = third_party
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .collect();
    if !pkgs.is_empty() {
        if dry_run {
            results.push(ActionResult {
                step: "Restore background appops".to_string(),
                ok: true,
                skipped: false,
                dry_run: true,
                detail: format!(
                    "Would restore RUN_*_IN_BACKGROUND=allow for {} apps",
                    pkgs.len()
                ),
            });
        } else {
            let mut script = String::new();
            for p in &pkgs {
                script.push_str(&format!(
                    "cmd appops set {p} RUN_IN_BACKGROUND allow 2>/dev/null || true\n\
                     cmd appops set {p} RUN_ANY_IN_BACKGROUND allow 2>/dev/null || true\n"
                ));
            }
            let _ = adb.shell(&script);
            results.push(ActionResult {
                step: "Restore background appops".to_string(),
                ok: true,
                skipped: false,
                dry_run: false,
                detail: format!("Restored default background policy for {} apps", pkgs.len()),
            });
        }
    }

    if device.root.is_available() {
        if dry_run {
            results.push(ActionResult {
                step: "Remove Magisk boot script".to_string(),
                ok: true,
                skipped: false,
                dry_run: true,
                detail: format!("Would remove {MAGISK_SCRIPT_PATH} if present"),
            });
        } else {
            let _ = adb.root_shell(device.root, &format!("rm -f {MAGISK_SCRIPT_PATH}"));
            results.push(ActionResult {
                step: "Remove Magisk boot script".to_string(),
                ok: true,
                skipped: false,
                dry_run: false,
                detail: format!(
                    "Removed {MAGISK_SCRIPT_PATH} (reboot restores default kernel values)"
                ),
            });
        }
    }

    Ok(results)
}

pub fn pick_best_scheduler(available: &[String]) -> &'static str {
    for candidate in ["none", "noop", "mq-deadline", "deadline"] {
        if available.iter().any(|s| s == candidate) {
            return candidate;
        }
    }
    "noop"
}

pub fn is_valid_package_name(pkg: &str) -> bool {
    !pkg.is_empty()
        && pkg.contains('.')
        && pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

fn generate_magisk_script(scheduler: &str, swappiness: u32) -> String {
    format!(
        "#!/system/bin/sh\n\
# Generated by boxtune (https://github.com/asakue/boxtune)\n\
while [ \"$(getprop sys.boot_completed)\" != \"1\" ]; do\n\
  sleep 2\n\
done\n\
sleep 10\n\
\n\
for b in /sys/block/mmcblk0 /sys/block/mmcblk1 /sys/block/mmcblk2 /sys/block/sda; do\n\
  if [ -d \"$b/queue\" ]; then\n\
    [ -f \"$b/queue/scheduler\" ] && echo {scheduler} > \"$b/queue/scheduler\" 2>/dev/null\n\
    [ -f \"$b/queue/iostats\" ] && echo 0 > \"$b/queue/iostats\" 2>/dev/null\n\
    [ -f \"$b/queue/add_random\" ] && echo 0 > \"$b/queue/add_random\" 2>/dev/null\n\
    [ -f \"$b/queue/read_ahead_kb\" ] && echo 256 > \"$b/queue/read_ahead_kb\" 2>/dev/null\n\
  fi\n\
done\n\
\n\
if [ -d /sys/devices/system/cpu/cpufreq/interactive ]; then\n\
  G=/sys/devices/system/cpu/cpufreq/interactive\n\
  echo 60 > \"$G/go_hispeed_load\" 2>/dev/null\n\
  echo 65 > \"$G/target_loads\" 2>/dev/null\n\
  echo 1 > \"$G/io_is_busy\" 2>/dev/null\n\
  echo 10000 > \"$G/above_hispeed_delay\" 2>/dev/null\n\
  echo 10000 > \"$G/timer_rate\" 2>/dev/null\n\
  echo 80000 > \"$G/min_sample_time\" 2>/dev/null\n\
elif [ -d /sys/devices/system/cpu/cpufreq/schedutil ]; then\n\
  G=/sys/devices/system/cpu/cpufreq/schedutil\n\
  echo 1000 > \"$G/up_rate_limit_us\" 2>/dev/null\n\
  echo 20000 > \"$G/down_rate_limit_us\" 2>/dev/null\n\
fi\n\
\n\
echo {swappiness} > /proc/sys/vm/swappiness 2>/dev/null\n\
echo 60 > /proc/sys/vm/vfs_cache_pressure 2>/dev/null\n\
echo 5 > /proc/sys/vm/dirty_background_ratio 2>/dev/null\n\
echo 10 > /proc/sys/vm/dirty_ratio 2>/dev/null\n\
echo 500 > /proc/sys/vm/dirty_writeback_centisecs 2>/dev/null\n\
echo 1000 > /proc/sys/vm/dirty_expire_centisecs 2>/dev/null\n\
echo 0 > /proc/sys/vm/page-cluster 2>/dev/null\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_package_names() {
        assert!(is_valid_package_name("ru.kinopoisk.tv"));
        assert!(is_valid_package_name("com.google.android.youtube.tv"));
        assert!(!is_valid_package_name("ru.kinopoisk.tv; rm -rf /"));
        assert!(!is_valid_package_name("invalid"));
    }

    #[test]
    fn chooses_best_flash_scheduler() {
        assert_eq!(
            pick_best_scheduler(&["noop".into(), "deadline".into(), "cfq".into()]),
            "noop"
        );
        assert_eq!(
            pick_best_scheduler(&["mq-deadline".into(), "kyber".into(), "none".into()]),
            "none"
        );
    }
}
