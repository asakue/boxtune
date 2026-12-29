use std::io;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Gauge, List, ListItem, Paragraph, Row, Table, Tabs, Wrap,
};
use ratatui::{Frame, Terminal};

use boxtune::adb::AdbClient;
use boxtune::diagnostics::{
    collect_device_snapshot, collect_installed_apps, collect_top_processes, run_diagnostics,
};
use boxtune::models::{ActionResult, AppInfo, DiagnosticReport, Severity};
use boxtune::optimizer::{
    clean_caches, compile_package, execute_plan, force_stop_package, launch_package,
    prioritize_package, restore_all_defaults, set_background_restriction, OptimizePlan,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Optimize,
    Apps,
    Monitor,
    Log,
}

impl Tab {
    const ALL: [Tab; 5] = [
        Tab::Dashboard,
        Tab::Optimize,
        Tab::Apps,
        Tab::Monitor,
        Tab::Log,
    ];

    fn index(self) -> usize {
        match self {
            Tab::Dashboard => 0,
            Tab::Optimize => 1,
            Tab::Apps => 2,
            Tab::Monitor => 3,
            Tab::Log => 4,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "1:Dashboard",
            Tab::Optimize => "2:Optimize",
            Tab::Apps => "3:Apps/AOT",
            Tab::Monitor => "4:Monitor",
            Tab::Log => "5:Log & Rollback",
        }
    }

    fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

struct OptToggle {
    key: &'static str,
    label: &'static str,
    requires_root: bool,
    enabled: bool,
}

struct AppState {
    adb: AdbClient,
    report: DiagnosticReport,
    all_apps: Vec<AppInfo>,
    tab: Tab,
    toggles: Vec<OptToggle>,
    opt_cursor: usize,
    app_cursor: usize,
    logs: Vec<ActionResult>,
    status: String,
    last_refresh: Instant,
}

impl AppState {
    fn new(adb: AdbClient) -> Result<Self> {
        let report = run_diagnostics(&adb)?;
        let root = report.device.root;
        let all_apps =
            collect_installed_apps(&adb, root, report.device.active_launcher.as_deref(), false);
        let has_root = root.is_available();

        let toggles = vec![
            OptToggle {
                key: "animations",
                label: "Disable UI animations (window/transition/animator = 0)",
                requires_root: false,
                enabled: true,
            },
            OptToggle {
                key: "cached_procs",
                label: "Cap cached background processes (max_cached_processes = 8)",
                requires_root: false,
                enabled: true,
            },
            OptToggle {
                key: "clean_cache",
                label: "Trim application caches safely (preserves logins/data)",
                requires_root: false,
                enabled: true,
            },
            OptToggle {
                key: "debloat",
                label: "Disable unused non-TV system packages (reversible)",
                requires_root: false,
                enabled: true,
            },
            OptToggle {
                key: "restrict_bg",
                label: "Restrict background execution for idle 3rd-party apps",
                requires_root: false,
                enabled: true,
            },
            OptToggle {
                key: "aot_media",
                label: "AOT-compile uncompiled media/core apps (speed mode)",
                requires_root: false,
                enabled: false,
            },
            OptToggle {
                key: "io_sched",
                label: "Switch eMMC I/O scheduler to noop/none + read_ahead=256KB",
                requires_root: true,
                enabled: has_root,
            },
            OptToggle {
                key: "cpu_gov",
                label: "Tune CPU governor for fast TV remote responsiveness",
                requires_root: true,
                enabled: has_root,
            },
            OptToggle {
                key: "vm_zram",
                label: "Tune VM/ZRAM (swappiness=100, dirty_ratio=10, vfs=60)",
                requires_root: true,
                enabled: has_root,
            },
            OptToggle {
                key: "persist",
                label: "Install Magisk boot script (/data/adb/service.d/99_boxtune.sh)",
                requires_root: true,
                enabled: false,
            },
        ];

        Ok(Self {
            adb,
            report,
            all_apps,
            tab: Tab::Dashboard,
            toggles,
            opt_cursor: 0,
            app_cursor: 0,
            logs: Vec::new(),
            status: "Connected. Press 1-5/Tab to navigate, r to refresh, q to quit.".to_string(),
            last_refresh: Instant::now(),
        })
    }

