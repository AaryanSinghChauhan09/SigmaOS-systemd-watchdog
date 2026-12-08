#![forbid(unsafe_code)]
//! SigmaOS-systemd-watchdog — watchdog CLI.
//!
//! Commands:
//!   status               device presence + sysfs info + systemd.conf
//!   devices              list watchdog devices
//!   config               show systemd.conf watchdog settings
//!   keepalive [n]        ping n times (default: use configured timeout/2,
//!                        3 pings) then magic-close
//!   run [interval_ms]    keepalive loop (Ctrl-C to stop; magic-close on exit)
//!
//! Env: SIGMAOS_WATCHDOG_DEV, SIGMAOS_SYSTEMD_CONF, SIGMAOS_SYSFS_WATCHDOG.

use std::process::ExitCode;
use std::time::Duration;

use systemd_watchdog::{
    device_identity, device_present, device_timeout, list_devices, load_manager_config,
    ping_interval, run_keepalive, Watchdog,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-systemd-watchdog: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-systemd-watchdog <status|devices|config|keepalive|run> ...");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "status" => {
            println!("device present: {}", device_present());
            for d in list_devices() {
                println!(
                    "  {}: identity={:?} timeout={:?}s",
                    d,
                    device_identity(&d),
                    device_timeout(&d)
                );
            }
            match load_manager_config() {
                Ok(c) => {
                    println!("runtime_watchdog_sec: {:?}", c.runtime_watchdog_sec);
                    println!("shutdown_watchdog_sec: {:?}", c.shutdown_watchdog_sec);
                }
                Err(e) => println!("systemd.conf: {e}"),
            }
            ExitCode::SUCCESS
        }
        "devices" => {
            for d in list_devices() {
                println!("{d}\t{:?}\t{:?}", device_identity(&d), device_timeout(&d));
            }
            ExitCode::SUCCESS
        }
        "config" => match load_manager_config() {
            Ok(c) => {
                println!("RuntimeWatchdogSec={:?}", c.runtime_watchdog_sec);
                println!("ShutdownWatchdogSec={:?}", c.shutdown_watchdog_sec);
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "keepalive" => {
            let n: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
            let timeout = load_manager_config()
                .ok()
                .and_then(|c| c.runtime_watchdog_sec)
                .unwrap_or(60);
            let interval = ping_interval(Duration::from_secs(timeout));
            let dev_path = systemd_watchdog_dev();
            let mut w = match Watchdog::open(&dev_path, Duration::from_secs(timeout)) {
                Ok(w) => w,
                Err(e) => return fail(format!("open {}: {e}", dev_path.display())),
            };
            match run_keepalive(&mut w, interval, n) {
                Ok(count) => {
                    println!(
                        "sent {count} keepalives (interval {}ms)",
                        interval.as_millis()
                    );
                    if let Err(e) = w.magic_close() {
                        eprintln!("magic-close failed: {e}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "run" => {
            let interval_ms: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5000);
            let dev_path = systemd_watchdog_dev();
            let mut w = match Watchdog::open(&dev_path, Duration::from_secs(60)) {
                Ok(w) => w,
                Err(e) => return fail(format!("open {}: {e}", dev_path.display())),
            };
            println!("keepalive every {interval_ms}ms — Ctrl-C to stop");
            let r = run_keepalive(&mut w, Duration::from_millis(interval_ms), 0);
            let _ = w.magic_close();
            match r {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}

fn systemd_watchdog_dev() -> std::path::PathBuf {
    std::env::var("SIGMAOS_WATCHDOG_DEV")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("/dev/watchdog"))
}
