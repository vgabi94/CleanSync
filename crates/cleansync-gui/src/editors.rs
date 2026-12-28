//! Modal edits stay local until the user applies them.
use super::*;
use cleansync_api::Filters;
use egui::{Button, TextEdit};
use sample::Pair;

pub(super) struct Pairs {
    name: String,
    pairs: Vec<Pair>,
    respect_gitignore: bool,
    respect_changed: bool,
}

impl Pairs {
    pub fn new(app: &Desktop) -> Self {
        Self {
            name: app.profiles[app.selected].name.clone(),
            pairs: app.preview.pairs.clone(),
            respect_gitignore: app.preview.filters.respect_gitignore.unwrap_or(true),
            respect_changed: false,
        }
    }

    pub fn body(&mut self, ui: &mut Ui, picker: controls::Picker) {
        // An incomplete profile is not written to disk.
        let complete = |p: &Pair| !p.source.trim().is_empty() && !p.destination.trim().is_empty();
        ui.weak(if self.pairs.iter().all(complete) {
            "Save profile keeps these changes for next time."
        } else {
            "Choose both folders in every pair, or these changes will not be kept."
        });
        ui.add(
            TextEdit::singleline(&mut self.name)
                .hint_text("Profile name")
                .desired_width(f32::INFINITY),
        );
        let count = self.pairs.len();
        let mut remove = None;
        for (i, pair) in self.pairs.iter_mut().enumerate() {
            ui.push_id(pair.id, |ui| {
                // Two fields share what the arrow, remove button and three gaps leave.
                let used = 20. + theme::CONTROL_HEIGHT + 3. * ui.spacing().item_spacing.x;
                let w = (ui.available_width() - used) / 2.;
                ui.horizontal(|ui| {
                    for (label, path) in [
                        ("Source", &mut pair.source),
                        ("Destination", &mut pair.destination),
                    ] {
                        if label == "Destination" {
                            let (_, r) = ui.allocate_space(vec2(20., 28.));
                            Icon::Right.draw(ui, r.center(), muted(ui));
                        }
                        ui.allocate_ui(vec2(w, 28.), |ui| {
                            let response = controls::folder_field(
                                ui,
                                &format!("{label} for pair {}", i + 1),
                                path,
                                picker,
                            );
                            tip(&response, path);
                            ui.ctx().accesskit_node_builder(response.id, |node| {
                                node.set_label(format!("{label} for pair {}", i + 1))
                            });
                        });
                    }
                    let label = format!("Remove pair {}", i + 1);
                    let button = ui.add_enabled_ui(count > 1, |ui| {
                        controls::icon_button(ui, Icon::Delete, &label)
                    });
                    if button.inner.clicked() {
                        remove = Some(i);
                    }
                });
            });
        }
        if let Some(i) = remove {
            self.pairs.remove(i);
        }
        if ui
            .add(Button::new((Icon::Plus.atom(), "Add folder pair")).frame(false))
            .clicked()
        {
            self.pairs.push(Pair::default());
            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
        }
        ui.add_space(4.);
        if ui
            .checkbox(&mut self.respect_gitignore, "Respect .gitignore")
            .changed()
        {
            self.respect_changed = true;
        }
    }

