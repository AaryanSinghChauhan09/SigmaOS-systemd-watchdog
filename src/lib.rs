#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-systemd-watchdog: Linux watchdog device + systemd config.
//!
//! - `/dev/watchdog` abstraction: open, keepalive write, magic-close
//!   (`V` disables reboot-on-close), timeout via sysfs
//!   (`/sys/class/watchdog/watchdogN/timeout`).
//! - `systemd.conf` [Manager] RuntimeWatchdogSec=/ShutdownWatchdogSec=
//!   parsing — systemd pings the watchdog every half the timeout.
//! - `systemd-watchdog` CLI equivalent: run keepalive loop.
//!
//! Env: `SIGMAOS_WATCHDOG_DEV`, `SIGMAOS_SYSTEMD_CONF`,
//! `SIGMAOS_SYSFS_WATCHDOG`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn watchdog_dev() -> PathBuf {
    std::env::var("SIGMAOS_WATCHDOG_DEV")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/dev/watchdog"))
}

fn sysfs_watchdog() -> PathBuf {
    std::env::var("SIGMAOS_SYSFS_WATCHDOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys/class/watchdog"))
}

fn systemd_conf() -> PathBuf {
    std::env::var("SIGMAOS_SYSTEMD_CONF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/systemd/system.conf"))
}

/// A watchdog device handle.
pub struct Watchdog {
    file: File,
    path: PathBuf,
    timeout: Duration,
    /// Whether magic-close ('V') was sent.
    #[allow(dead_code)]
    magic_closed: bool,
}

impl Watchdog {
    /// Open the watchdog device (nonblocking not needed — it's a char dev).
    pub fn open(path: &Path, timeout: Duration) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).open(path)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            timeout,
            magic_closed: false,
        })
    }

    /// Send keepalive (any write resets the timer).
    pub fn keepalive(&mut self) -> io::Result<()> {
        self.file.write_all(b"1")?;
        self.file.flush()
    }

    /// Magic close: write 'V' so closing doesn't trigger reboot.
    pub fn magic_close(&mut self) -> io::Result<()> {
        self.file.write_all(b"V")?;
        self.file.flush()?;
        self.magic_closed = true;
        Ok(())
    }

    /// Configured timeout.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
    /// Device path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        // If we didn't magic-close, dropping the fd reboots the
        // system — that is the intended failsafe.
    }
}

/// Check whether a watchdog device exists.
pub fn device_present() -> bool {
    watchdog_dev().exists()
}

/// List watchdog devices under sysfs root.
pub fn list_devices() -> Vec<String> {
    let root = sysfs_watchdog();
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("watchdog") {
                out.push(name);
            }
        }
    }
    out.sort();
    out
}

/// Read identity string for a watchdog device (e.g. "iTCO_wdt").
pub fn device_identity(dev: &str) -> Option<String> {
    fs::read_to_string(sysfs_watchdog().join(dev).join("identity"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Read timeout seconds for a watchdog device.
pub fn device_timeout(dev: &str) -> Option<u64> {
    fs::read_to_string(sysfs_watchdog().join(dev).join("timeout"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// systemd.conf [Manager] watchdog settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ManagerConfig {
    /// RuntimeWatchdogSec= (parsed timespan → secs).
    pub runtime_watchdog_sec: Option<u64>,
    /// ShutdownWatchdogSec=.
    pub shutdown_watchdog_sec: Option<u64>,
}

/// Parse systemd.conf for watchdog settings.
pub fn parse_systemd_conf(text: &str) -> ManagerConfig {
    let mut c = ManagerConfig::default();
    let mut in_manager = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_manager = line
                .trim_matches(|ch| ch == '[' || ch == ']')
                .eq_ignore_ascii_case("manager");
            continue;
        }
        if !in_manager || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(eq) = line.find('=') {
            let k = line[..eq].trim();
            let v = line[eq + 1..].trim();
            match k {
                "RuntimeWatchdogSec" => c.runtime_watchdog_sec = parse_secs(v),
                "ShutdownWatchdogSec" => c.shutdown_watchdog_sec = parse_secs(v),
                _ => {}
            }
        }
    }
    c
}

/// Parse a simple timespan (`5`, `30s`, `1min`, `2h`).
fn parse_secs(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<u64>() {
        return Some(n);
    }
    let split = t.find(|c: char| c.is_alphabetic()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: u64 = num.parse().ok()?;
    match unit {
        "s" | "sec" | "second" | "seconds" => Some(n),
        "min" | "minute" | "minutes" => Some(n * 60),
        "h" | "hour" | "hours" => Some(n * 3600),
        _ => None,
    }
}

/// Load systemd.conf watchdog settings.
pub fn load_manager_config() -> io::Result<ManagerConfig> {
    let text = fs::read_to_string(systemd_conf())?;
    Ok(parse_systemd_conf(&text))
}

/// systemd pings the watchdog every timeout/2 — compute ping interval.
pub fn ping_interval(timeout: Duration) -> Duration {
    timeout / 2
}

/// Run a keepalive loop: ping every interval until `max_pings`
/// reached (0 = forever). Returns ping count.
pub fn run_keepalive(dev: &mut Watchdog, interval: Duration, max_pings: u32) -> io::Result<u32> {
    let mut n = 0u32;
    loop {
        dev.keepalive()?;
        n += 1;
        if max_pings > 0 && n >= max_pings {
            break;
        }
        std::thread::sleep(interval);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_parse() {
        let text = "[Manager]\nRuntimeWatchdogSec=30s\nShutdownWatchdogSec=10min\n[Other]\nX=y\n";
        let c = parse_systemd_conf(text);
        assert_eq!(c.runtime_watchdog_sec, Some(30));
        assert_eq!(c.shutdown_watchdog_sec, Some(600));
    }

    #[test]
    fn secs_parse() {
        assert_eq!(parse_secs("5"), Some(5));
        assert_eq!(parse_secs("30s"), Some(30));
        assert_eq!(parse_secs("2min"), Some(120));
        assert_eq!(parse_secs("1h"), Some(3600));
        assert_eq!(parse_secs(""), None);
    }

    #[test]
    fn ping_interval_half() {
        assert_eq!(
            ping_interval(Duration::from_secs(30)),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn fake_device() {
        // use a regular file as fake watchdog (write-only semantics)
        let dir = std::env::temp_dir().join(format!("wd-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dev = dir.join("watchdog");
        fs::write(&dev, "").unwrap();
        let mut w = Watchdog::open(&dev, Duration::from_secs(30)).unwrap();
        assert!(w.keepalive().is_ok());
        assert!(w.magic_close().is_ok());
        let content = fs::read_to_string(&dev).unwrap();
        assert!(content.contains('1'));
        assert!(content.contains('V'));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_info() {
        eprintln!("watchdog dev present: {}", device_present());
        let devs = list_devices();
        eprintln!("devices: {:?}", devs);
        for d in &devs {
            eprintln!(
                "  {}: {:?} timeout={:?}",
                d,
                device_identity(d),
                device_timeout(d)
            );
        }
        if let Ok(c) = load_manager_config() {
            eprintln!(
                "runtime_watchdog={:?} shutdown={:?}",
                c.runtime_watchdog_sec, c.shutdown_watchdog_sec
            );
        }
    }
}
