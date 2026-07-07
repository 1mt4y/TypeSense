//! Shared plumbing for the TypeSense binaries: filesystem paths, logging setup,
//! a serializable stats bridge between the daemon and the settings UI, and
//! (on Windows) autostart registration and a single-instance guard.

pub mod settings_ui;
pub mod update;

use std::path::PathBuf;

use anyhow::Context;
use typesense_core::Config;

/// Resolved on-disk locations for config, personalization, logs, and the stats
/// bridge file.
#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    pub config: PathBuf,
    pub personalization: PathBuf,
    pub stats: PathBuf,
    pub log_dir: PathBuf,
}

impl Paths {
    /// Resolve paths under the platform data directory (`%APPDATA%\TypeSense`).
    pub fn resolve() -> anyhow::Result<Paths> {
        let data_dir = Config::data_dir().context("could not resolve data directory")?;
        Ok(Paths {
            config: data_dir.join("config.toml"),
            personalization: data_dir.join("personalization.json"),
            stats: data_dir.join("stats.json"),
            log_dir: data_dir.join("logs"),
            data_dir,
        })
    }
}

/// Initialize `tracing` with a rolling daily file in the log directory plus, in
/// debug builds, stderr. Returns the appender guard, which must be kept alive
/// for the lifetime of the process.
pub fn init_logging(
    log_dir: &std::path::Path,
    level: &str,
) -> anyhow::Result<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;

    std::fs::create_dir_all(log_dir).ok();
    let file_appender = tracing_appender::rolling::daily(log_dir, "typesense.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level));

    let file_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(non_blocking);

    let registry = tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer);

    #[cfg(debug_assertions)]
    let registry = registry.with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr));

    registry.init();
    Ok(guard)
}

/// A JSON snapshot the daemon writes periodically so the (separate-process)
/// settings UI can display live statistics.
pub fn write_stats(
    path: &std::path::Path,
    snapshot: &typesense_core::StatsSnapshot,
) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(snapshot)?;
    std::fs::write(path, json)?;
    Ok(())
}

/// Read the stats snapshot written by the daemon, if present.
pub fn read_stats(path: &std::path::Path) -> Option<typesense_core::StatsSnapshot> {
    let s = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&s).ok()
}

// --- Windows-only: autostart + single instance ---

#[cfg(windows)]
pub mod win_integration {
    use anyhow::Context;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows::Win32::System::Threading::CreateMutexW;

    const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const APP_VALUE: PCWSTR = w!("TypeSense");

    /// Held for the lifetime of the process to enforce a single instance.
    pub struct SingleInstance(HANDLE);

    impl SingleInstance {
        /// Acquire the single-instance mutex, or return `None` if another
        /// instance already holds it.
        pub fn acquire() -> Option<SingleInstance> {
            unsafe {
                let handle =
                    CreateMutexW(None, true, w!("Global\\TypeSense_SingleInstance")).ok()?;
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    return None;
                }
                Some(SingleInstance(handle))
            }
        }
    }

    impl Drop for SingleInstance {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Enable or disable launch-on-startup by writing/removing the HKCU Run key.
    pub fn set_autostart(enabled: bool) -> anyhow::Result<()> {
        unsafe {
            let mut hkey = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
            .ok()
            .context("open Run key")?;

            let result = if enabled {
                let exe = std::env::current_exe()?;
                let mut wide: Vec<u16> = exe.to_string_lossy().encode_utf16().collect();
                wide.push(0);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, APP_VALUE, 0, REG_SZ, Some(bytes)).ok()
            } else {
                // Deleting a missing value is fine; ignore its specific error.
                let _ = RegDeleteValueW(hkey, APP_VALUE);
                Ok(())
            };
            let _ = RegCloseKey(hkey);
            result.context("write autostart value")?;
        }
        Ok(())
    }
}