    fn refresh(&mut self) {
        self.status = "Refreshing telemetry...".to_string();
        match run_diagnostics(&self.adb) {
            Ok(report) => {
                let root = report.device.root;
                self.all_apps = collect_installed_apps(
                    &self.adb,
                    root,
                    report.device.active_launcher.as_deref(),
                    false,
                );
                if self.app_cursor >= self.all_apps.len() && !self.all_apps.is_empty() {
                    self.app_cursor = self.all_apps.len() - 1;
                }
                self.report = report;
                self.last_refresh = Instant::now();
                self.status = "Telemetry refreshed.".to_string();
            }
            Err(e) => {
                self.status = format!("Refresh failed: {e}");
            }
        }
    }

    fn refresh_monitor_light(&mut self) {
        if let Ok(snap) = collect_device_snapshot(&self.adb) {
            self.report.device = snap;
            self.report.top_processes = collect_top_processes(&self.adb, 15);
            self.last_refresh = Instant::now();
        }
    }

    fn toggle_selected_opt(&mut self) {
        let has_root = self.report.device.root.is_available();
        if let Some(item) = self.toggles.get_mut(self.opt_cursor) {
            if item.requires_root && !has_root {
                self.status = "This option requires root access on the TV box.".to_string();
                return;
            }
            item.enabled = !item.enabled;
        }
    }

    fn run_selected_optimizations(&mut self) {
        let is_on = |k: &str| {
            self.toggles
                .iter()
                .find(|t| t.key == k)
                .map(|t| t.enabled)
                .unwrap_or(false)
        };
        let aot_packages = if is_on("aot_media") {
            self.all_apps
                .iter()
                .filter(|a| {
                    a.is_media_app && a.dexopt_status != "speed" && a.dexopt_status != "everything"
                })
                .map(|a| a.package.clone())
                .collect()
        } else {
            Vec::new()
        };
        let plan = OptimizePlan {
            disable_animations: is_on("animations"),
            cap_cached_processes: is_on("cached_procs"),
            clean_caches: is_on("clean_cache"),
            debloat_system: is_on("debloat"),
            restrict_background_apps: is_on("restrict_bg"),
            aot_compile_packages: aot_packages,
            tune_io_scheduler: is_on("io_sched"),
            tune_cpu_governor: is_on("cpu_gov"),
            tune_vm_zram: is_on("vm_zram"),
            persist_magisk_boot: is_on("persist"),
            dry_run: false,
        };
        let res = execute_plan(&self.adb, &self.report.device, &plan);
        let ok_count = res.iter().filter(|r| r.ok && !r.skipped).count();
        let fail_count = res.iter().filter(|r| !r.ok).count();
        self.logs.extend(res);
        self.refresh();
        self.tab = Tab::Log;
        self.status = format!("Optimization finished: {ok_count} applied, {fail_count} failed.");
    }

    fn run_restore(&mut self) {
        match restore_all_defaults(&self.adb, &self.report.device, false) {
            Ok(res) => {
                self.logs.extend(res);
                self.refresh();
                self.status =
                    "Restored default settings and re-enabled disabled packages.".to_string();
            }
            Err(e) => {
                self.status = format!("Restore failed: {e}");
            }
        }
    }

