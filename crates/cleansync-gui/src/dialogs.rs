use super::*;
use egui::{Align, Button, Layout, ScrollArea};
use sample::{Pair, Tab};

impl Desktop {
    pub(super) fn dialog(&mut self, ctx: &egui::Context) {
        let Some(mut view) = self.dialog.take() else {
            return;
        };
        let title = match &view {
            Dialog::Settings => "Settings",
            Dialog::About => "About CleanSync",
            Dialog::License(index) => theme::LICENSES[*index].0,
            Dialog::EditPairs => "Folder pairs",
            Dialog::Filters => "Filters",
            Dialog::NewProfile(_) => "New profile",
            Dialog::Message(name, _) => name.as_str(),
        };
        let title = title.to_owned();
        let mut close = false;
        let width: f32 = if matches!(view, Dialog::EditPairs | Dialog::License(_)) {
            548.
        } else {
            444.
        };
        let modal = egui::Modal::new(egui::Id::unique(&title))
            .frame(Frame::window(&ctx.global_style()).inner_margin(22))
            .show(ctx, |ui| {
                ui.set_width(width.min(ctx.content_rect().width() - 32.) - 46.);
                ui.heading(title.to_string());
                ui.add_space(6.);
                ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 176.).max(60.))
                    .show(ui, |ui| {
                        self.dialog_body(ui, &mut view);
                    });
                ui.add_space(12.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Dialog::NewProfile(name) = &view {
                        if ui
                            .add_enabled(!name.trim().is_empty(), Button::new("Create"))
                            .clicked()
                        {
                            self.profiles.push(name.trim().to_owned());
                            self.select(self.profiles.len() - 1);
                            self.preview.pairs = vec![Pair::default()];
                            close = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    } else if matches!(view, Dialog::License(_)) {
                        if ui.add(Button::new((Icon::Back.atom(), "Back"))).clicked() {
                            self.dialog = Some(Dialog::About);
                        }
                    } else {
                        close |= ui.button("Done").clicked();
                    }
                });
            });
        if !close && !modal.should_close() && self.dialog.is_none() {
            self.dialog = Some(view);
        }
    }

    fn dialog_body(&mut self, ui: &mut Ui, view: &mut Dialog) {
        match view {
            Dialog::Settings => {
                ui.horizontal(|ui| {
                    ui.label("Appearance");
                    controls::appearance(ui);
                });
                ui.separator();
                if ui
                    .checkbox(&mut self.preview.large, "Preview 1,000,000 sample files")
                    .changed()
                {
                    self.preview.ready = self.preview.included() > 0;
                    self.preview.tab = Tab::Changes;
                    self.table.reset_scroll();
                }
                ui.weak("Use Home and End to jump through the sample. No filesystem operations are performed.");
                if let Ok(state) = &self.state {
                    ui.label("Portable data");
                    ui.label(state.root.display().to_string());
                }
            }
            Dialog::About => {
                ui.label(format!(
                    "Version {} · {} · {}",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ));
                ui.weak("Desktop preview with synthetic comparison data.");
                ui.separator();
                for (i, (name, _)) in theme::LICENSES.iter().enumerate() {
                    if ui
                        .add(Button::new((Icon::Book.atom(), format!("{name} license"))))
                        .clicked()
                    {
                        self.dialog = Some(Dialog::License(i));
                    }
                }
            }
            Dialog::License(i) => {
                ui.label(theme::LICENSES[*i].1);
            }
            Dialog::Filters => {
                let git = ui.checkbox(&mut self.preview.respect_gitignore, "Respect .gitignore");
                ui.label("Extra exclusions");
                let extra = ui.add(
                    egui::TextEdit::multiline(&mut self.preview.extra)
                        .desired_width(f32::INFINITY)
                        .desired_rows(5),
                );
                if git.changed() || extra.changed() {
                    self.preview.ready = false;
                }
                ui.weak(
                    "One pattern per line. Only the sample rules are available in this preview.",
                );
            }
            Dialog::EditPairs => {
                let mut remove = None;
                for (i, pair) in self.preview.pairs.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("Pair {}", i + 1));
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                    for (name, path) in [
                        ("Source", &mut pair.source),
                        ("Destination", &mut pair.destination),
                    ] {
                        ui.label(name);
                        ui.horizontal(|ui| {
                            if controls::folder_field(ui, name, path).changed() {
                                self.preview.ready = false;
                            }
                        });
                    }
                    ui.separator();
                }
                if let Some(i) = remove {
                    self.preview.pairs.remove(i);
                    self.preview.ready = false;
                }
                if ui
                    .add(Button::new((Icon::Plus.atom(), "Add pair")))
                    .clicked()
                {
                    self.preview.pairs.push(Pair::default());
                    self.preview.ready = false;
                }
            }
            Dialog::NewProfile(name) => {
                ui.label("Profile name");
                ui.text_edit_singleline(name);
            }
            Dialog::Message(_, message) => {
                ui.label(message.as_str());
            }
        }
    }
}