    pub fn save(&mut self, ui: &mut Ui, app: &mut Desktop) -> bool {
        if ui
            .add_enabled(!self.name.trim().is_empty(), primary("Save profile"))
            .clicked()
        {
            let name = self.name.trim();
            let respect_diff = self.respect_changed
                && app.preview.filters.respect_gitignore != Some(self.respect_gitignore);
            if name != app.profiles[app.selected].name
                || self.pairs != app.preview.pairs
                || respect_diff
            {
                let prev_pairs = app.preview.pairs.clone();
                app.profiles[app.selected].name = name.to_owned();
                app.preview.pairs = std::mem::take(&mut self.pairs);
                // Invalidate saved bypasses if a pair was removed or had either root replaced,
                // while carrying them through pair reordering.
                app.preview.filters.bypasses.retain(|b| {
                    let Some(curr) = app.preview.pairs.iter().find(|p| p.id == b.pair_id) else {
                        return false;
                    };
                    let Some(prev) = prev_pairs.iter().find(|p| p.id == b.pair_id) else {
                        return true;
                    };
                    curr.source == prev.source && curr.destination == prev.destination
                });
                if self.respect_changed {
                    app.preview.filters.respect_gitignore = Some(self.respect_gitignore);
                }
                app.preview.invalidate();
                app.table.reset_scroll();
            }
            app.persist_selected_profile();
            return true;
        }
        if ui.button("Duplicate").clicked() {
            let copy_name = format!("{} copy", self.name.trim());
            let mut copy_preview = Preview::empty(
                app.state
                    .as_ref()
                    .map_or(true, |s| s.settings.respect_gitignore),
            );
            copy_preview.pairs = self
                .pairs
                .iter()
                .map(|p| Pair {
                    id: cleansync_api::FolderPair::new(&p.source, &p.destination).id,
                    source: p.source.clone(),
                    destination: p.destination.clone(),
                    excluded: false,
                })
                .collect();
            copy_preview.mode = app.preview.mode;
            copy_preview.comparison = app.preview.comparison;
            copy_preview.filters = app.preview.filters.clone();
            copy_preview.safety = app.preview.safety.clone();
            app.profiles.push(Session {
                id: None,
                name: copy_name,
                draft: Some(copy_preview),
                history: None,
                unsupported_custom: None,
            });
            app.select(app.profiles.len() - 1);
            app.persist_selected_profile();
            return true;
        }
        ui.button("Cancel").clicked()
    }
}

pub(super) struct FilterDraft {
    rules: Filters,
    exclusions: String,
    includes: String,
    pair_labels: std::collections::HashMap<cleansync_api::PairId, String>,
    error: Option<String>,
}

