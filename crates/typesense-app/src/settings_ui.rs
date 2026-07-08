//! The egui settings window (the `typesense-settings` binary). A separate
//! process from the daemon: it reads and writes the same `config.toml` and
//! `personalization.json`, and reads the daemon's `stats.json` snapshot. The
//! daemon watches those files and hot-reloads.

use std::time::{Duration, Instant};

use eframe::egui;
use typesense_core::{Config, Personalization, StatsSnapshot};

use crate::Paths;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    General,
    Correction,
    Ai,
    Apps,
    Dictionary,
    Stats,
}

/// The settings application state.
pub struct SettingsApp {
    paths: Paths,
    config: Config,
    perso: Personalization,
    tab: Tab,
    // transient input buffers
    new_ignored: String,
    custom_from: String,
    custom_to: String,
    new_learned: String,
    new_blocked: String,
    status: String,
    stats: Option<StatsSnapshot>,
    last_poll: Instant,
}

impl SettingsApp {
    /// Load current config + personalization from disk.
    pub fn load(paths: Paths) -> Self {
        let config = Config::load(&paths.config).unwrap_or_default();
        let perso =
            typesense_core::load_personalization(&paths.personalization).unwrap_or_default();
        let stats = crate::read_stats(&paths.stats);
        SettingsApp {
            paths,
            config,
            perso,
            tab: Tab::General,
            new_ignored: String::new(),
            custom_from: String::new(),
            custom_to: String::new(),
            new_learned: String::new(),
            new_blocked: String::new(),
            status: String::new(),
            stats,
            last_poll: Instant::now(),
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.config.save(&self.paths.config) {
            self.status = format!("Error saving config: {e}");
        } else if let Err(e) =
            typesense_core::save_personalization(&self.paths.personalization, &self.perso)
        {
            self.status = format!("Error saving dictionary: {e}");
        } else {
            self.status = "Saved.".into();
            #[cfg(windows)]
            if let Err(e) = crate::win_integration::set_autostart(self.config.general.autostart) {
                self.status = format!("Saved, but autostart update failed: {e}");
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, label) in [
                (Tab::General, "General"),
                (Tab::Correction, "Correction"),
                (Tab::Ai, "AI"),
                (Tab::Apps, "Apps"),
                (Tab::Dictionary, "Dictionary"),
                (Tab::Stats, "Stats"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
    }

    fn general_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.config.general.enabled, "Enable corrections");
        ui.checkbox(
            &mut self.config.general.autostart,
            "Launch at Windows startup",
        );
        ui.horizontal(|ui| {
            ui.label("Language:");
            egui::ComboBox::from_id_salt("language")
                .selected_text(&self.config.general.language)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.config.general.language, "fr".into(), "Français");
                    ui.selectable_value(
                        &mut self.config.general.language,
                        "en".into(),
                        "English (soon)",
                    );
                });
        });
    }

    fn correction_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.config.correction.diacritics,
            "Diacritic restoration (ete → été)",
        );
        ui.checkbox(
            &mut self.config.correction.elision,
            "Elision (cest → c'est)",
        );
        ui.checkbox(
            &mut self.config.correction.typos,
            "Typo correction (hoome → homme)",
        );
        ui.checkbox(
            &mut self.config.correction.protect_english,
            "Protect English words (don't turn \"the\" into \"thé\")",
        );
        ui.checkbox(
            &mut self.config.correction.undo_reverts_and_learns,
            "Backspace after a correction reverts it and never corrects it again",
        );
        ui.horizontal(|ui| {
            ui.label("Minimum confidence to auto-apply:");
            ui.add(egui::Slider::new(
                &mut self.config.correction.min_confidence,
                0.0..=1.0,
            ));
        });
    }

    fn ai_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.config.ai.enabled,
            "Enable Mode 2 (local AI) for ambiguous words",
        );
        ui.label("Runs off the typing hot path; only consulted when the dictionary is unsure.");
        ui.label(
            egui::RichText::new(
                "Experimental: only works in a build compiled with --features llm.",
            )
            .weak()
            .italics(),
        );
        ui.horizontal(|ui| {
            ui.label("Local model (GGUF):");
            ui.text_edit_singleline(&mut self.config.ai.model_path);
        });
        ui.horizontal(|ui| {
            ui.label("Timeout (ms):");
            ui.add(egui::DragValue::new(&mut self.config.ai.timeout_ms).range(50..=2000));
        });
    }

    fn apps_tab(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.config.apps.skip_password_fields,
            "Skip password fields",
        );
        ui.separator();
        ui.label("Applications where corrections are disabled (executable name):");
        let mut remove: Option<usize> = None;
        for (i, app) in self.config.apps.ignored.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(app);
                if ui.button("✕").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.config.apps.ignored.remove(i);
        }
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.new_ignored);
            if ui.button("Add").clicked() && !self.new_ignored.trim().is_empty() {
                self.config
                    .apps
                    .ignored
                    .push(self.new_ignored.trim().to_string());
                self.new_ignored.clear();
            }
        });
    }

    fn dictionary_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Custom replacements");
            let customs: Vec<(String, String)> = self
                .perso
                .customs()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            for (from, to) in &customs {
                ui.horizontal(|ui| {
                    ui.label(format!("{from} → {to}"));
                    if ui.button("✕").clicked() {
                        self.perso.remove_custom(from);
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.custom_from);
                ui.label("→");
                ui.text_edit_singleline(&mut self.custom_to);
                if ui.button("Add").clicked()
                    && !self.custom_from.trim().is_empty()
                    && !self.custom_to.trim().is_empty()
                {
                    self.perso
                        .add_custom(self.custom_from.trim(), self.custom_to.trim());
                    self.custom_from.clear();
                    self.custom_to.clear();
                }
            });

            ui.separator();
            ui.heading("Learned words");
            let learned: Vec<String> = self
                .perso
                .learned_words()
                .map(|(w, _)| w.to_string())
                .collect();
            for w in &learned {
                ui.horizontal(|ui| {
                    ui.label(w);
                    if ui.button("✕").clicked() {
                        self.perso.forget(w);
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.new_learned);
                if ui.button("Add").clicked() && !self.new_learned.trim().is_empty() {
                    self.perso.learn(self.new_learned.trim(), 5.0);
                    self.new_learned.clear();
                }
            });

            ui.separator();
            ui.heading("Never-correct list");
            let blocked: Vec<String> = self.perso.blocked_words().map(|w| w.to_string()).collect();
            for w in &blocked {
                ui.horizontal(|ui| {
                    ui.label(w);
                    if ui.button("✕").clicked() {
                        self.perso.unblock(w);
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut self.new_blocked);
                if ui.button("Add").clicked() && !self.new_blocked.trim().is_empty() {
                    self.perso.block(self.new_blocked.trim());
                    self.new_blocked.clear();
                }
            });
        });
    }

    fn stats_tab(&mut self, ui: &mut egui::Ui) {
        // Refresh from the daemon's snapshot at most once a second.
        if self.last_poll.elapsed() > Duration::from_secs(1) {
            self.stats = crate::read_stats(&self.paths.stats);
            self.last_poll = Instant::now();
        }
        match &self.stats {
            Some(s) => {
                egui::Grid::new("stats").striped(true).show(ui, |ui| {
                    ui.label("Keystrokes");
                    ui.label(s.keystrokes.to_string());
                    ui.end_row();
                    ui.label("Corrections");
                    ui.label(s.corrections.to_string());
                    ui.end_row();
                    ui.label("Rejections");
                    ui.label(s.rejections.to_string());
                    ui.end_row();
                    ui.label("AI consultations");
                    ui.label(s.ai_consultations.to_string());
                    ui.end_row();
                    ui.label("Avg latency");
                    ui.label(format!("{} µs", s.avg_us));
                    ui.end_row();
                    ui.label("p50 latency");
                    ui.label(format!("{} µs", s.p50_us));
                    ui.end_row();
                    ui.label("p95 latency");
                    ui.label(format!("{} µs", s.p95_us));
                    ui.end_row();
                });
                ui.small(format!("({} latency samples)", s.samples));
            }
            None => {
                ui.label("No statistics yet — is the TypeSense daemon running?");
            }
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.add_space(4.0);
            self.tab_bar(ui);
            ui.add_space(4.0);
        });
        egui::TopBottomPanel::bottom("actions").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    self.save();
                }
                if ui.button("Reload").clicked() {
                    *self = SettingsApp::load(self.paths.clone());
                }
                ui.label(&self.status);
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::General => self.general_tab(ui),
            Tab::Correction => self.correction_tab(ui),
            Tab::Ai => self.ai_tab(ui),
            Tab::Apps => self.apps_tab(ui),
            Tab::Dictionary => self.dictionary_tab(ui),
            Tab::Stats => self.stats_tab(ui),
        });
    }
}