    fn handle_app_action(&mut self, action: char) {
        let Some(app) = self.all_apps.get(self.app_cursor).cloned() else {
            return;
        };
        let pkg = app.package;
        let root = self.report.device.root;
        match action {
            'c' => {
                let res = compile_package(&self.adb, &pkg, "speed", false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
                self.refresh();
            }
            'x' => {
                let res = clean_caches(&self.adb, root, Some(&pkg), false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
                self.refresh();
            }
            'b' => {
                let res =
                    set_background_restriction(&self.adb, &pkg, !app.background_restricted, false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
                self.refresh();
            }
            'w' => {
                let res = prioritize_package(&self.adb, &pkg, false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
                self.refresh();
            }
            'l' => {
                let res = launch_package(&self.adb, &pkg, false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
            }
            'f' => {
                let res = force_stop_package(&self.adb, &pkg, false);
                self.status = format!("{}: {}", res.step, res.detail);
                self.logs.push(res);
            }
            _ => {}
        }
    }
}

pub fn run_tui(adb: AdbClient) -> Result<()> {
    let mut state = AppState::new(adb)?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = event_loop(&mut terminal, &mut state);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
) -> Result<()> {
    loop {
        terminal.draw(|f| draw_ui(f, state))?;

        if state.tab == Tab::Monitor && state.last_refresh.elapsed() >= Duration::from_secs(3) {
            state.refresh_monitor_light();
        }

        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Tab | KeyCode::Right => state.tab = state.tab.next(),
                    KeyCode::BackTab | KeyCode::Left => state.tab = state.tab.prev(),
                    KeyCode::Char('1') => state.tab = Tab::Dashboard,
                    KeyCode::Char('2') => state.tab = Tab::Optimize,
                    KeyCode::Char('3') => state.tab = Tab::Apps,
                    KeyCode::Char('4') => state.tab = Tab::Monitor,
                    KeyCode::Char('5') => state.tab = Tab::Log,
                    KeyCode::Char('r') => state.refresh(),
                    KeyCode::Up | KeyCode::Char('k') if state.tab == Tab::Optimize => {
                        state.opt_cursor = state.opt_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') if state.tab == Tab::Optimize => {
                        if state.opt_cursor + 1 < state.toggles.len() {
                            state.opt_cursor += 1;
                        }
                    }
                    KeyCode::Char(' ') if state.tab == Tab::Optimize => {
                        state.toggle_selected_opt();
                    }
                    KeyCode::Enter if state.tab == Tab::Optimize => {
                        state.status = "Applying selected optimizations...".to_string();
                        terminal.draw(|f| draw_ui(f, state))?;
                        state.run_selected_optimizations();
                    }
                    KeyCode::Up | KeyCode::Char('k') if state.tab == Tab::Apps => {
                        state.app_cursor = state.app_cursor.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') if state.tab == Tab::Apps => {
                        if state.app_cursor + 1 < state.all_apps.len() {
                            state.app_cursor += 1;
                        }
                    }
                    KeyCode::Char(c @ ('c' | 'x' | 'b' | 'w' | 'l' | 'f'))
                        if state.tab == Tab::Apps =>
                    {
                        if c == 'c' {
                            state.status =
                                "AOT-compiling package (may take 1-4 minutes on budget SoCs)..."
                                    .to_string();
                            terminal.draw(|f| draw_ui(f, state))?;
                        }
                        state.handle_app_action(c);
                    }
                    KeyCode::Char('R') if state.tab == Tab::Log => {
                        state.status = "Restoring defaults...".to_string();
                        terminal.draw(|f| draw_ui(f, state))?;
                        state.run_restore();
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn draw_ui(f: &mut Frame, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(3),
        ])
        .split(f.area());

    draw_header(f, chunks[0], state);
    draw_tabs(f, chunks[1], state.tab);

    match state.tab {
        Tab::Dashboard => draw_dashboard(f, chunks[2], state),
        Tab::Optimize => draw_optimize(f, chunks[2], state),
        Tab::Apps => draw_apps(f, chunks[2], state),
        Tab::Monitor => draw_monitor(f, chunks[2], state),
        Tab::Log => draw_log(f, chunks[2], state),
    }

    draw_footer(f, chunks[3], state);
}

fn draw_header(f: &mut Frame, area: Rect, state: &AppState) {
    let d = &state.report.device;
    let temp = d
        .cpu
        .temp_c
        .map(|t| format!("{t:.1} C"))
        .unwrap_or_else(|| "n/a".to_string());
    let sched = d.storage.io_scheduler.as_deref().unwrap_or("n/a");
    let root_color = if d.root.is_available() {
        Color::Green
    } else {
        Color::Yellow
    };

    let line = Line::from(vec![
        Span::styled(
            format!(" boxtune v{} ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  {}  |  Android {} (API {})  |  {} ({})  |  ",
            d.model, d.android_version, d.sdk_int, d.hardware, d.abi
        )),
        Span::styled(
            d.root.label(),
            Style::default().fg(root_color).add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  |  Temp: {temp}  |  I/O: {sched}")),
    ]);

    let block = Block::default().borders(Borders::ALL).title("Device");
    f.render_widget(Paragraph::new(line).block(block), area);
}

fn draw_tabs(f: &mut Frame, area: Rect, active: Tab) {
    let titles: Vec<Line> = Tab::ALL.iter().map(|t| Line::from(t.title())).collect();
    let tabs = Tabs::new(titles)
        .block(Block::default().borders(Borders::ALL))
        .select(active.index())
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_widget(tabs, area);
}

fn draw_dashboard(f: &mut Frame, area: Rect, state: &AppState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(area);

    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(6),
        ])
        .split(cols[0]);

    let d = &state.report.device;
    let ram_pct = (d.memory.used_mb * 100)
        .checked_div(d.memory.total_mb)
        .unwrap_or(0)
        .min(100) as u16;
    let ram_gauge = Gauge::default()
        .block(Block::default().borders(Borders::ALL).title("RAM"))
        .gauge_style(Style::default().fg(if ram_pct > 80 {
            Color::Red
        } else if ram_pct > 65 {
            Color::Yellow
        } else {
            Color::Cyan
        }))
        .percent(ram_pct)
        .label(format!(
            "{} / {} MB used ({} MB avail)",
            d.memory.used_mb, d.memory.total_mb, d.memory.available_mb
        ));
    f.render_widget(ram_gauge, left[0]);

    let zram_pct = (d.memory.swap_used_mb * 100)
        .checked_div(d.memory.swap_total_mb)
        .unwrap_or(0)
        .min(100) as u16;
    let zram_alg = d.memory.zram_comp_algorithm.as_deref().unwrap_or("swap");
    let zram_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("ZRAM ({zram_alg})")),
        )
        .gauge_style(Style::default().fg(Color::Blue))
        .percent(zram_pct)
        .label(format!(
            "{} / {} MB  |  swappiness={}",
            d.memory.swap_used_mb,
            d.memory.swap_total_mb,
            d.memory
                .swappiness
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into())
        ));
    f.render_widget(zram_gauge, left[1]);

    let summary_lines = vec![
        Line::from(format!("Serial:       {}", d.serial)),
        Line::from(format!("Kernel:       {}", d.kernel)),
        Line::from(format!(
            "Foreground:   {}",
            d.foreground_app.as_deref().unwrap_or("n/a")
        )),
        Line::from(format!(
            "Launcher:     {}",
            d.active_launcher.as_deref().unwrap_or("n/a")
        )),
        Line::from(format!(
            "Display:      {} @ {} dpi",
            d.ui.display_size.as_deref().unwrap_or("n/a"),
            d.ui.display_density.as_deref().unwrap_or("n/a")
        )),
        Line::from(format!(
            "CPU:          {} ({}/{} MHz)",
            d.cpu.governor.as_deref().unwrap_or("n/a"),
            d.cpu
                .cur_freq_mhz
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".into()),
            d.cpu
                .max_freq_mhz
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".into()),
        )),
        Line::from(format!(
            "Storage:      {} used / {} ({}%)",
            d.storage.data_used, d.storage.data_total, d.storage.data_use_pct
        )),
        Line::from(format!(
            "Animations:   win={} trans={} anim={}",
            d.ui.window_animation_scale.unwrap_or(1.0),
            d.ui.transition_animation_scale.unwrap_or(1.0),
            d.ui.animator_duration_scale.unwrap_or(1.0),
        )),
        Line::from(format!(
            "Cached cap:   {}",
            d.ui.max_cached_processes
                .map(|v| v.to_string())
                .unwrap_or_else(|| "default (32)".into())
        )),
        Line::from(format!(
            "Wi-Fi:        {} Mbps (RSSI {} dBm)",
            d.wifi_link_mbps
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into()),
            d.wifi_rssi
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into()),
        )),
    ];
    let info = Paragraph::new(summary_lines)
        .block(Block::default().borders(Borders::ALL).title("System State"))
        .wrap(Wrap { trim: true });
    f.render_widget(info, left[2]);

