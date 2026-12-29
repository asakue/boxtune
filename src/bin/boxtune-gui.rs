#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

use boxtune::adb::AdbClient;
use boxtune::diagnostics::{
    collect_device_snapshot, collect_gfx_benchmark, collect_installed_apps, collect_top_processes,
    run_diagnostics,
};
use boxtune::models::{
    ActionResult, AdbDevice, AppInfo, DiagnosticReport, GfxStats, ProcessEntry, RootAccess,
    Severity,
};
use boxtune::optimizer::{
    apply_safe_debloat, clean_caches, compile_package, execute_plan, force_stop_package,
    is_valid_package_name, launch_package, prioritize_package, reset_gfxinfo, restore_all_defaults,
    restore_safe_debloat, set_background_restriction, set_package_enabled, OptimizePlan,
    OptimizeProfile,
};

const BG_DARK: Color32 = Color32::from_rgb(15, 17, 23);
const BG_CARD: Color32 = Color32::from_rgb(23, 26, 35);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 47, 61);
const ACCENT: Color32 = Color32::from_rgb(56, 189, 248);
const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const AMBER: Color32 = Color32::from_rgb(250, 204, 21);
const RED: Color32 = Color32::from_rgb(248, 113, 113);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuiTab {
    Overview,
    Optimize,
    Apps,
    Benchmark,
    Log,
}

enum WorkerEvent {
    DevicesLoaded(Result<Vec<AdbDevice>, String>),
    WifiStatus(Result<String, String>),
    DiagnosticsLoaded(Result<(DiagnosticReport, Vec<AppInfo>), String>),
    ProcessesLoaded(Result<(boxtune::models::DeviceSnapshot, Vec<ProcessEntry>), String>),
    ActionsCompleted {
        results: Vec<ActionResult>,
        refresh: Result<(DiagnosticReport, Vec<AppInfo>), String>,
    },
    BenchmarkLoaded(Result<GfxStats, String>),
    RebootSent(Result<String, String>),
}

struct OptimizeToggles {
    disable_animations: bool,
    cap_cached_processes: bool,
    clean_caches: bool,
    debloat_system: bool,
    restrict_background_apps: bool,
    aot_compile_uncompiled_media: bool,
    tune_io_scheduler: bool,
    tune_cpu_governor: bool,
    tune_vm_zram: bool,
    persist_magisk_boot: bool,
    dry_run: bool,
}

impl Default for OptimizeToggles {
    fn default() -> Self {
        Self {
            disable_animations: true,
            cap_cached_processes: true,
            clean_caches: true,
            debloat_system: true,
            restrict_background_apps: true,
            aot_compile_uncompiled_media: false,
            tune_io_scheduler: true,
            tune_cpu_governor: true,
            tune_vm_zram: true,
            persist_magisk_boot: false,
            dry_run: false,
        }
    }
}

struct BoxtuneGui {
    adb_base: Option<AdbClient>,
    adb_path_input: String,
    show_adb_config: bool,
    adb_error: Option<String>,
    devices: Vec<AdbDevice>,
    selected_serial: Option<String>,
    wifi_input: String,
    confirm_reboot: bool,

    tab: GuiTab,
    report: Option<DiagnosticReport>,
    all_apps: Vec<AppInfo>,
    app_filter: String,
    bench_pkg: String,
    bench_stats: Option<GfxStats>,
    auto_refresh_procs: bool,
    last_proc_refresh: Instant,

    toggles: OptimizeToggles,
    logs: Vec<ActionResult>,

