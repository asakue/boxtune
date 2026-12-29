use std::path::PathBuf;
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};

use crate::models::{AdbDevice, RootAccess};

#[derive(Debug, Clone)]
pub struct AdbClient {
    adb_bin: PathBuf,
    serial: Option<String>,
}

impl AdbClient {
    pub fn discover(custom_path: Option<PathBuf>, serial: Option<String>) -> Result<Self> {
        let adb_bin = if let Some(path) = custom_path {
            if !path.exists() {
                bail!("ADB binary not found at {}", path.display());
            }
            path
        } else {
            find_adb_binary()?
        };

        Ok(Self { adb_bin, serial })
    }

    pub fn with_serial(&self, serial: Option<String>) -> Self {
        Self {
            adb_bin: self.adb_bin.clone(),
            serial,
        }
    }

    pub fn adb_path(&self) -> &PathBuf {
        &self.adb_bin
    }

    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    pub fn raw(&self, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new(&self.adb_bin);
        if let Some(serial) = &self.serial {
            cmd.arg("-s").arg(serial);
        }
        cmd.args(args);

        let output = cmd
            .output()
            .with_context(|| format!("Failed to execute {}", self.adb_bin.display()))?;

        let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
        let stderr = String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");

        if !output.status.success() {
            let msg = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                format!("exit code {:?}", output.status.code())
            };
            bail!("adb {} failed: {}", args.join(" "), msg);
        }

        Ok(stdout)
    }

    pub fn list_devices(&self) -> Result<Vec<AdbDevice>> {
        let mut cmd = Command::new(&self.adb_bin);
        cmd.args(["devices", "-l"]);
        let output = cmd
            .output()
            .with_context(|| format!("Failed to execute {}", self.adb_bin.display()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("adb devices failed: {}", stderr.trim());
        }
        let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
        Ok(parse_adb_devices(&text))
    }

    pub fn connect(&self, target: &str) -> Result<String> {
        let addr = if target.contains(':') {
            target.to_string()
        } else {
            format!("{target}:5555")
        };
        let mut cmd = Command::new(&self.adb_bin);
        cmd.args(["connect", &addr]);
        let output = cmd
            .output()
            .with_context(|| format!("Failed to execute {}", self.adb_bin.display()))?;
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .replace("\r\n", "\n");
        let trimmed = combined.trim().to_string();
        if !output.status.success()
            || trimmed.to_lowercase().contains("failed")
            || trimmed.to_lowercase().contains("cannot")
        {
            bail!("{trimmed}");
        }
        Ok(trimmed)
    }

    pub fn disconnect(&self, target: Option<&str>) -> Result<String> {
        let mut cmd = Command::new(&self.adb_bin);
        cmd.arg("disconnect");
        if let Some(addr) = target {
            cmd.arg(addr);
        }
        let output = cmd
            .output()
            .with_context(|| format!("Failed to execute {}", self.adb_bin.display()))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .replace("\r\n", "\n");
        if !output.status.success() {
            bail!("{}", text.trim());
        }
        Ok(text.trim().to_string())
    }

    pub fn reboot(&self) -> Result<String> {
        self.raw(&["reboot"])?;
        Ok("Reboot command sent".to_string())
    }

    pub fn resolve_default_device(&self) -> Result<Self> {
        if self.serial.is_some() {
            return Ok(self.clone());
        }
        let devices = self.list_devices()?;
        let online: Vec<&AdbDevice> = devices.iter().filter(|d| d.state == "device").collect();
        match online.len() {
            0 => {
                if let Some(unauth) = devices.iter().find(|d| d.state == "unauthorized") {
                    bail!(
                        "Device {} is unauthorized. Accept the USB debugging prompt on your TV screen.",
                        unauth.serial
                    );
                }
                bail!(
                    "No online ADB devices found. Connect via USB or run `boxtune connect <ip>`."
                );
            }
            1 => Ok(self.with_serial(Some(online[0].serial.clone()))),
            _ => {
                let list = online
                    .iter()
                    .map(|d| d.serial.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!("Multiple ADB devices connected ({list}). Specify one with `--serial <id>`.");
            }
        }
    }

    pub fn shell(&self, script: &str) -> Result<String> {
        self.raw(&["shell", script])
    }

    pub fn shell_lenient(&self, script: &str) -> String {
        self.shell(script).unwrap_or_default()
    }

    pub fn detect_root(&self) -> RootAccess {
        let id_out = self.shell_lenient("id");
        if id_out.contains("uid=0(") {
            return RootAccess::AdbRoot;
        }
        let su_out = self.shell_lenient("su -c id 2>/dev/null || su 0 id 2>/dev/null");
        if su_out.contains("uid=0(") {
            return RootAccess::Su;
        }
        RootAccess::None
    }

    pub fn root_shell(&self, root: RootAccess, script: &str) -> Result<String> {
        match root {
            RootAccess::AdbRoot => self.shell(script),
            RootAccess::Su => {
                let escaped = script.replace('\'', "'\\''");
                self.shell(&format!("su -c '{escaped}'"))
            }
            RootAccess::None => Err(anyhow!("Root access is required for this operation")),
        }
    }
}

pub fn find_adb_binary() -> Result<PathBuf> {
    if let Ok(path) = which::which("adb") {
        return Ok(path);
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let exe_name = if cfg!(windows) { "adb.exe" } else { "adb" };

    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            candidates.push(dir.join(exe_name));
            candidates.push(dir.join("platform-tools").join(exe_name));
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("platform-tools").join(exe_name));
    }

    if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
        candidates.push(PathBuf::from(sdk).join("platform-tools").join(exe_name));
    }

    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        candidates.push(home.join("Android/Sdk/platform-tools").join(exe_name));
        candidates.push(
            home.join("AppData/Local/Android/Sdk/platform-tools")
                .join(exe_name),
        );
        candidates.push(
            home.join("Library/Android/sdk/platform-tools")
                .join(exe_name),
        );
        candidates.push(home.join("platform-tools").join(exe_name));
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    bail!(
        "ADB binary not found in PATH or standard SDK locations. Install Android platform-tools or specify the ADB path."
    )
}

pub fn parse_adb_devices(output: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in output.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('*') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };

        let mut model = None;
        let mut device = None;
        let mut transport = if serial.contains(':') {
            "wifi".to_string()
        } else {
            "usb".to_string()
        };

        for kv in parts {
            if let Some(val) = kv.strip_prefix("model:") {
                model = Some(val.replace('_', " "));
            } else if let Some(val) = kv.strip_prefix("device:") {
                device = Some(val.to_string());
            } else if kv.starts_with("usb:") {
                transport = "usb".to_string();
            }
        }

        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: state.to_string(),
            model,
            device,
            transport,
        });
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices_l_output() {
        let sample = "\
List of devices attached
4c00103147038752494    device usb:1-9 product:walley model:Yumix_X96Q device:eros-p1 transport_id:1
192.168.0.42:5555      device product:mibox model:Mi_Box_S device:once transport_id:2
0123456789             unauthorized usb:1-3 transport_id:3
";
        let devs = parse_adb_devices(sample);
        assert_eq!(devs.len(), 3);
        assert_eq!(devs[0].serial, "4c00103147038752494");
        assert_eq!(devs[0].model.as_deref(), Some("Yumix X96Q"));
        assert_eq!(devs[0].transport, "usb");
        assert_eq!(devs[1].transport, "wifi");
        assert_eq!(devs[2].state, "unauthorized");
    }
}