    let items: Vec<ListItem> = if state.report.bottlenecks.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "No major bottlenecks detected.",
            Style::default().fg(Color::Green),
        )))]
    } else {
        state
            .report
            .bottlenecks
            .iter()
            .map(|b| {
                let color = match b.severity {
                    Severity::High => Color::Red,
                    Severity::Warn => Color::Yellow,
                    Severity::Info => Color::Cyan,
                };
                let scope = if b.requires_root { "[root]" } else { "[adb]" };
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(
                            format!("[{}] ", b.severity.tag()),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{scope} "), Style::default().fg(Color::DarkGray)),
                        Span::styled(&b.title, Style::default().add_modifier(Modifier::BOLD)),
                    ]),
                    Line::from(Span::styled(
                        format!("    {}", b.recommendation),
                        Style::default().fg(Color::Gray),
                    )),
                ])
            })
            .collect()
    };

    let list = List::new(items).block(Block::default().borders(Borders::ALL).title(format!(
        "Detected Bottlenecks ({})",
        state.report.bottlenecks.len()
    )));
    f.render_widget(list, cols[1]);
}

fn draw_optimize(f: &mut Frame, area: Rect, state: &AppState) {
    let has_root = state.report.device.root.is_available();
    let items: Vec<ListItem> = state
        .toggles
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let mark = if t.enabled { "[x]" } else { "[ ]" };
            let badge = if t.requires_root { "[root]" } else { "[adb] " };
            let locked = t.requires_root && !has_root;
            let mut style = if idx == state.opt_cursor {
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if locked {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default()
            };
            if t.enabled && idx != state.opt_cursor {
                style = style.fg(Color::Green);
            }
            let suffix = if locked { " (root required)" } else { "" };
            ListItem::new(Line::from(format!(" {mark} {badge} {}{suffix}", t.label))).style(style)
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Optimization Checklist (Space: toggle, Enter: apply selected)"),
    );
    f.render_widget(list, area);
}