    busy_message: Option<String>,
    status_line: String,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl BoxtuneGui {
    fn new(cc: &eframe::CreationContext<'_>, adb_path: Option<PathBuf>) -> Self {
        apply_theme(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();

        let (adb_base, adb_path_input, adb_error, show_adb_config) =
            match AdbClient::discover(adb_path.clone(), None) {
                Ok(client) => {
                    let path_str = client.adb_path().display().to_string();
                    (Some(client), path_str, None, false)
                }
                Err(e) => (
                    None,
                    adb_path
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    Some(e.to_string()),
                    true,
                ),
            };

        let mut app = Self {
            adb_base,
            adb_path_input,
            show_adb_config,
            adb_error,
            devices: Vec::new(),
            selected_serial: None,
            wifi_input: String::new(),
            confirm_reboot: false,
            tab: GuiTab::Overview,
            report: None,
            all_apps: Vec::new(),
            app_filter: String::new(),
            bench_pkg: String::new(),
            bench_stats: None,
            auto_refresh_procs: false,
            last_proc_refresh: Instant::now(),
            toggles: OptimizeToggles::default(),
            logs: Vec::new(),
            busy_message: None,
            status_line: "Ready".to_string(),
            tx,
            rx,
        };

        if app.adb_base.is_some() {
            app.scan_devices(&cc.egui_ctx);
        } else if let Some(err) = &app.adb_error {
            app.status_line = format!("ADB error: {err}");
        }

        app
    }

    fn apply_adb_path(&mut self, ctx: &egui::Context) {
        let trimmed = self.adb_path_input.trim();
        let custom = if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        };
        match AdbClient::discover(custom, None) {
            Ok(client) => {
                self.adb_path_input = client.adb_path().display().to_string();
                self.adb_base = Some(client);
                self.adb_error = None;
                self.show_adb_config = false;
                self.scan_devices(ctx);
            }
            Err(e) => {
                self.adb_base = None;
                self.adb_error = Some(e.to_string());
                self.status_line = format!("ADB error: {e}");
            }
        }
    }

    fn bound_adb(&self) -> Option<AdbClient> {
        let base = self.adb_base.as_ref()?;
        let serial = self.selected_serial.clone()?;
        Some(base.with_serial(Some(serial)))
    }

    fn scan_devices(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.adb_base.clone() else {
            return;
        };
        self.busy_message = Some("Scanning ADB devices...".to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = adb.list_devices().map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::DevicesLoaded(res));
            ctx.request_repaint();
        });
    }

    fn connect_wifi(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.adb_base.clone() else {
            return;
        };
        let addr = self.wifi_input.trim().to_string();
        if addr.is_empty() {
            return;
        }
        self.busy_message = Some(format!("Connecting to {addr}..."));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = adb.connect(&addr).map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::WifiStatus(res));
            ctx.request_repaint();
        });
    }

    fn disconnect_wifi(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.adb_base.clone() else {
            return;
        };
        let target = self
            .selected_serial
            .as_deref()
            .filter(|s| s.contains(':'))
            .map(|s| s.to_string());
        self.busy_message = Some("Disconnecting Wi-Fi ADB...".to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = adb.disconnect(target.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::WifiStatus(res));
            ctx.request_repaint();
        });
    }

    fn reboot_device(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.bound_adb() else {
            return;
        };
        self.confirm_reboot = false;
        self.busy_message = Some("Sending reboot command...".to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = adb.reboot().map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::RebootSent(res));
            ctx.request_repaint();
        });
    }

    fn refresh_diagnostics(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.bound_adb() else {
            self.status_line = "No online device selected.".to_string();
            return;
        };
        self.busy_message = Some("Collecting device diagnostics...".to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = run_diagnostics(&adb)
                .map(|r| {
                    let apps = collect_installed_apps(
                        &adb,
                        r.device.root,
                        r.device.active_launcher.as_deref(),
                        false,
                    );
                    (r, apps)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::DiagnosticsLoaded(res));
            ctx.request_repaint();
        });
    }

    fn refresh_processes_light(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.bound_adb() else {
            return;
        };
        self.last_proc_refresh = Instant::now();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = collect_device_snapshot(&adb)
                .map(|snap| {
                    let procs = collect_top_processes(&adb, 15);
                    (snap, procs)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ProcessesLoaded(res));
            ctx.request_repaint();
        });
    }

    fn run_optimize_plan(&mut self, ctx: &egui::Context, plan: OptimizePlan, label: &str) {
        let (Some(adb), Some(report)) = (self.bound_adb(), self.report.clone()) else {
            return;
        };
        self.busy_message = Some(label.to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let results = execute_plan(&adb, &report.device, &plan);
            let refresh = run_diagnostics(&adb)
                .map(|r| {
                    let apps = collect_installed_apps(
                        &adb,
                        r.device.root,
                        r.device.active_launcher.as_deref(),
                        false,
                    );
                    (r, apps)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ActionsCompleted { results, refresh });
            ctx.request_repaint();
        });
    }

    fn run_single_action<F>(&mut self, ctx: &egui::Context, label: &str, f: F)
    where
        F: FnOnce(&AdbClient, RootAccess) -> Vec<ActionResult> + Send + 'static,
    {
        let (Some(adb), Some(report)) = (self.bound_adb(), self.report.clone()) else {
            return;
        };
        let root = report.device.root;
        self.busy_message = Some(label.to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let results = f(&adb, root);
            let refresh = run_diagnostics(&adb)
                .map(|r| {
                    let apps = collect_installed_apps(
                        &adb,
                        r.device.root,
                        r.device.active_launcher.as_deref(),
                        false,
                    );
                    (r, apps)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::ActionsCompleted { results, refresh });
            ctx.request_repaint();
        });
    }

    fn run_benchmark(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.bound_adb() else {
            return;
        };
        let pkg = self.bench_pkg.trim().to_string();
        if pkg.is_empty() {
            self.status_line = "Select or enter a package name first.".to_string();
            return;
        }
        self.busy_message = Some(format!("Reading gfxinfo for {pkg}..."));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = collect_gfx_benchmark(&adb, &pkg).map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::BenchmarkLoaded(res));
            ctx.request_repaint();
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::DevicesLoaded(Ok(devs)) => {
                    self.busy_message = None;
                    self.devices = devs;
                    let online = self
                        .devices
                        .iter()
                        .find(|d| d.state == "device")
                        .map(|d| d.serial.clone());
                    let keep_current = self.selected_serial.as_ref().is_some_and(|s| {
                        self.devices
                            .iter()
                            .any(|d| &d.serial == s && d.state == "device")
                    });
                    if !keep_current {
                        self.selected_serial = online;
                    }
                    if self.selected_serial.is_some() {
                        self.status_line = format!("Found {} ADB device(s).", self.devices.len());
                        self.refresh_diagnostics(ctx);
                    } else if let Some(unauth) =
                        self.devices.iter().find(|d| d.state == "unauthorized")
                    {
                        self.status_line = format!(
                            "Device {} is unauthorized. Accept USB debugging on your TV.",
                            unauth.serial
                        );
                    } else {
                        self.report = None;
                        self.all_apps.clear();
                        self.bench_stats = None;
                        self.status_line =
                            "No online ADB devices found. Connect USB or enter Wi-Fi IP above."
                                .to_string();
                    }
                }
                WorkerEvent::DevicesLoaded(Err(err)) => {
                    self.busy_message = None;
                    self.status_line = format!("Failed to scan devices: {err}");
                }
                WorkerEvent::WifiStatus(Ok(msg)) => {
                    self.busy_message = None;
                    self.status_line = msg;
                    self.scan_devices(ctx);
                }
                WorkerEvent::WifiStatus(Err(err)) => {
                    self.busy_message = None;
                    self.status_line = format!("Wi-Fi ADB error: {err}");
                }
                WorkerEvent::DiagnosticsLoaded(Ok((report, apps))) => {
                    self.busy_message = None;
                    let has_root = report.device.root.is_available();
                    if !has_root {
                        self.toggles.tune_io_scheduler = false;
                        self.toggles.tune_cpu_governor = false;
                        self.toggles.tune_vm_zram = false;
                        self.toggles.persist_magisk_boot = false;
                    }
                    if self.bench_pkg.is_empty() {
                        if let Some(fg) = &report.device.foreground_app {
                            self.bench_pkg = fg.clone();
                        } else if let Some(first_media) = apps.iter().find(|a| a.is_media_app) {
                            self.bench_pkg = first_media.package.clone();
                        } else if let Some(first) = apps.first() {
                            self.bench_pkg = first.package.clone();
                        }
                    }
                    self.status_line = format!(
                        "Connected to {} ({}, {})",
                        report.device.model,
                        report.device.serial,
                        report.device.root.label()
                    );
                    self.report = Some(report);
                    self.all_apps = apps;
                    self.last_proc_refresh = Instant::now();
                }
                WorkerEvent::DiagnosticsLoaded(Err(err)) => {
                    self.busy_message = None;
                    self.status_line = format!("Diagnostics failed: {err}");
                }
                WorkerEvent::ProcessesLoaded(Ok((snap, procs))) => {
                    if let Some(r) = &mut self.report {
                        r.device = snap;
                        r.top_processes = procs;
                    }
                }
                WorkerEvent::ProcessesLoaded(Err(_)) => {}
                WorkerEvent::ActionsCompleted { results, refresh } => {
                    self.busy_message = None;
                    let ok = results.iter().filter(|r| r.ok && !r.skipped).count();
                    let fail = results.iter().filter(|r| !r.ok).count();
                    self.logs.extend(results);
                    if let Ok((report, apps)) = refresh {
                        self.report = Some(report);
                        self.all_apps = apps;
                    }
                    self.status_line = format!("Completed: {ok} applied, {fail} failed.");
                }
                WorkerEvent::BenchmarkLoaded(Ok(stats)) => {
                    self.busy_message = None;
                    self.status_line = format!(
                        "Benchmark loaded for {} ({} frames)",
                        stats.package, stats.total_frames
                    );
                    self.bench_stats = Some(stats);
                }
                WorkerEvent::BenchmarkLoaded(Err(err)) => {
                    self.busy_message = None;
                    self.status_line = format!("Benchmark failed: {err}");
                }
                WorkerEvent::RebootSent(Ok(msg)) => {
                    self.busy_message = None;
                    self.report = None;
                    self.all_apps.clear();
                    self.status_line =
                        format!("{msg}. Wait for the TV box to boot, then click Rescan.");
                }
                WorkerEvent::RebootSent(Err(err)) => {
                    self.busy_message = None;
                    self.status_line = format!("Reboot failed: {err}");
                }
            }
        }
    }

    fn apply_preset(&mut self, profile: OptimizeProfile) {
        let has_root = self
            .report
            .as_ref()
            .is_some_and(|r| r.device.root.is_available());
        let p = OptimizePlan::from_profile(profile, has_root, self.toggles.dry_run);
        self.toggles.disable_animations = p.disable_animations;
        self.toggles.cap_cached_processes = p.cap_cached_processes;
        self.toggles.clean_caches = p.clean_caches;
        self.toggles.debloat_system = p.debloat_system;
        self.toggles.restrict_background_apps = p.restrict_background_apps;
        self.toggles.aot_compile_uncompiled_media = matches!(profile, OptimizeProfile::Aggressive);
        self.toggles.tune_io_scheduler = p.tune_io_scheduler;
        self.toggles.tune_cpu_governor = p.tune_cpu_governor;
        self.toggles.tune_vm_zram = p.tune_vm_zram;
        self.toggles.persist_magisk_boot = p.persist_magisk_boot;
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG_CARD)
                    .inner_margin(Margin::symmetric(14, 10))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("boxtune").size(18.0).strong().color(ACCENT));
                    ui.label(
                        RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                    ui.separator();

                    let current_label = self
                        .selected_serial
                        .as_deref()
                        .and_then(|s| {
                            self.devices.iter().find(|d| d.serial == s).map(|d| {
                                format!(
                                    "{} ({})",
                                    d.model.as_deref().unwrap_or(&d.serial),
                                    d.transport
                                )
                            })
                        })
                        .unwrap_or_else(|| "No device".to_string());

                    let mut changed_serial = None;
                    egui::ComboBox::from_id_salt("device_picker")
                        .selected_text(current_label)
                        .width(185.0)
                        .show_ui(ui, |ui| {
                            for d in &self.devices {
                                let label = format!(
                                    "{} [{}] ({})",
                                    d.model.as_deref().unwrap_or(&d.serial),
                                    d.state,
                                    d.serial
                                );
                                let selected = self.selected_serial.as_deref() == Some(&d.serial);
                                if ui.selectable_label(selected, label).clicked()
                                    && d.state == "device"
                                {
                                    changed_serial = Some(d.serial.clone());
                                }
                            }
                        });
                    if let Some(serial) = changed_serial {
                        self.selected_serial = Some(serial);
                        self.refresh_diagnostics(ctx);
                    }

                    let enabled = self.busy_message.is_none() && self.adb_base.is_some();
                    if ui
                        .add_enabled(enabled, egui::Button::new("Rescan"))
                        .clicked()
                    {
                        self.scan_devices(ctx);
                    }

                    ui.separator();
                    ui.add(
                        egui::TextEdit::singleline(&mut self.wifi_input)
                            .hint_text("Wi-Fi IP (192.168.0.42)")
                            .desired_width(155.0),
                    );
                    if ui
                        .add_enabled(enabled, egui::Button::new("Connect"))
                        .clicked()
                    {
                        self.connect_wifi(ctx);
                    }
                    if self
                        .selected_serial
                        .as_deref()
                        .is_some_and(|s| s.contains(':'))
                        && ui
                            .add_enabled(enabled, egui::Button::new("Disconnect"))
                            .clicked()
                    {
                        self.disconnect_wifi(ctx);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("ADB...").clicked() {
                            self.show_adb_config = !self.show_adb_config;
                        }
                        if self.report.is_some() {
                            if self.confirm_reboot {
                                if ui
                                    .button(RichText::new("Confirm Reboot").color(RED).strong())
                                    .clicked()
                                {
                                    self.reboot_device(ctx);
                                }
                                if ui.button("Cancel").clicked() {
                                    self.confirm_reboot = false;
                                }
                            } else if ui
                                .add_enabled(enabled, egui::Button::new("Reboot"))
                                .clicked()
                            {
                                self.confirm_reboot = true;
                            }
                        }

                        if let Some(r) = &self.report {
                            let d = &r.device;
                            let root_color = if d.root.is_available() { GREEN } else { AMBER };
                            ui.label(RichText::new(d.root.label()).strong().color(root_color));
                            if let Some(temp) = d.cpu.temp_c {
                                let tc = if temp >= 78.0 { RED } else { TEXT_MUTED };
                                ui.label(RichText::new(format!("{temp:.1} C")).color(tc));
                            }
                            if let Some(sched) = &d.storage.io_scheduler {
                                ui.label(RichText::new(format!("I/O: {sched}")).color(TEXT_MUTED));
                            }
                        }
                    });
                });

                if self.show_adb_config {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("ADB binary path:").color(TEXT_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.adb_path_input)
                                .hint_text("Leave empty for auto-detect or enter path to adb")
                                .desired_width(420.0),
                        );
                        if ui.button("Apply ADB Path").clicked() {
                            self.apply_adb_path(ctx);
                        }
                    });
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let tabs = [
                        (GuiTab::Overview, "Overview & Diagnostics"),
                        (GuiTab::Optimize, "Optimize & Debloat"),
                        (GuiTab::Apps, "Apps & AOT"),
                        (GuiTab::Benchmark, "Benchmark & Processes"),
                        (GuiTab::Log, "Action Log"),
                    ];
                    for (tab, label) in tabs {
                        let active = self.tab == tab;
                        let text = if active {
                            RichText::new(label).strong().color(Color32::BLACK)
                        } else {
                            RichText::new(label).color(Color32::LIGHT_GRAY)
                        };
                        let btn = egui::Button::new(text)
                            .fill(if active { ACCENT } else { Color32::TRANSPARENT })
                            .corner_radius(CornerRadius::same(4));
                        if ui.add(btn).clicked() {
                            self.tab = tab;
                        }
                    }
                });
            });
    }

    fn draw_status_bar(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG_CARD)
                    .inner_margin(Margin::symmetric(14, 7))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(msg) = &self.busy_message {
                        ui.spinner();
                        ui.label(RichText::new(msg).color(ACCENT));
                    } else {
                        ui.label(RichText::new(&self.status_line).color(TEXT_MUTED));
                    }
                });
            });
    }

    fn draw_overview(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(report) = self.report.clone() else {
            card(ui, |ui| {
                ui.heading("No Android TV Box Connected");
                ui.add_space(6.0);
                if let Some(err) = &self.adb_error {
                    ui.label(RichText::new(err).color(RED));
                    ui.label("Specify the path to `adb` / `adb.exe` in the ADB bar above and click Apply.");
                } else {
                    ui.label(
                        "Connect your TV box over USB with USB Debugging enabled, or enter its IP address in the top bar for Wi-Fi ADB.",
                    );
                }
            });
            return;
        };

        let d = &report.device;
        let busy = self.busy_message.is_some();

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Refresh Diagnostics"))
                .clicked()
            {
                self.refresh_diagnostics(ctx);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Apply Balanced Profile"))
                .clicked()
            {
                let plan = OptimizePlan::from_profile(
                    OptimizeProfile::Balanced,
                    d.root.is_available(),
                    false,
                );
                self.run_optimize_plan(ctx, plan, "Applying Balanced profile...");
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Trim Caches"))
                .clicked()
            {
                self.run_single_action(ctx, "Trimming application caches...", |adb, root| {
                    vec![clean_caches(adb, root, None, false)]
                });
            }
        });
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                ui.label(RichText::new("Hardware & System").strong().size(15.0));
                ui.add_space(6.0);

                egui::Grid::new("hw_grid")
                    .num_columns(2)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        kv(ui, "Model", &d.model);
                        kv(ui, "Serial", &d.serial);
                        kv(
                            ui,
                            "Android",
                            &format!("{} (API {})", d.android_version, d.sdk_int),
                        );
                        kv(ui, "SoC / ABI", &format!("{} ({})", d.hardware, d.abi));
                        kv(ui, "Kernel", &d.kernel);
                        kv(
                            ui,
                            "Foreground App",
                            d.foreground_app.as_deref().unwrap_or("n/a"),
                        );
                        kv(
                            ui,
                            "Active Launcher",
                            d.active_launcher.as_deref().unwrap_or("n/a"),
                        );
                        kv(
                            ui,
                            "Display",
                            &format!(
                                "{} @ {} dpi",
                                d.ui.display_size.as_deref().unwrap_or("n/a"),
                                d.ui.display_density.as_deref().unwrap_or("n/a")
                            ),
                        );
                        kv(
                            ui,
                            "CPU",
                            &format!(
                                "{} ({}/{} MHz)",
                                d.cpu.governor.as_deref().unwrap_or("n/a"),
                                d.cpu
                                    .cur_freq_mhz
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "?".into()),
                                d.cpu
                                    .max_freq_mhz
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "?".into()),
                            ),
                        );
                        kv(
                            ui,
                            "Storage /data",
                            &format!(
                                "{} / {} ({}%), sched={}, ra={}KB",
                                d.storage.data_used,
                                d.storage.data_total,
                                d.storage.data_use_pct,
                                d.storage.io_scheduler.as_deref().unwrap_or("n/a"),
                                d.storage
                                    .read_ahead_kb
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "n/a".into()),
                            ),
                        );
                        kv(
                            ui,
                            "Cached Cap",
                            &d.ui
                                .max_cached_processes
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "default (32)".into()),
                        );
                        kv(
                            ui,
                            "Wi-Fi",
                            &format!(
                                "{} Mbps (RSSI {} dBm)",
                                d.wifi_link_mbps
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "n/a".into()),
                                d.wifi_rssi
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "n/a".into()),
                            ),
                        );
                    });

                ui.add_space(10.0);
                let ram_frac = if d.memory.total_mb > 0 {
                    (d.memory.used_mb as f32 / d.memory.total_mb as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.label(RichText::new("RAM").color(TEXT_MUTED).small());
                ui.add(
                    egui::ProgressBar::new(ram_frac)
                        .fill(if ram_frac > 0.80 {
                            RED
                        } else if ram_frac > 0.65 {
                            AMBER
                        } else {
                            ACCENT
                        })
                        .text(format!(
                            "{} / {} MB used ({} MB available)",
                            d.memory.used_mb, d.memory.total_mb, d.memory.available_mb
                        )),
                );

                ui.add_space(6.0);
                let zram_frac = if d.memory.swap_total_mb > 0 {
                    (d.memory.swap_used_mb as f32 / d.memory.swap_total_mb as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let zram_alg = d.memory.zram_comp_algorithm.as_deref().unwrap_or("swap");
                ui.label(
                    RichText::new(format!(
                        "ZRAM ({zram_alg}, swappiness={})",
                        d.memory
                            .swappiness
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "n/a".into())
                    ))
                    .color(TEXT_MUTED)
                    .small(),
                );
                ui.add(
                    egui::ProgressBar::new(zram_frac)
                        .fill(Color32::from_rgb(96, 165, 250))
                        .text(format!(
                            "{} / {} MB used",
                            d.memory.swap_used_mb, d.memory.swap_total_mb
                        )),
                );
            });

            card(&mut cols[1], |ui| {
                ui.label(
                    RichText::new(format!(
                        "Detected Bottlenecks ({})",
                        report.bottlenecks.len()
                    ))
                    .strong()
                    .size(15.0),
                );
                ui.add_space(6.0);

                if report.bottlenecks.is_empty() {
                    ui.label(
                        RichText::new("No major bottlenecks detected. System looks tuned.")
                            .color(GREEN),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(430.0)
                        .show(ui, |ui| {
                            for b in &report.bottlenecks {
                                let sev_color = match b.severity {
                                    Severity::High => RED,
                                    Severity::Warn => AMBER,
                                    Severity::Info => ACCENT,
                                };
                                let scope = if b.requires_root { "[root]" } else { "[adb]" };
                                egui::Frame::new()
                                    .fill(BG_DARK)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(format!("[{}]", b.severity.tag()))
                                                    .strong()
                                                    .color(sev_color),
                                            );
                                            ui.label(RichText::new(scope).color(TEXT_MUTED));
                                            ui.label(RichText::new(&b.title).strong());
                                        });
                                        ui.label(
                                            RichText::new(&b.detail).small().color(TEXT_MUTED),
                                        );
                                        ui.label(
                                            RichText::new(format!("Fix: {}", b.recommendation))
                                                .small()
                                                .color(Color32::LIGHT_GRAY),
                                        );
                                    });
                                ui.add_space(6.0);
                            }
                        });
                }
            });
        });
    }

    fn draw_optimize(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_root = self
            .report
            .as_ref()
            .is_some_and(|r| r.device.root.is_available());
        let connected = self.report.is_some();
        let busy = self.busy_message.is_some();
        let bloat_list = self
            .report
            .as_ref()
            .map(|r| r.bloat_packages.clone())
            .unwrap_or_default();
        let uncompiled_media: Vec<String> = self
            .all_apps
            .iter()
            .filter(|a| {
                a.is_media_app && a.dexopt_status != "speed" && a.dexopt_status != "everything"
            })
            .map(|a| a.package.clone())
            .collect();

        let mut pending_bloat_toggle: Option<(String, bool)> = None;
        let mut trigger_debloat_all = false;
        let mut trigger_restore_bloat = false;

        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                ui.label(RichText::new("Optimization Plan").strong().size(15.0));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Presets:").color(TEXT_MUTED));
                    if ui.button("Safe").clicked() {
                        self.apply_preset(OptimizeProfile::Safe);
                    }
                    if ui.button("Balanced").clicked() {
                        self.apply_preset(OptimizeProfile::Balanced);
                    }
                    if ui.button("Aggressive").clicked() {
                        self.apply_preset(OptimizeProfile::Aggressive);
                    }
                });
                ui.checkbox(
                    &mut self.toggles.dry_run,
                    "Dry run (preview actions without applying)",
                );

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Standard ADB Optimizations")
                        .strong()
                        .color(ACCENT),
                );
                ui.checkbox(
                    &mut self.toggles.disable_animations,
                    "Disable UI animations (window/transition/animator = 0)",
                );
                ui.checkbox(
                    &mut self.toggles.cap_cached_processes,
                    "Cap cached background processes (max_cached_processes = 8)",
                );
                ui.checkbox(
                    &mut self.toggles.clean_caches,
                    "Trim application caches safely (preserves logins)",
                );
                ui.checkbox(
                    &mut self.toggles.debloat_system,
                    "Disable enabled non-TV system packages (reversible)",
                );
                ui.checkbox(
                    &mut self.toggles.restrict_background_apps,
                    "Restrict background execution for idle 3rd-party apps",
                );
                ui.checkbox(
                    &mut self.toggles.aot_compile_uncompiled_media,
                    format!(
                        "AOT-compile {} uncompiled media/core app(s) (`speed`)",
                        uncompiled_media.len()
                    ),
                );

                ui.add_space(8.0);
                let root_title = if has_root {
                    "Root Kernel Optimizations (unlocked)"
                } else {
                    "Root Kernel Optimizations (requires root)"
                };
                ui.label(RichText::new(root_title).strong().color(if has_root {
                    GREEN
                } else {
                    TEXT_MUTED
                }));
                ui.add_enabled_ui(has_root, |ui| {
                    ui.checkbox(
                        &mut self.toggles.tune_io_scheduler,
                        "Switch eMMC I/O scheduler to noop/none + ra=256KB",
                    );
                    ui.checkbox(
                        &mut self.toggles.tune_cpu_governor,
                        "Tune CPU governor for TV remote responsiveness",
                    );
                    ui.checkbox(
                        &mut self.toggles.tune_vm_zram,
                        "Tune VM & ZRAM (swappiness=100, dirty_ratio=10)",
                    );
                    ui.checkbox(
                        &mut self.toggles.persist_magisk_boot,
                        "Install Magisk boot script (99_boxtune.sh)",
                    );
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let apply_label = if self.toggles.dry_run {
                        "Preview Selected"
                    } else {
                        "Apply Selected"
                    };
                    if ui
                        .add_enabled(
                            connected && !busy,
                            egui::Button::new(
                                RichText::new(apply_label).strong().color(Color32::BLACK),
                            )
                            .fill(ACCENT)
                            .min_size(Vec2::new(150.0, 30.0)),
                        )
                        .clicked()
                    {
                        let aot_list = if self.toggles.aot_compile_uncompiled_media {
                            uncompiled_media.clone()
                        } else {
                            Vec::new()
                        };
                        let plan = OptimizePlan {
                            disable_animations: self.toggles.disable_animations,
                            cap_cached_processes: self.toggles.cap_cached_processes,
                            clean_caches: self.toggles.clean_caches,
                            debloat_system: self.toggles.debloat_system,
                            restrict_background_apps: self.toggles.restrict_background_apps,
                            aot_compile_packages: aot_list,
                            tune_io_scheduler: has_root && self.toggles.tune_io_scheduler,
                            tune_cpu_governor: has_root && self.toggles.tune_cpu_governor,
                            tune_vm_zram: has_root && self.toggles.tune_vm_zram,
                            persist_magisk_boot: has_root && self.toggles.persist_magisk_boot,
                            dry_run: self.toggles.dry_run,
                        };
                        self.run_optimize_plan(ctx, plan, "Executing optimization plan...");
                        self.tab = GuiTab::Log;
                    }

                    let dry = self.toggles.dry_run;
                    if ui
                        .add_enabled(
                            connected && !busy,
                            egui::Button::new("Restore Defaults").min_size(Vec2::new(130.0, 30.0)),
                        )
                        .clicked()
                    {
                        if let Some(report) = self.report.clone() {
                            self.run_single_action(
                                ctx,
                                "Restoring default settings...",
                                move |adb, _| {
                                    restore_all_defaults(adb, &report.device, dry).unwrap_or_else(
                                        |e| {
                                            vec![ActionResult {
                                                step: "Restore defaults".to_string(),
                                                ok: false,
                                                skipped: false,
                                                dry_run: dry,
                                                detail: e.to_string(),
                                            }]
                                        },
                                    )
                                },
                            );
                            self.tab = GuiTab::Log;
                        }
                    }
                });
            });

            card(&mut cols[1], |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Reversible TV Debloat ({})", bloat_list.len()))
                            .strong()
                            .size(15.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                connected && !busy,
                                egui::Button::new("Restore All").small(),
                            )
                            .clicked()
                        {
                            trigger_restore_bloat = true;
                        }
                        if ui
                            .add_enabled(
                                connected && !busy,
                                egui::Button::new("Disable All").small(),
                            )
                            .clicked()
                        {
                            trigger_debloat_all = true;
                        }
                    });
                });
                ui.add_space(6.0);

                if bloat_list.is_empty() {
                    ui.label(
                        RichText::new(
                            "No known non-TV system bloat packages present on this device.",
                        )
                        .color(TEXT_MUTED),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(430.0)
                        .show(ui, |ui| {
                            egui::Grid::new("bloat_grid")
                                .striped(true)
                                .num_columns(3)
                                .spacing([8.0, 5.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Package").strong().color(ACCENT));
                                    ui.label(RichText::new("State").strong().color(ACCENT));
                                    ui.label(RichText::new("Action").strong().color(ACCENT));
                                    ui.end_row();
                                    for b in &bloat_list {
                                        ui.vertical(|ui| {
                                            ui.label(&b.package);
                                            ui.label(
                                                RichText::new(&b.description)
                                                    .small()
                                                    .color(TEXT_MUTED),
                                            );
                                        });
                                        if b.enabled {
                                            ui.label(RichText::new("enabled").color(AMBER));
                                            if ui
                                                .add_enabled(
                                                    !busy,
                                                    egui::Button::new("Disable").small(),
                                                )
                                                .clicked()
                                            {
                                                pending_bloat_toggle =
                                                    Some((b.package.clone(), false));
                                            }
                                        } else {
                                            ui.label(RichText::new("disabled").color(GREEN));
                                            if ui
                                                .add_enabled(
                                                    !busy,
                                                    egui::Button::new("Enable").small(),
                                                )
                                                .clicked()
                                            {
                                                pending_bloat_toggle =
                                                    Some((b.package.clone(), true));
                                            }
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
        });

        let dry = self.toggles.dry_run;
        if let Some((pkg, enable)) = pending_bloat_toggle {
            let label = if enable {
                format!("Enabling {pkg}...")
            } else {
                format!("Disabling {pkg}...")
            };
            self.run_single_action(ctx, &label, move |adb, _| {
                vec![set_package_enabled(adb, &pkg, enable, dry)]
            });
        } else if trigger_debloat_all {
            self.run_single_action(ctx, "Disabling non-TV bloat packages...", move |adb, _| {
                vec![apply_safe_debloat(adb, dry)]
            });
        } else if trigger_restore_bloat {
            self.run_single_action(ctx, "Re-enabling debloated packages...", move |adb, _| {
                vec![restore_safe_debloat(adb, dry)]
            });
        }
    }

    fn draw_apps(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy_message.is_some();
        let apps = self.all_apps.clone();
        let uncompiled_media: Vec<String> = apps
            .iter()
            .filter(|a| {
                a.is_media_app && a.dexopt_status != "speed" && a.dexopt_status != "everything"
            })
            .map(|a| a.package.clone())
            .collect();

        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Filter:").color(TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.app_filter)
                        .hint_text("Search package name...")
                        .desired_width(240.0),
                );
                ui.label(
                    RichText::new(format!("{} package(s)", apps.len()))
                        .small()
                        .color(TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !uncompiled_media.is_empty()
                        && ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(format!(
                                    "Compile {} Uncompiled Media Apps",
                                    uncompiled_media.len()
                                )),
                            )
                            .clicked()
                    {
                        let list = uncompiled_media.clone();
                        self.run_single_action(
                            ctx,
                            "AOT-compiling uncompiled media apps (may take several minutes)...",
                            move |adb, _| {
                                list.into_iter()
                                    .map(|p| compile_package(adb, &p, "speed", false))
                                    .collect()
                            },
                        );
                    }
                });
            });
            ui.add_space(8.0);

            let needle = self.app_filter.trim().to_lowercase();
            let mut pending: Option<(&'static str, String, bool)> = None;

            egui::ScrollArea::vertical()
                .max_height(460.0)
                .show(ui, |ui| {
                    egui::Grid::new("apps_grid")
                        .striped(true)
                        .num_columns(6)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Package").strong().color(ACCENT));
                            ui.label(RichText::new("ART Dexopt").strong().color(ACCENT));
                            ui.label(RichText::new("Cache").strong().color(ACCENT));
                            ui.label(RichText::new("Background").strong().color(ACCENT));
                            ui.label(RichText::new("Doze").strong().color(ACCENT));
                            ui.label(RichText::new("Actions").strong().color(ACCENT));
                            ui.end_row();

                            for app in &apps {
                                if !needle.is_empty()
                                    && !app.package.to_lowercase().contains(&needle)
                                {
                                    continue;
                                }
                                let pkg_color = if app.is_media_app {
                                    Color32::WHITE
                                } else {
                                    Color32::LIGHT_GRAY
                                };
                                ui.label(RichText::new(&app.package).color(pkg_color));

                                let dex_color = if app.dexopt_status == "speed"
                                    || app.dexopt_status == "everything"
                                {
                                    GREEN
                                } else if app.is_media_app {
                                    AMBER
                                } else {
                                    TEXT_MUTED
                                };
                                ui.label(RichText::new(&app.dexopt_status).color(dex_color));

                                let cache = app
                                    .cache_kb
                                    .map(|kb| {
                                        if kb >= 1024 {
                                            format!("{:.1} MB", kb as f64 / 1024.0)
                                        } else {
                                            format!("{kb} KB")
                                        }
                                    })
                                    .unwrap_or_else(|| "n/a".into());
                                ui.label(cache);

                                let bg_text = if app.background_restricted {
                                    RichText::new("restricted").color(AMBER)
                                } else {
                                    RichText::new("allowed").color(GREEN)
                                };
                                ui.label(bg_text);

                                let doze_text = if app.doze_whitelisted {
                                    RichText::new("whitelisted").color(GREEN)
                                } else {
                                    RichText::new("default").color(TEXT_MUTED)
                                };
                                ui.label(doze_text);

                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("AOT").small())
                                        .clicked()
                                    {
                                        pending = Some(("compile", app.package.clone(), false));
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Cache").small())
                                        .clicked()
                                    {
                                        pending = Some(("clean", app.package.clone(), false));
                                    }
                                    let bg_btn = if app.background_restricted {
                                        "Allow Bg"
                                    } else {
                                        "Limit Bg"
                                    };
                                    if ui
                                        .add_enabled(!busy, egui::Button::new(bg_btn).small())
                                        .clicked()
                                    {
                                        pending = Some((
                                            "bg",
                                            app.package.clone(),
                                            !app.background_restricted,
                                        ));
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Prio").small())
                                        .clicked()
                                    {
                                        pending = Some(("prio", app.package.clone(), false));
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Launch").small())
                                        .clicked()
                                    {
                                        pending = Some(("launch", app.package.clone(), false));
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Stop").small())
                                        .clicked()
                                    {
                                        pending = Some(("stop", app.package.clone(), false));
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });

            if let Some((action, pkg, flag)) = pending {
                match action {
                    "compile" => {
                        let msg = format!(
                            "AOT-compiling {pkg} (speed) -- may take 1-4 minutes on budget SoCs..."
                        );
                        self.run_single_action(ctx, &msg, move |adb, _| {
                            vec![compile_package(adb, &pkg, "speed", false)]
                        });
                    }
                    "clean" => {
                        let msg = format!("Clearing cache for {pkg}...");
                        self.run_single_action(ctx, &msg, move |adb, root| {
                            vec![clean_caches(adb, root, Some(&pkg), false)]
                        });
                    }
                    "bg" => {
                        let msg = format!("Updating background policy for {pkg}...");
                        self.run_single_action(ctx, &msg, move |adb, _| {
                            vec![set_background_restriction(adb, &pkg, flag, false)]
                        });
                    }
                    "prio" => {
                        let msg = format!("Prioritizing {pkg}...");
                        self.run_single_action(ctx, &msg, move |adb, _| {
                            vec![prioritize_package(adb, &pkg, false)]
                        });
                    }
                    "launch" => {
                        let msg = format!("Launching {pkg} on TV...");
                        self.run_single_action(ctx, &msg, move |adb, _| {
                            vec![launch_package(adb, &pkg, false)]
                        });
                    }
                    "stop" => {
                        let msg = format!("Stopping {pkg}...");
                        self.run_single_action(ctx, &msg, move |adb, _| {
                            vec![force_stop_package(adb, &pkg, false)]
                        });
                    }
                    _ => {}
                }
            }
        });
    }

    fn draw_benchmark(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy_message.is_some();
        let connected = self.report.is_some();

        if self.auto_refresh_procs
            && connected
            && !busy
            && self.last_proc_refresh.elapsed() >= Duration::from_secs(3)
        {
            self.refresh_processes_light(ctx);
        }
        if self.auto_refresh_procs {
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        let installed_pkgs: Vec<String> = self.all_apps.iter().map(|a| a.package.clone()).collect();
        let mut stop_proc_pkg: Option<String> = None;

        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                ui.label(
                    RichText::new("App Frame Benchmark (gfxinfo)")
                        .strong()
                        .size(15.0),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("bench_pkg_picker")
                        .selected_text(if self.bench_pkg.is_empty() {
                            "Select installed app"
                        } else {
                            &self.bench_pkg
                        })
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for p in &installed_pkgs {
                                if ui.selectable_label(&self.bench_pkg == p, p).clicked() {
                                    self.bench_pkg = p.clone();
                                }
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.bench_pkg)
                            .hint_text("or type package name")
                            .desired_width(165.0),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(connected && !busy, egui::Button::new("Run Benchmark"))
                        .clicked()
                    {
                        self.run_benchmark(ctx);
                    }
                    if ui
                        .add_enabled(connected && !busy, egui::Button::new("Reset Counters"))
                        .clicked()
                    {
                        let pkg = self.bench_pkg.trim().to_string();
                        if !pkg.is_empty() {
                            self.run_single_action(
                                ctx,
                                &format!("Resetting gfxinfo for {pkg}..."),
                                move |adb, _| vec![reset_gfxinfo(adb, &pkg)],
                            );
                        }
                    }
                    if ui
                        .add_enabled(connected && !busy, egui::Button::new("Launch App"))
                        .clicked()
                    {
                        let pkg = self.bench_pkg.trim().to_string();
                        if !pkg.is_empty() {
                            self.run_single_action(
                                ctx,
                                &format!("Launching {pkg}..."),
                                move |adb, _| vec![launch_package(adb, &pkg, false)],
                            );
                        }
                    }
                });
                ui.add_space(10.0);

                if let Some(s) = &self.bench_stats {
                    egui::Grid::new("bench_grid")
                        .num_columns(2)
                        .spacing([14.0, 5.0])
                        .show(ui, |ui| {
                            kv(ui, "Package", &s.package);
                            kv(ui, "Frames rendered", &s.total_frames.to_string());
                            kv(
                                ui,
                                "Janky frames",
                                &format!("{} ({:.2}%)", s.janky_frames, s.janky_pct),
                            );
                            kv(ui, "50th percentile", &format!("{} ms", s.p50_ms));
                            kv(ui, "90th percentile", &format!("{} ms", s.p90_ms));
                            kv(ui, "95th percentile", &format!("{} ms", s.p95_ms));
                            kv(ui, "99th percentile", &format!("{} ms", s.p99_ms));
                            kv(ui, "Slow UI thread", &s.slow_ui_thread.to_string());
                            kv(ui, "Slow draw cmds", &s.slow_draw_commands.to_string());
                            kv(ui, "Slow bitmaps", &s.slow_bitmap_uploads.to_string());
                            kv(ui, "Missed Vsync", &s.missed_vsync.to_string());
                            if let Some(pss) = s.total_pss_mb {
                                kv(ui, "Total PSS", &format!("{pss:.1} MB"));
                            }
                            if let Some(views) = s.views {
                                kv(ui, "Active Views", &views.to_string());
                            }
                        });
                } else {
                    ui.label(
                        RichText::new(
                            "Select an app, optionally Reset Counters, navigate on the TV, and click Run Benchmark.",
                        )
                        .color(TEXT_MUTED),
                    );
                }
            });

            card(&mut cols[1], |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Top Memory Consumers (PSS)")
                            .strong()
                            .size(15.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut self.auto_refresh_procs, "Auto (3s)");
                        if ui
                            .add_enabled(connected && !busy, egui::Button::new("Refresh").small())
                            .clicked()
                        {
                            self.refresh_processes_light(ctx);
                        }
                    });
                });
                ui.add_space(6.0);
                if let Some(r) = &self.report {
                    ui.label(
                        RichText::new(format!(
                            "Load: {}  |  Active: {}",
                            r.device.cpu.load_avg.as_deref().unwrap_or("n/a"),
                            r.device.foreground_app.as_deref().unwrap_or("n/a")
                        ))
                        .small()
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(400.0)
                        .show(ui, |ui| {
                            egui::Grid::new("proc_grid")
                                .striped(true)
                                .num_columns(4)
                                .spacing([10.0, 5.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("PID").strong().color(ACCENT));
                                    ui.label(RichText::new("PSS").strong().color(ACCENT));
                                    ui.label(RichText::new("Process").strong().color(ACCENT));
                                    ui.label(RichText::new("Action").strong().color(ACCENT));
                                    ui.end_row();
                                    for p in &r.top_processes {
                                        ui.label(p.pid.to_string());
                                        ui.label(format!("{:.1} MB", p.pss_mb));
                                        ui.label(&p.name);
                                        let base_pkg = p.name.split(':').next().unwrap_or("");
                                        if is_valid_package_name(base_pkg)
                                            && base_pkg != "com.android.systemui"
                                            && r.device.active_launcher.as_deref() != Some(base_pkg)
                                        {
                                            if ui
                                                .add_enabled(
                                                    !busy,
                                                    egui::Button::new("Stop").small(),
                                                )
                                                .clicked()
                                            {
                                                stop_proc_pkg = Some(base_pkg.to_string());
                                            }
                                        } else {
                                            ui.label("");
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
        });

        if let Some(pkg) = stop_proc_pkg {
            self.run_single_action(ctx, &format!("Stopping {pkg}..."), move |adb, _| {
                vec![force_stop_package(adb, &pkg, false)]
            });
        }
    }

    fn draw_log(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Action Log ({})", self.logs.len()))
                        .strong()
                        .size(15.0),
                );
                if ui.button("Clear Log").clicked() {
                    self.logs.clear();
                }
            });
            ui.add_space(8.0);
            if self.logs.is_empty() {
                ui.label(RichText::new("No actions executed yet.").color(TEXT_MUTED));
            } else {
                egui::ScrollArea::vertical()
                    .max_height(460.0)
                    .show(ui, |ui| {
                        for r in self.logs.iter().rev() {
                            let (tag, color) = if r.dry_run {
                                ("DRY-RUN", ACCENT)
                            } else if r.skipped {
                                ("SKIPPED", TEXT_MUTED)
                            } else if r.ok {
                                ("OK", GREEN)
                            } else {
                                ("FAILED", RED)
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(format!("[{tag}]")).strong().color(color));
                                ui.label(RichText::new(format!("{}:", r.step)).strong());
                                ui.label(&r.detail);
                            });
                            ui.add_space(3.0);
                        }
                    });
            }
        });
    }
}

