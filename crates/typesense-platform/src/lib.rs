//! # typesense-platform
//!
//! The Windows integration layer: a low-level keyboard hook that feeds
//! [`typesense_core::InputEvent`]s to a shared [`Controller`], and a
//! `SendInput`-based injector that performs the resulting backspace+insert
//! [`Action`]s. A WinEvent hook tracks foreground-window/focus changes so the
//! shadow buffer is invalidated and per-app rules apply.
//!
//! This crate is Windows-only in substance. On other platforms it compiles to
//! stubs so the workspace still builds and the pure crates stay testable.
//!
//! ## Threading model
//! The keyboard and WinEvent hooks are thread-affine: they must be installed on,
//! and are delivered to, the thread that runs the Win32 message loop. That
//! thread ("the input thread") owns [`run`]. The [`Controller`] lives behind an
//! `Arc<Mutex<…>>` shared with the UI/tray thread, which may toggle state or
//! read stats concurrently; the hook takes the lock only briefly.

use std::sync::Arc;

use parking_lot::Mutex;
use typesense_core::Controller;

/// Shared, thread-safe handle to the controller used by both the input thread
/// (hook) and the UI thread (tray/settings).
pub type SharedController = Arc<Mutex<Controller>>;

/// A recognizable marker stamped on every synthetic event we inject, so our own
/// keyboard hook ignores its own output (via `KBDLLHOOKSTRUCT::dwExtraInfo`).
/// ASCII "TYPE".
pub const INJECT_SIGNATURE: usize = 0x5459_5045;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{apply_action, run, stop};

/// Non-Windows stub so the workspace builds and tests run on other platforms.
#[cfg(not(windows))]
pub fn run(_controller: SharedController) -> anyhow::Result<()> {
    anyhow::bail!("typesense-platform runs only on Windows")
}

/// Non-Windows stub.
#[cfg(not(windows))]
pub fn stop() {}

/// Inject an [`Action`] (backspaces + text) outside the hook — used to apply an
/// asynchronous Mode-2 refinement from the daemon thread. No-op off Windows.
#[cfg(not(windows))]
pub fn apply_action(_action: &typesense_core::Action) {}