impl FilterDraft {
    pub fn new(filters: &Filters, pairs: &[Pair]) -> Self {
        let pair_labels = pairs
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let name = std::path::Path::new(&p.source)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Pair {}", idx + 1));
                (p.id, name)
            })
            .collect();
        Self {
            rules: filters.clone(),
            exclusions: filters.exclude.join("\n"),
            includes: filters.include.join("\n"),
            pair_labels,
            error: None,
        }
    }

    fn validate(&mut self) -> Result<(), cleansync_api::SyncError> {
        self.rules.set_extra_exclusions(&self.exclusions)?;
        self.rules.include = self.includes.lines().map(str::to_owned).collect();
        self.rules.validate()
    }

    pub fn body(&mut self, ui: &mut Ui) {
        ui.weak("Excluded paths are protected on both sides.");
        let respect = self.rules.respect_gitignore.get_or_insert(true);
        let compact = ui.ctx().content_rect().height() < 620.;
        egui::Grid::new(("git filters", compact))
            .num_columns(if compact { 2 } else { 1 })
            .show(ui, |ui| {
                ui.checkbox(respect, "Respect .gitignore");
                if compact {
                    ui.checkbox(
                        &mut self.rules.exclude_git_directory,
                        "Exclude .git metadata",
                    );
                }
                ui.end_row();
                for (i, (value, label)) in [
                    (&mut self.rules.read_nested_rules, "Read nested rules"),
                    (&mut self.rules.inherit_parent_rules, "Inherit parent rules"),
                    (&mut self.rules.use_global_gitignore, "Use global Git rules"),
                    (
                        &mut self.rules.use_git_info_exclude,
                        "Use .git/info/exclude",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.add_enabled(*respect, egui::Checkbox::new(value, label));
                    if !compact || i % 2 == 1 {
                        ui.end_row();
                    }
                }
                if !compact {
                    ui.checkbox(
                        &mut self.rules.exclude_git_directory,
                        "Exclude .git metadata",
                    );
                    ui.end_row();
                }
            });
        ui.add_space(6.);
        ui.horizontal(|ui| {
            ui.strong("Extra exclusions");
            ui.weak("One pattern per line");
        });
        if patterns(ui, "Extra exclusions", &mut self.exclusions, 4) {
            self.error = None;
        }
        ui.collapsing("Only sync these", |ui| {
            ui.weak("Leave empty to sync everything that isn't excluded.");
            if patterns(ui, "Only sync these", &mut self.includes, 3) {
                self.error = None;
            }
        });
        ui.add_space(8.);
        ui.horizontal(|ui| {
            ui.strong("Saved bypasses");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let count = self.rules.bypasses.len();
                let summary = match count {
                    0 => "None".into(),
                    1 => "1 bypass".into(),
                    n => format!("{n} bypasses"),
                };
                ui.weak(summary);
            });
        });
        if self.rules.bypasses.is_empty() {
            ui.weak("No saved bypasses.");
        } else {
            let mut remove_idx = None;
            for (idx, bypass) in self.rules.bypasses.iter().enumerate() {
                let pair_name = self
                    .pair_labels
                    .get(&bypass.pair_id)
                    .map(String::as_str)
                    .unwrap_or("Pair");
                let rel = bypass.path.as_path().display().to_string();
                let (label, target_desc) = match bypass.scope {
                    cleansync_api::BypassScope::Path => {
                        (format!("{pair_name} / {rel}"), rel.clone())
                    }
                    cleansync_api::BypassScope::Rule => (
                        format!("{pair_name} · All matching"),
                        format!("all paths matching {}", bypass.pattern),
                    ),
                };
                egui::Frame::new()
                    .fill(color(ui, 0xf3f7fc, 0x162436))
                    .corner_radius(5)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let btn = ui.add(
                                        Button::new(
                                            egui::RichText::new("Remove")
                                                .font(theme::bold(13.))
                                                .color(accent(ui)),
                                        )
                                        .frame(false),
                                    );
                                    tip(
                                        &btn,
                                        &format!(
                                            "Remove bypass for {target_desc} ({} from {})",
                                            bypass.pattern, bypass.rule_source
                                        ),
                                    );
                                    if btn.clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    ui.weak(&bypass.pattern).on_hover_text(&bypass.rule_source);
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&label).strong(),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&label);
                                        },
                                    );
                                },
                            );
                        });
                    });
            }
            if let Some(idx) = remove_idx {
                self.rules.bypasses.remove(idx);
            }
        }
    }

    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    pub fn show_error(&self, ui: &mut Ui) {
        if let Some(message) = &self.error {
            ui.add(
                egui::Label::new(egui::RichText::new(message).color(ui.visuals().error_fg_color))
                    .truncate(),
            )
            .on_hover_text(message);
        }
    }

    pub fn save(&mut self, ui: &mut Ui, app: &mut Desktop) -> bool {
        if ui.add(primary("Apply filters")).clicked() {
            if let Err(e) = self.validate() {
                self.error = Some(
                    e.message
                        .replace("filters.exclude", "Extra exclusions")
                        .replace("filters.include", "Only sync these"),
                );
                return false;
            }
            if self.rules != app.preview.filters {
                app.preview.filters = self.rules.clone();
                app.preview.invalidate();
                app.table.reset_scroll();
                if app.profiles[app.selected].id.is_some() {
                    app.persist_selected_profile();
                }
            }
            return true;
        }
        ui.button("Cancel").clicked()
    }
}

fn primary(label: &str) -> Button<'_> {
    Button::new(egui::RichText::new(label).color(egui::Color32::WHITE))
        .fill(egui::Color32::from_rgb(34, 91, 211))
}

fn patterns(ui: &mut Ui, name: &str, text: &mut String, rows: usize) -> bool {
    let edit = ui.add(
        TextEdit::multiline(text)
            .desired_width(f32::INFINITY)
            .desired_rows(rows),
    );
    ui.ctx()
        .accesskit_node_builder(edit.id, |node| node.set_label(name));
    edit.changed()
}