impl eframe::App for BoxtuneGui {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        self.draw_top_bar(ctx);
        self.draw_status_bar(ctx);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_DARK)
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| match self.tab {
                GuiTab::Overview => self.draw_overview(ui, ctx),
                GuiTab::Optimize => self.draw_optimize(ui, ctx),
                GuiTab::Apps => self.draw_apps(ui, ctx),
                GuiTab::Benchmark => self.draw_benchmark(ui, ctx),
                GuiTab::Log => self.draw_log(ui),
            });
    }
}

fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(12))
        .show(ui, add_contents);
}

fn kv(ui: &mut egui::Ui, k: &str, v: &str) {
    ui.label(RichText::new(k).color(TEXT_MUTED));
    ui.label(v);
    ui.end_row();
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_DARK;
    visuals.window_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 35, 48);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 49, 66);
    visuals.widgets.active.bg_fill = Color32::from_rgb(52, 62, 84);
    visuals.selection.bg_fill = Color32::from_rgb(28, 78, 108);
    ctx.set_visuals(visuals);
}

fn parse_adb_path_arg() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--adb-path" {
            return args.next().map(PathBuf::from);
        } else if let Some(val) = arg.strip_prefix("--adb-path=") {
            return Some(PathBuf::from(val));
        }
    }
    None
}

fn main() -> eframe::Result<()> {
    let adb_path = parse_adb_path_arg();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("boxtune v{}", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1140.0, 710.0])
            .with_min_inner_size([880.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "boxtune",
        options,
        Box::new(move |cc| Ok(Box::new(BoxtuneGui::new(cc, adb_path)))),
    )
}
