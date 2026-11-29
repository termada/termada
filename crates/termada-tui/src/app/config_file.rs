//! Loading, following and saving the config file.

use super::*;

impl App {
    /// Loads Termada's settings and shows any notices; a broken file keeps
    /// the config already in use.
    pub(super) fn load_config(&mut self, reload: bool) {
        let Some(source) = termada_config::source() else {
            return;
        };
        let had_error = self.view.config_error.is_some();
        let notices = self
            .view
            .set_config(termada_config::load_source(&source), &source);
        // Errors and warnings name the file, so they stand in for the
        // line saying which settings are in use.
        let file = source.file().display();
        if !notices.is_empty() {
            self.view.message = Some(notices.join("; "));
        } else if reload {
            self.view.tell(format!("reloaded {file}"));
        } else if had_error {
            // The file's earlier error no longer holds.
            self.view.message = None;
        }
        self.load_window_layout();
        let at = changed_at(source.file(), &self.view.config.config.theme);
        self.settings_seen = Some((source.clone(), at));
        self.apply_mouse_capture();
        self.view.set_docks(
            layout::width_class(self.area.width, self.phone_max()) == layout::WidthClass::Docked,
        );
    }

    /// Loads `layout.toml`. A broken file keeps the layout in use and
    /// writes the reason beside it.
    fn load_window_layout(&mut self) {
        let Some(path) = termada_config::layout_path() else {
            return;
        };
        if let Some(choice) = termada_config::layout_choice_path() {
            match termada_config::load_layout_choice(&choice) {
                Ok(loaded) => self.view.layout_choice = loaded,
                Err(why) => {
                    self.view.message = Some(format!("{}: {why}", choice.display()));
                }
            }
        }
        let reason = path.with_extension("toml.error");
        match termada_config::load_layout(&path) {
            Ok(layout) => {
                self.view.window_layout = layout;
                let _ = std::fs::remove_file(&reason);
            }
            Err(why) => {
                let _ = std::fs::write(&reason, format!("{why}\n"));
                self.view.message = Some(format!(
                    "{}: {why}; keeping the last good layout",
                    path.display()
                ));
            }
        }
    }

    /// Keeps the layout choice on disk, where every window reads it.
    pub(super) fn save_layout_choice(&mut self) {
        let Some(path) = termada_config::layout_choice_path() else {
            return;
        };
        if let Err(why) = termada_config::save_layout_choice(&path, &self.view.layout_choice) {
            self.view.message = Some(format!("{}: {why}", path.display()));
        }
    }

    /// Switches this machine's windows to layout `name`.
    pub(super) fn choose_layout(&mut self, name: &str) {
        self.view.layout_choice.layout = Some(name.to_owned());
        self.save_layout_choice();
        self.view.tell(format!("Layout: {name}"));
    }

    /// Switches to the layout after the one in force.
    pub(super) fn next_layout(&mut self) {
        let width = self.area.width;
        let layouts = &self.view.window_layout;
        let now = layouts.active_name(self.view.layout_choice.layout.as_deref(), width);
        let names = layouts.names(width);
        let at = names.iter().position(|n| *n == now).unwrap_or(0);
        let next = names[(at + 1) % names.len()].to_owned();
        self.choose_layout(&next);
    }

    /// Shows the next view of the first stack on screen.
    pub(super) fn next_stack_view(&mut self) {
        if let Some((key, index)) = crate::draw::custom::next_stack(&self.view, self.area) {
            self.view.layout_choice.stacks.insert(key, index);
            self.save_layout_choice();
        }
    }

    /// True while the settings file is checked for changes.
    pub(super) fn watching_settings(&self) -> bool {
        self.view.config.config.ui.reload_on_change
    }

    /// Loads the settings again when their file changes; quietly, as the
    /// person did not ask for it here. A file that does not load says so.
    pub(super) fn follow_settings(&mut self) {
        if !self.watching_settings() || self.settings_checked.elapsed() < SETTINGS_EVERY {
            return;
        }
        self.settings_checked = Instant::now();
        let now = termada_config::source().map(|source| {
            let at = changed_at(source.file(), &self.view.config.config.theme);
            (source, at)
        });
        if now != self.settings_seen {
            self.load_config(false);
        }
    }

    /// Termada's config file path.
    pub(super) fn own_config(&mut self) -> Result<Option<PathBuf>, termada_config::ConfigError> {
        let Some(source) = termada_config::source() else {
            return Ok(None);
        };
        Ok(Some(source.termada().to_path_buf()))
    }

    /// Makes `changes` to the config file and loads it again, saying
    /// what changed, or why nothing did.
    pub(super) fn save_settings(&mut self, changes: &[(String, termada_config::Change)]) {
        match crate::settings::save(changes) {
            Ok(_) => {
                self.load_config(false);
                if let Some(Overlay::Settings(page)) = &mut self.view.overlay {
                    page.mode = SettingsMode::Browse;
                }
                // A file with an error of its own still says so.
                if self.view.config_error.is_none() {
                    self.view.tell(saved_words(changes, &self.view.keymap));
                }
            }
            Err(e) => self.view.message = Some(crate::settings::refusal(&e)),
        }
    }

    /// Turns `reload_on_change` on or off in Termada's config file.
    pub(super) fn set_reload_on_change(&mut self, on: bool) {
        let saved = self.own_config().and_then(|path| {
            path.map(|path| termada_config::set_reload_on_change(&path, on))
                .transpose()
        });
        match saved {
            Ok(Some(())) => {
                self.load_config(false);
                self.view.tell(if on {
                    "the config reloads when it changes"
                } else {
                    "the config reloads only when asked: prefix R"
                });
            }
            Ok(None) => {
                self.view.message =
                    Some("cannot find the config folder: set HOME or TERMADA_HOME".into());
            }
            Err(e) => self.view.message = Some(e.to_string()),
        }
    }

    /// Opens the config file in an editor over the focused pane, creating
    /// its folder and an empty file first.
    pub(super) fn edit_config(&mut self, path: &std::path::Path) {
        let Some(pane) = self.view.focused() else {
            self.view.message = Some("open a pane first".into());
            return;
        };
        // On another machine, its config file is the one its daemon reads.
        if self.machines[self.focused_machine()].target.is_remote() {
            let what = JobFor::Edit {
                pane,
                line: None,
                after: After::RevealZoomed,
            };
            self.run_job(Job::ConfigFile, what);
            return;
        }
        if let Err(e) = self.own_config() {
            self.view.message = Some(e.to_string());
            return;
        }
        let created = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map(drop)
            });
        if let Err(e) = created {
            self.view.message = Some(format!("cannot create {}: {e}", path.display()));
            return;
        }
        let file = path.to_path_buf();
        let effect = control::edit_file(pane, self.editor(), file, None, After::RevealZoomed);
        self.run_effects(vec![effect]);
    }
}
