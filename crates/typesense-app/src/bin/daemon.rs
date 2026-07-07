//! The `typesense` daemon: the always-running background process. It installs
//! the keyboard hook (on a dedicated input thread), shows a tray icon, hot-
//! reloads config/personalization edited by the settings UI, and periodically
//! publishes a stats snapshot.
//!
//! Windows-only in substance; on other platforms it exits with a message so the
//! workspace still builds everywhere.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "The TypeSense daemon runs only on Windows.\n\
         On this platform you can still build and run `typesense-settings`."
    );
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    windows_main::run()
}

#[cfg(windows)]
mod windows_main {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::SystemTime;

    use parking_lot::Mutex;
    use tracing::{error, info, warn};
    use typesense_core::{AiProvider, AiWorker, Config, Controller, NoopProvider};
    use typesense_platform::SharedController;

    use typesense_app::win_integration::{set_autostart, SingleInstance};
    use typesense_app::{init_logging, write_stats, Paths};

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PostQuitMessage, SetTimer, TranslateMessage, MSG, WM_TIMER,
    };

    pub fn run() -> anyhow::Result<()> {
        let paths = Paths::resolve()?;

        // Enforce a single running instance.
        let _instance = match SingleInstance::acquire() {
            Some(i) => i,
            None => {
                eprintln!("TypeSense is already running.");
                return Ok(());
            }
        };

        // Load (and materialize on first run) the config.
        let config = Config::load(&paths.config).unwrap_or_default();
        if !paths.config.exists() {
            let _ = config.save(&paths.config);
        }

        let _log_guard = init_logging(&paths.log_dir, &config.advanced.log_level)?;
        info!("TypeSense {} starting", env!("CARGO_PKG_VERSION"));

        if let Err(e) = set_autostart(config.general.autostart) {
            warn!("could not update autostart: {e}");
        }

        // Build the controller with personalization and any extra lexicon.
        let perso =
            typesense_core::load_personalization(&paths.personalization).unwrap_or_default();
        let mut controller = Controller::new(config.clone(), perso);
        load_extra_lexicon(&mut controller, &config);
        let shared: SharedController = Arc::new(Mutex::new(controller));

        // Spawn the Mode-2 worker (inert NoopProvider unless the `llm` feature
        // is built and a model is configured).
        let worker = AiWorker::spawn(make_provider(&config));

        // Start the input thread (hook + injection).
        let input_ctrl = shared.clone();
        let input_thread = std::thread::spawn(move || {
            if let Err(e) = typesense_platform::run(input_ctrl) {
                error!("input thread exited with error: {e}");
            }
        });

        // Run the tray + message loop on this thread until Quit.
        if let Err(e) = run_tray(&shared, &paths, &worker) {
            error!("tray loop error: {e}");
        }

        // Shutdown: stop the input thread and persist personalization.
        typesense_platform::stop();
        let _ = input_thread.join();
        persist_perso(&shared, &paths);
        info!("TypeSense stopped");
        Ok(())
    }

    /// Choose the Mode-2 provider. Without the `llm` feature, or without a
    /// configured/loadable model, this is a no-op provider (Mode 2 stays inert).
    fn make_provider(config: &Config) -> Box<dyn AiProvider> {
        #[cfg(feature = "llm")]
        {
            if config.ai.enabled && !config.ai.model_path.is_empty() {
                match typesense_core::LlamaProvider::load(&config.ai.model_path, 8) {
                    Ok(p) => {
                        info!("loaded local AI model: {}", config.ai.model_path);
                        return Box::new(p);
                    }
                    Err(e) => warn!("could not load AI model, Mode 2 disabled: {e}"),
                }
            }
        }
        let _ = config;
        Box::new(NoopProvider)
    }

    fn load_extra_lexicon(controller: &mut Controller, config: &Config) {
        let path = &config.advanced.extra_lexicon_path;
        if path.is_empty() {
            return;
        }
        match std::fs::read_to_string(path) {
            Ok(tsv) => {
                controller.extend_lexicon_tsv(&tsv);
                info!("loaded extra lexicon from {path}");
            }
            Err(e) => warn!("could not read extra lexicon {path}: {e}"),
        }
    }

    /// Timer ids for the message loop.
    const TIMER_AI: usize = 1;
    const TIMER_HOUSEKEEPING: usize = 2;

    fn run_tray(shared: &SharedController, paths: &Paths, worker: &AiWorker) -> anyhow::Result<()> {
        let enabled_now = shared.lock().is_enabled();
        let ai_now = shared.lock().config().ai.enabled;

        let item_enabled =
            CheckMenuItem::with_id("enabled", "Corrections enabled", true, enabled_now, None);
        let item_ai = CheckMenuItem::with_id("ai", "AI mode (Mode 2)", true, ai_now, None);
        let item_settings = MenuItem::with_id("settings", "Settings…", true, None);
        let item_folder = MenuItem::with_id("folder", "Open data folder", true, None);
        let item_quit = MenuItem::with_id("quit", "Quit TypeSense", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &item_enabled,
            &item_ai,
            &PredefinedMenuItem::separator(),
            &item_settings,
            &item_folder,
            &PredefinedMenuItem::separator(),
            &item_quit,
        ])?;

        let _tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("TypeSense — French autocorrect")
            .with_icon(make_icon())
            .build()?;

        let menu_rx = MenuEvent::receiver();
        // Fast timer (150 ms) drives async AI polling; slow timer (1 s) drives
        // housekeeping (stats snapshot + config hot-reload).
        unsafe {
            SetTimer(HWND::default(), TIMER_AI, 150, None);
            SetTimer(HWND::default(), TIMER_HOUSEKEEPING, 1000, None);
        }
        let mut last_cfg_mtime = mtime(&paths.config);

        let mut msg = MSG::default();
        loop {
            let got = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            if !got.as_bool() {
                break; // WM_QUIT
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if msg.message == WM_TIMER {
                match msg.wParam.0 {
                    TIMER_AI => pump_ai(shared, worker),
                    TIMER_HOUSEKEEPING => periodic(shared, paths, &mut last_cfg_mtime),
                    _ => {}
                }
            }
            while let Ok(ev) = menu_rx.try_recv() {
                match ev.id.as_ref() {
                    "enabled" => {
                        let on = {
                            let mut c = shared.lock();
                            let n = !c.is_enabled();
                            c.set_enabled(n);
                            n
                        };
                        item_enabled.set_checked(on);
                        info!("corrections {}", if on { "enabled" } else { "disabled" });
                    }
                    "ai" => {
                        let on = {
                            let mut c = shared.lock();
                            let mut cfg = c.config().clone();
                            cfg.ai.enabled = !cfg.ai.enabled;
                            let on = cfg.ai.enabled;
                            c.apply_config(cfg);
                            on
                        };
                        item_ai.set_checked(on);
                    }
                    "settings" => launch_settings(),
                    "folder" => open_folder(&paths.data_dir),
                    "quit" => unsafe { PostQuitMessage(0) },
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Async Mode-2 pump: submit any queued job and apply finished refinements
    /// as silent second corrections (the controller's generation guard rejects
    /// stale results).
    fn pump_ai(shared: &SharedController, worker: &AiWorker) {
        // Submit a pending job produced by the last uncertain correction.
        let job = shared.lock().take_pending_ai();
        if let Some(job) = job {
            worker.submit(job);
        }
        // Apply any results the worker has finished.
        while let Some((job, refinement)) = worker.try_recv() {
            let action = shared.lock().apply_ai(job, refinement);
            if let Some(action) = action {
                typesense_platform::apply_action(&action);
                info!("applied Mode-2 refinement: {}", action.insert.trim_end());
            }
        }
    }

    /// Periodic housekeeping: publish stats and hot-reload edited config.
    fn periodic(shared: &SharedController, paths: &Paths, last_cfg_mtime: &mut Option<SystemTime>) {
        // Publish a stats snapshot for the settings UI.
        let snapshot = shared.lock().stats();
        if let Err(e) = write_stats(&paths.stats, &snapshot) {
            warn!("could not write stats: {e}");
        }

        // Persist personalization if the daemon changed it (reject/learn).
        if shared.lock().take_perso_dirty() {
            persist_perso(shared, paths);
        }

        // Hot-reload config if the settings UI rewrote it.
        let current = mtime(&paths.config);
        if current != *last_cfg_mtime {
            *last_cfg_mtime = current;
            if let Ok(cfg) = Config::load(&paths.config) {
                let perso = typesense_core::load_personalization(&paths.personalization)
                    .unwrap_or_default();
                let mut c = shared.lock();
                c.apply_config(cfg);
                c.engine_mut().set_personalization(perso);
                info!("reloaded configuration");
            }
        }
    }

    fn persist_perso(shared: &SharedController, paths: &Paths) {
        let perso = shared.lock().personalization().clone();
        if let Err(e) = typesense_core::save_personalization(&paths.personalization, &perso) {
            warn!("could not save personalization: {e}");
        }
    }

    fn launch_settings() {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("typesense-settings.exe")));
        match exe {
            Some(path) => {
                if let Err(e) = std::process::Command::new(&path).spawn() {
                    warn!("could not launch settings ({}): {e}", path.display());
                }
            }
            None => warn!("could not resolve settings executable path"),
        }
    }

    fn open_folder(dir: &Path) {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }

    fn mtime(path: &Path) -> Option<SystemTime> {
        std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
    }

    /// A tiny 32×32 tray icon generated in code (a filled teal square with a
    /// lighter inset), so no external asset is required.
    fn make_icon() -> Icon {
        const N: usize = 32;
        let mut rgba = vec![0u8; N * N * 4];
        for y in 0..N {
            for x in 0..N {
                let i = (y * N + x) * 4;
                let inset = (4..28).contains(&x) && (4..28).contains(&y);
                let (r, g, b) = if inset {
                    (46, 196, 182)
                } else {
                    (32, 122, 116)
                };
                rgba[i] = r;
                rgba[i + 1] = g;
                rgba[i + 2] = b;
                rgba[i + 3] = 255;
            }
        }
        Icon::from_rgba(rgba, N as u32, N as u32).expect("valid icon dimensions")
    }
}
