use super::*;
use egui::{Align, Button, Layout, ScrollArea};
use sample::Tab;

impl Desktop {
    pub(super) fn dialog(&mut self, ctx: &egui::Context) {
        let Some(mut view) = self.dialog.take() else {
            return;
        };
        let title = match &view {
            Dialog::Settings => "Settings",
            Dialog::About => "About CleanSync",
            Dialog::License(index) => theme::LICENSES[*index].0,
            Dialog::EditPairs(_) => "Edit profile",
            Dialog::Filters(_) => "Filters",
            Dialog::Scanning(_) => "Comparing folders",
            Dialog::Ignored(_) => "Ignored path",
            Dialog::NewProfile(_) => "New profile",
            Dialog::Message(name, _) => name.as_str(),
        };
        let title = title.to_owned();
        let mut close = false;
        let width: f32 = if matches!(view, Dialog::EditPairs(_) | Dialog::License(_)) {
            548.
        } else {
            444.
        };
        let modal = egui::Modal::new(egui::Id::unique(&title))
            .frame(Frame::window(&ctx.global_style()).inner_margin(22))
            .show(ctx, |ui| {
                ui.set_width(width.min(ctx.content_rect().width() - 32.) - 46.);
                ui.horizontal(|ui| {
                    ui.heading(&title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close |= controls::icon_button(ui, Icon::Close, "Close dialog").clicked();
                    });
                });
                ui.add_space(6.);
                ScrollArea::vertical()
                    .max_height(
                        (ctx.content_rect().height()
                            - 180.
                            - if matches!(&view,Dialog::Filters(f) if f.has_error()) {
                                50.
                            } else {
                                0.
                            })
                        .max(60.),
                    )
                    .show(ui, |ui| {
                        self.dialog_body(ui, &mut view);
                    });
                if let Dialog::Filters(draft) = &view {
                    draft.show_error(ui);
                }
                ui.add_space(12.);
                ui.spacing_mut().button_padding = vec2(12., 6.);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 32.),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if let Dialog::EditPairs(draft) = &mut view {
                            close |= draft.save(ui, self);
                        } else if let Dialog::Filters(draft) = &mut view {
                            close |= draft.save(ui, self);
                        } else if let Dialog::Scanning(job) = &view {
                            job.buttons(ui);
                        } else if let Dialog::Ignored(_) = &view {
                            close |= ui.button("Close").clicked();
                        } else if let Dialog::NewProfile(name) = &view {
                            if ui
                                .add_enabled(!name.trim().is_empty(), Button::new("Create"))
                                .clicked()
                            {
                                self.profiles.push(Session::new(name.trim().to_owned()));
                                self.select(self.profiles.len() - 1);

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
                    },
                );
            });
        let dismissed = close || modal.should_close();
        if let Dialog::Scanning(job) = &view {
            if dismissed {
                job.cancel();
            }
            self.dialog = Some(view);
        } else if !dismissed && self.dialog.is_none() {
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
                    self.preview.scan = None;
                    self.preview.ready = self.preview.large && self.preview.included() > 0;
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
                ui.weak("Read-only folder scanning. Synchronization is in development.");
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
            Dialog::Filters(draft) => draft.body(ui),
            Dialog::EditPairs(draft) => draft.body(ui, self.picker),
            Dialog::Scanning(job) => job.body(ui, &self.preview),
            Dialog::Ignored(info) => info.show(ui),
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
