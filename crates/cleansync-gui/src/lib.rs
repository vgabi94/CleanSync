//! Native desktop client for the shared read-only scanner.
mod controls;
mod dialogs;
mod editors;
mod layout;
mod review;
mod sample;
mod scan;
mod sidebar;
mod table;
#[cfg(test)]
mod tests;
mod theme;
mod transfer;
mod workspace;

use cleansync_api::{DesktopLayout, OsTrashAdapter, PortableState, TrashAdapter};
use controls::Icon;
use eframe::egui::{self, Frame, Ui, Vec2, vec2};
use layout::*;
use sample::Preview;
use std::sync::Arc;

fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon/cleansync.png"))
        .expect("validated CleanSync icon")
}

pub fn run(state: Result<PortableState, String>) -> eframe::Result {
    let layout = state
        .as_ref()
        .map(|s| s.settings.desktop)
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(app_icon())
            .with_title("CleanSync")
            .with_inner_size([layout.width, layout.height])
            .with_min_inner_size([520., 440.]),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "CleanSync",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(Desktop::new(state)))
        }),
    )
}

enum Dialog {
    Settings,
    Comparison(cleansync_api::Comparison),
    SyncSettings(dialogs::SyncDraft),
    ConfirmSync(dialogs::ConfirmDraft),
    McpPolicy(cleansync_api::McpPolicy),
    About,
    License(usize),
    EditPairs(editors::Pairs),
    Filters(editors::FilterDraft),
    Scanning(scan::Job),
    Transferring(transfer::TransferJob),
    Interrupted(transfer::InterruptedDraft),
    Report(cleansync_api::RunRecord),
    Ignored(scan::Explanation),
    NewProfile(String),
    Message(String, String),
}

struct Session {
    name: String,
    draft: Option<Preview>,
    history: Option<&'static sample::Profile>,
}
impl Session {
    fn new(name: String) -> Self {
        Self {
            name,
            draft: None,
            history: None,
        }
    }
}

struct Desktop {
    state: Result<PortableState, String>,
    profiles: Vec<Session>,
    picker: controls::Picker,
    trash: Arc<dyn TrashAdapter>,
    selected: usize,
    preview: Preview,
    normal_size: Vec2,
    sidebar_width: f32,
    collapsed: bool,
    drawer: bool,
    pairs_height: f32,
    table: table::Table,
    dialog: Option<Dialog>,
}

impl Desktop {
    fn new(state: Result<PortableState, String>) -> Self {
        let layout = state
            .as_ref()
            .map(|s| s.settings.desktop)
            .unwrap_or_default();
        let mut table = table::Table::default();
        table.split = layout.column_offset;
        let respect = state
            .as_ref()
            .map_or(true, |s| s.settings.respect_gitignore);
        Self {
            state,
            profiles: vec![Session::new("Untitled".into())],
            picker: controls::pick_folder,
            trash: Arc::new(OsTrashAdapter),
            selected: 0,
            preview: Preview::empty(respect),
            normal_size: vec2(layout.width, layout.height),
            sidebar_width: layout.sidebar_width,
            collapsed: layout.collapsed,
            drawer: false,
            pairs_height: layout.pairs_height,
            table,
            dialog: None,
        }
    }

    fn sidebar_visible(&self, width: f32) -> bool {
        !self.collapsed && width >= self.sidebar_width + MIN_WORK
    }

    fn content(&mut self, ui: &mut Ui) {
        if let Err(message) = &self.state {
            Frame::new().inner_margin(24).show(ui, |ui| {
                ui.heading("Unable to start CleanSync");
                ui.label(message);
            });
            return;
        }
        self.poll_scan(ui.ctx());
        self.poll_transfer(ui.ctx());
        if let Some(view) = &mut self.preview.scan
            && let Err(message) = view.poll(ui.ctx())
        {
            self.dialog = Some(Dialog::Message("Cannot update results".into(), message));
        }
        let bounds = ui.max_rect();
        let wide = self.sidebar_visible(bounds.width());
        let mut work = bounds;
        if wide {
            self.drawer = false;
            work.min.x += self.sidebar_width;
            let side = rect(
                bounds.left(),
                bounds.top(),
                self.sidebar_width,
                bounds.height(),
            );
            self.sidebar(&mut child(ui, side), false);
            let delta = splitter(
                ui,
                rect(side.right() - 3., side.top(), 6., side.height()),
                true,
                "profiles width",
            );
            self.sidebar_width = (self.sidebar_width + delta).clamp(256., 380.);
        }
        let mut workspace = child(ui, work);
        workspace
            .painter()
            .rect_filled(work, 0, workspace.visuals().window_fill);
        self.workspace(&mut workspace, !wide);

        if self.drawer {
            let id = egui::Id::unique("profile drawer");
            let area = egui::Modal::default_area(id).anchor(egui::Align2::LEFT_TOP, Vec2::ZERO);
            let modal = egui::Modal::new(id)
                .area(area)
                .frame(Frame::NONE.fill(ui.visuals().panel_fill))
                .show(ui.ctx(), |ui| {
                    ui.set_width(SIDEBAR);
                    ui.set_height(bounds.height());
                    self.sidebar(ui, true);
                });
            if modal.should_close() || self.dialog.is_some() {
                self.drawer = false;
            }
        }
        self.dialog(ui.ctx());
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let zoom = ui.ctx().zoom_factor();
        ui.input(|input| {
            let view = input.viewport();
            if view.maximized != Some(true)
                && view.minimized != Some(true)
                && view.fullscreen != Some(true)
                && let Some(inner) = view.inner_rect
                && inner.is_positive()
            {
                self.normal_size = inner.size() * zoom;
            }
        });
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| self.content(ui));
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Ok(state) = &self.state
            && let Err(error) = state.save_layout(DesktopLayout {
                width: self.normal_size.x.round(),
                height: self.normal_size.y.round(),
                sidebar_width: self.sidebar_width.round(),
                collapsed: self.collapsed,
                pairs_height: self.pairs_height.round(),
                column_offset: self.table.split.round(),
            })
        {
            tracing::warn!(%error, "Could not save desktop layout");
        }
    }
}
