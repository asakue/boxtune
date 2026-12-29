use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RootAccess {
    None,
    AdbRoot,
    Su,
}

impl RootAccess {
    pub fn is_available(self) -> bool {
        !matches!(self, RootAccess::None)
    }

    pub fn label(self) -> &'static str {
        match self {
            RootAccess::None => "non-root",
            RootAccess::AdbRoot => "root (adb)",
            RootAccess::Su => "root (su)",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryStats {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub available_mb: u64,
    pub swap_total_mb: u64,
    pub swap_used_mb: u64,
    pub zram_comp_algorithm: Option<String>,
    pub swappiness: Option<u32>,
    pub vfs_cache_pressure: Option<u32>,
    pub dirty_ratio: Option<u32>,
    pub dirty_background_ratio: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageStats {
    pub data_total: String,
    pub data_used: String,
    pub data_avail: String,
    pub data_use_pct: u8,
    pub block_device: Option<String>,
    pub io_scheduler: Option<String>,
    pub available_schedulers: Vec<String>,
    pub read_ahead_kb: Option<u32>,
    pub iostats: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CpuStats {
    pub governor: Option<String>,
    pub cur_freq_mhz: Option<u32>,
    pub max_freq_mhz: Option<u32>,
    pub temp_c: Option<f32>,
    pub go_hispeed_load: Option<u32>,
    pub target_loads: Option<String>,
    pub io_is_busy: Option<u8>,
    pub load_avg: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiSettings {
    pub display_size: Option<String>,
    pub display_density: Option<String>,
    pub window_animation_scale: Option<f32>,
    pub transition_animation_scale: Option<f32>,
    pub animator_duration_scale: Option<f32>,
    pub max_cached_processes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    pub serial: String,
    pub model: String,
    pub android_version: String,
    pub sdk_int: u32,
    pub hardware: String,
    pub platform: String,
    pub abi: String,
    pub kernel: String,
    pub root: RootAccess,
    pub magisk_version: Option<String>,
    pub active_launcher: Option<String>,
    pub active_ime: Option<String>,
    pub foreground_app: Option<String>,
    pub memory: MemoryStats,
    pub storage: StorageStats,
    pub cpu: CpuStats,
    pub ui: UiSettings,
    pub wifi_link_mbps: Option<u32>,
    pub wifi_rssi: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warn,
    High,
}

impl Severity {
    pub fn tag(self) -> &'static str {
        match self {
            Severity::High => "HIGH",
            Severity::Warn => "WARN",
            Severity::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bottleneck {
    pub id: String,
    pub severity: Severity,
    pub requires_root: bool,
    pub title: String,
    pub detail: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub package: String,
    pub is_media_app: bool,
    pub dexopt_status: String,
    pub cache_kb: Option<u64>,
    pub background_restricted: bool,
    pub doze_whitelisted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BloatPackage {
    pub package: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GfxStats {
    pub package: String,
    pub total_frames: u64,
    pub janky_frames: u64,
    pub janky_pct: f32,
    pub p50_ms: u32,
    pub p90_ms: u32,
    pub p95_ms: u32,
    pub p99_ms: u32,
    pub slow_ui_thread: u64,
    pub slow_bitmap_uploads: u64,
    pub slow_draw_commands: u64,
    pub missed_vsync: u64,
    pub total_pss_mb: Option<f32>,
    pub views: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub pss_mb: f32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub device: DeviceSnapshot,
    pub bottlenecks: Vec<Bottleneck>,
    pub top_processes: Vec<ProcessEntry>,
    pub media_apps: Vec<AppInfo>,
    pub bloat_packages: Vec<BloatPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub step: String,
    pub ok: bool,
    pub skipped: bool,
    pub dry_run: bool,
    pub detail: String,
}
