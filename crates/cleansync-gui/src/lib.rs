//! Desktop interface for the CleanSync application API.

mod controls;
#[cfg(test)]
mod tests;
mod theme;

use cleansync_api::{PortableState, SyncMode};
use controls::Icon;
use eframe::egui::{self, Align, Button, Frame, Layout, RichText, ScrollArea, Ui, Vec2, vec2};

fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon/cleansync.png"))
        .expect("validated CleanSync icon")
}

pub fn run(state: Result<PortableState, String>) -> eframe::Result {
    let icon = app_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon.clone())
            .with_inner_size([548.0, 372.0])
            .with_min_inner_size([380.0, 240.0]),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "CleanSync",
        options,
        Box::new(move |cc| Ok(Box::new(Desktop::new(&cc.egui_ctx, state, icon)))),
    )
}

struct Desktop {
    state: Result<PortableState, String>,
    logo: egui::TextureHandle,
    license: Option<usize>,
    preview: PairPreview,
}

impl Desktop {
    fn new(
        ctx: &egui::Context,
        state: Result<PortableState, String>,
        icon: egui::IconData,
    ) -> Self {
        theme::install(ctx);
        let logo = ctx.load_texture(
            "CleanSync",
            egui::ColorImage::from(icon),
            Default::default(),
        );
        Self {
            state,
            logo,
            license: None,
            preview: PairPreview::default(),
        }
    }

    fn header(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.image((self.logo.id(), Vec2::splat(46.)));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                ui.label(RichText::new("CleanSync").font(theme::bold(22.)));
                ui.label(RichText::new(env!("CARGO_PKG_VERSION")).weak().small());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), controls::appearance);
        });
    }

    fn content(&mut self, ui: &mut Ui) {
        if let Some(mut index) = self.license {
            ui.horizontal_wrapped(|ui| {
                if ui.add(Button::new((Icon::Back.atom(), "Back"))).clicked() {
                    self.license = None;
                }
                for (i, (name, _)) in theme::LICENSES.iter().enumerate() {
                    if ui.selectable_value(&mut index, i, *name).clicked() {
                        self.license = Some(i);
                    }
                }
            });
            ui.separator();
            ScrollArea::vertical().id_salt(index).show(ui, |ui| {
                ui.label(theme::LICENSES[index].1);
            });
            return;
        }
        ScrollArea::vertical().show(ui, |ui| {
            self.header(ui);
            ui.add_space(10.);
            Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().window_stroke)
                .corner_radius(8)
                .inner_margin(16)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match &self.state {
                        Ok(_) => self.preview.show(ui),
                        Err(error) => {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                "Unable to start CleanSync",
                            );
                            ui.label(error);
                        }
                    }
                });
            ui.add_space(6.);
            if let Ok(state) = &self.state {
                ui.label(
                    RichText::new(format!("Portable data   {}", state.root.display()))
                        .small()
                        .weak(),
                );
            }
            if ui
                .add(Button::new((Icon::Book.atom(), "Font licenses")).frame(false))
                .clicked()
            {
                self.license = Some(0);
            }
        });
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(20))
            .show(ui, |ui| self.content(ui));
    }
}

/// Interactive control preview until the multi-pair review screen lands.
/// Its fields never create a profile, scan a folder or start a job.
#[derive(Default)]
struct PairPreview {
    source: String,
    destination: String,
    excluded: bool,
    mode: SyncMode,
}

impl PairPreview {
    fn show(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("Folder pair");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut self.excluded, "Exclude");
            });
        });
        ui.add_enabled_ui(!self.excluded, |ui| {
            for (name, value) in [
                ("Source", &mut self.source),
                ("Destination", &mut self.destination),
            ] {
                ui.horizontal(|ui| {
                    let label = ui
                        .allocate_ui_with_layout(
                            vec2(84., theme::CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_min_width(84.);
                                ui.label(name)
                            },
                        )
                        .inner;
                    controls::folder_field(ui, name, value).labelled_by(label.id);
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 16.;
            for (mode, label) in [
                (SyncMode::Update, "Update"),
                (SyncMode::Mirror, "Mirror"),
                (SyncMode::TwoWay, "Two-way"),
            ] {
                ui.scope(|ui| {
                    if self.mode == mode {
                        let accent = ui.visuals().hyperlink_color;
                        ui.visuals_mut().widgets.inactive.fg_stroke.color = accent;
                        ui.visuals_mut().widgets.inactive.bg_stroke.color = accent;
                    }
                    ui.radio_value(&mut self.mode, mode, label);
                });
            }
        });
        ui.separator();
        ui.weak("Preview only. No files will be changed.");
    }
}