fn draw_apps(f: &mut Frame, area: Rect, state: &AppState) {
    let header = Row::new(["Package", "Dexopt", "Cache", "Bg Limit", "Doze"]).style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = state
        .all_apps
        .iter()
        .enumerate()
        .map(|(idx, app)| {
            let cache_str = app
                .cache_kb
                .map(|kb| {
                    if kb >= 1024 {
                        format!("{:.1} MB", kb as f64 / 1024.0)
                    } else {
                        format!("{kb} KB")
                    }
                })
                .unwrap_or_else(|| "n/a".to_string());
            let bg = if app.background_restricted {
                "restricted"
            } else {
                "allowed"
            };
            let doze = if app.doze_whitelisted {
                "whitelisted"
            } else {
                "default"
            };
            let style = if idx == state.app_cursor {
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if app.dexopt_status == "speed" {
                Style::default().fg(Color::Green)
            } else if app.is_media_app {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            Row::new([
                Cell::from(app.package.clone()),
                Cell::from(app.dexopt_status.clone()),
                Cell::from(cache_str),
                Cell::from(bg),
                Cell::from(doze),
            ])
            .style(style)
        })
        .collect();

    let table =
        Table::new(
            rows,
            [
                Constraint::Percentage(42),
                Constraint::Percentage(18),
                Constraint::Percentage(14),
                Constraint::Percentage(13),
                Constraint::Percentage(13),
            ],
        )
        .header(header)
        .block(Block::default().borders(Borders::ALL).title(
            "Apps & ART AOT (c: compile, x: cache, b: bg, w: prioritize, l: launch, f: stop)",
        ));

    f.render_widget(table, area);
}

fn draw_monitor(f: &mut Frame, area: Rect, state: &AppState) {
    let header = Row::new(["PID", "PSS Memory", "Process"]).style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = state
        .report
        .top_processes
        .iter()
        .map(|p| {
            Row::new([
                Cell::from(p.pid.to_string()),
                Cell::from(format!("{:.1} MB", p.pss_mb)),
                Cell::from(p.name.clone()),
            ])
        })
        .collect();

    let load = state.report.device.cpu.load_avg.as_deref().unwrap_or("n/a");
    let fg = state
        .report
        .device
        .foreground_app
        .as_deref()
        .unwrap_or("n/a");
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(14),
            Constraint::Min(20),
        ],
    )
    .header(header)
    .block(Block::default().borders(Borders::ALL).title(format!(
        "Live Top Processes by PSS (auto-refresh 3s | Load: {load} | Active: {fg})"
    )));

    f.render_widget(table, area);
}

fn draw_log(f: &mut Frame, area: Rect, state: &AppState) {
    let items: Vec<ListItem> = if state.logs.is_empty() {
        vec![ListItem::new(
            "No actions executed yet. Press Shift+R here to restore default TV box settings.",
        )]
    } else {
        state
            .logs
            .iter()
            .rev()
            .map(|r| {
                let (tag, color) = if r.dry_run {
                    ("DRY ", Color::Cyan)
                } else if r.skipped {
                    ("SKIP", Color::DarkGray)
                } else if r.ok {
                    ("OK  ", Color::Green)
                } else {
                    ("FAIL", Color::Red)
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("[{tag}] "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{}: ", r.step),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(&r.detail),
                ]))
            })
            .collect()
    };

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Action Log (Shift+R: Restore defaults)"),
    );
    f.render_widget(list, area);
}

fn draw_footer(f: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default().borders(Borders::ALL).title("Status");
    f.render_widget(
        Paragraph::new(format!(" {}", state.status)).block(block),
        area,
    );
}
