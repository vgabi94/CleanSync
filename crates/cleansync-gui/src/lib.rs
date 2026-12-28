//! Native desktop client for the shared read-only scanner.
mod controls;
mod dialogs;
mod editors;
mod layout;
mod monitor;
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

use cleansync_api::{
    DEFAULT_RELEASES_URL, DesktopLayout, HistoryStore, HttpReleaseTransport, InstallError,
    InstallOutcome, OsRestartRunner, OsTrashAdapter, PortableState, ProfileStore, ReleaseOffer,
    ReleaseTarget, ReleaseTransport, RestartRunner, TrashAdapter, UpdateCheckOutcome,
    UpdateConsent, UpdateInstallPhase, UpdateInstallProgress, check_for_updates,
    cleanup_update_artifacts, install_verified_release, plan_store::now_unix_s,
};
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

/// Open the updated app with the options this one was started with.
fn relaunch(exe: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .spawn()
        .map(drop)
}

enum Dialog {
    Settings,
    Comparison(cleansync_api::Comparison),
    SyncSettings(dialogs::SyncDraft),
    ConfirmSync(dialogs::ConfirmDraft),
    Conflict(dialogs::ConflictDraft),
    McpPolicy(cleansync_api::McpPolicy),
    About,
    GplLicense,
    ThirdPartyNotices,
    License(usize),
    EditPairs(editors::Pairs),
    Filters(editors::FilterDraft),
    Scanning(scan::Job),
    Transferring(transfer::TransferJob),
    Interrupted(transfer::InterruptedDraft),
    Report(cleansync_api::RunRecord),
    History(Vec<cleansync_api::RunRecord>),
    UpdateAvailable(ReleaseOffer),
    InstallingUpdate(UpdateInstallJob),
    Ignored(scan::Explanation),
    NewProfile(String),
    Message(String, String),
}

struct UnsupportedCustomProfile {
    path: std::path::PathBuf,
}

struct Session {
    id: Option<String>,
    name: String,
    draft: Option<Preview>,
    history: Option<&'static sample::Profile>,
    unsupported_custom: Option<UnsupportedCustomProfile>,
}
impl Session {
    fn new(name: String) -> Self {
        Self {
            id: None,
            name,
            draft: None,
            history: None,
            unsupported_custom: None,
        }
    }
}

fn unsupported_custom_dialog(name: &str, path: &std::path::Path) -> Dialog {
    Dialog::Message(
        "Unsupported profile".into(),
        format!(
            "\"{name}\" uses Custom sync mode, which is no longer supported.\n\n\
             Your existing profile file was left untouched at:\n\
             {}\n\n\
             Create a profile under a different name, or choose Update, Mirror, or Two-way in the file and remove the custom_rules section.",
            path.display()
        ),
    )
}

fn discover_unsupported_custom_profiles(
    root: &std::path::Path,
    loaded_filenames: &std::collections::HashSet<std::ffi::OsString>,
) -> Vec<(String, std::path::PathBuf)> {
    let dir = root.join("profiles");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("toml")
                && path
                    .file_name()
                    .is_some_and(|name| !loaded_filenames.contains(name))
        })
        .collect();
    paths.sort();

    let mut found = Vec::new();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let fallback = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Custom profile");
        if let Some(name) = cleansync_api::Profile::legacy_custom_name(&text) {
            let name = if name.trim().is_empty() {
                fallback.to_owned()
            } else {
                name
            };
            found.push((name, path));
        }
    }
    found
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum UpdateUiStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseOffer),
    Unsupported(String),
    Error(String),
}

struct UpdateCheckJob {
    manual: bool,
    worker: std::thread::JoinHandle<UpdateCheckOutcome>,
}

struct UpdateInstallJob {
    pub version: String,
    pub token: cleansync_api::CancellationToken,
    pub progress: Arc<std::sync::Mutex<UpdateInstallProgress>>,
    pub worker: Option<std::thread::JoinHandle<Result<InstallOutcome, InstallError>>>,
}

impl Drop for UpdateInstallJob {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.token.cancel();
        }
    }
}

struct Desktop {
    state: Result<PortableState, String>,
    profiles: Vec<Session>,
    picker: controls::Picker,
    open_file: fn(&std::path::Path) -> std::io::Result<()>,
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
    settings_draft: dialogs::SettingsDraft,
    update_transport: Arc<dyn ReleaseTransport>,
    update_restart: Arc<dyn RestartRunner>,
    /// Starts the updated app. This one closes once it succeeds.
    relaunch: fn(&std::path::Path) -> std::io::Result<()>,
    exe_path_override: Option<std::path::PathBuf>,
    update_endpoint: String,
    update_target: ReleaseTarget,
    installed_version: String,
    startup_update_checked: bool,
    update_job: Option<UpdateCheckJob>,
    update_status: UpdateUiStatus,
    dismissed_update_version: Option<String>,
    app_icon_tex: Option<egui::TextureHandle>,
    #[cfg(test)]
    now_override_unix_s: Option<i64>,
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
        let settings_draft = state
            .as_ref()
            .map(|s| dialogs::SettingsDraft::from_settings(&s.settings))
            .unwrap_or_default();

        let mut profiles = Vec::new();
        let mut preview = Preview::empty(respect);
        let mut startup_dialog = None;
        if let Ok(st) = &state {
            let mut loaded_filenames = std::collections::HashSet::new();
            if let Ok(store) = ProfileStore::open(&st.root)
                && let Ok(saved) = store.list()
            {
                for (idx, item) in saved.into_iter().enumerate() {
                    if let Some(fname) = item.path.file_name() {
                        loaded_filenames.insert(fname.to_os_string());
                    }
                    let p = Preview::from_profile(&item.profile, respect);
                    if idx == 0 {
                        preview = p;
                        profiles.push(Session {
                            id: Some(item.id),
                            name: item.profile.name,
                            draft: None,
                            history: None,
                            unsupported_custom: None,
                        });
                    } else {
                        profiles.push(Session {
                            id: Some(item.id),
                            name: item.profile.name,
                            draft: Some(p),
                            history: None,
                            unsupported_custom: None,
                        });
                    }
                }
            }
            let had_valid = !profiles.is_empty();
            let unsupported = discover_unsupported_custom_profiles(&st.root, &loaded_filenames);
            if !had_valid {
                profiles.push(Session::new("Untitled".into()));
                if let Some((name, path)) = unsupported.first() {
                    startup_dialog = Some(unsupported_custom_dialog(name, path));
                }
            }
            for (name, path) in unsupported {
                profiles.push(Session {
                    id: None,
                    name,
                    draft: None,
                    history: None,
                    unsupported_custom: Some(UnsupportedCustomProfile { path }),
                });
            }
        }
        if profiles.is_empty() {
            profiles.push(Session::new("Untitled".into()));
        }

        Self {
            state,
            profiles,
            picker: controls::pick_folder,
            open_file: controls::open_file,
            trash: Arc::new(OsTrashAdapter),
            selected: 0,
            preview,
            normal_size: vec2(layout.width, layout.height),
            sidebar_width: layout.sidebar_width,
            collapsed: layout.collapsed,
            drawer: false,
            pairs_height: layout.pairs_height,
            table,
            dialog: startup_dialog,
            settings_draft,
            update_transport: Arc::new(HttpReleaseTransport::default()),
            update_restart: Arc::new(OsRestartRunner),
            relaunch,
            exe_path_override: None,
            update_endpoint: DEFAULT_RELEASES_URL.to_owned(),
            update_target: ReleaseTarget::current(),
            installed_version: cleansync_api::VERSION.to_owned(),
            startup_update_checked: false,
            update_job: None,
            update_status: UpdateUiStatus::Idle,
            dismissed_update_version: None,
            app_icon_tex: None,
            #[cfg(test)]
            now_override_unix_s: None,
        }
    }

    fn start_update_install(&mut self, ctx: &egui::Context, offer: ReleaseOffer) {
        let Ok(state) = &self.state else { return };
        let data_dir = state.root.clone();
        let exe_path = match self
            .exe_path_override
            .clone()
            .or_else(|| std::env::current_exe().ok())
        {
            Some(p) => p,
            None => {
                self.dialog = Some(Dialog::Message(
                    "Update failed".into(),
                    "Could not locate current executable path.".into(),
                ));
                return;
            }
        };
        let consent = UpdateConsent::to(&offer);
        let version = offer.version.clone();
        let target = self.update_target;
        let transport = self.update_transport.clone();
        let restart = self.update_restart.clone();
        let token = cleansync_api::CancellationToken::default();
        let cancel = token.clone();
        let progress = Arc::new(std::sync::Mutex::new(UpdateInstallProgress {
            phase: UpdateInstallPhase::Downloading,
            downloaded_bytes: 0,
            total_bytes: offer.archive.size.max(1),
        }));
        let progress_bg = progress.clone();
        let ctx_bg = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("update-install".into())
            .spawn(move || {
                let res = install_verified_release(
                    &data_dir,
                    &exe_path,
                    &offer,
                    &consent,
                    target,
                    transport.as_ref(),
                    restart.as_ref(),
                    None,
                    &cancel,
                    |p| {
                        *progress_bg.lock().unwrap() = p;
                        ctx_bg.request_repaint();
                    },
                );
                ctx_bg.request_repaint();
                res
            });
        match worker {
            Ok(w) => {
                self.dialog = Some(Dialog::InstallingUpdate(UpdateInstallJob {
                    version,
                    token,
                    progress,
                    worker: Some(w),
                }));
            }
            Err(e) => {
                self.dialog = Some(Dialog::Message(
                    "Update failed".into(),
                    format!("Could not start update worker: {e}"),
                ));
            }
        }
    }

    fn poll_update_install(&mut self, ctx: &egui::Context) {
        let Some(Dialog::InstallingUpdate(job)) = &mut self.dialog else {
            return;
        };
        if !job.worker.as_ref().is_some_and(|w| w.is_finished()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        let result = job.worker.take().unwrap().join().unwrap_or_else(|_| {
            Err(InstallError::Io(
                "The update worker stopped unexpectedly.".into(),
            ))
        });
        self.dialog = match result {
            Ok(outcome) => {
                self.installed_version = outcome.installed_version.clone();
                self.update_status = UpdateUiStatus::UpToDate;
                match (self.relaunch)(&outcome.exe_path) {
                    Ok(()) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        None
                    }
                    Err(error) => Some(Dialog::Message(
                        "Update installed".into(),
                        format!(
                            "CleanSync {} was verified and installed, but could not restart by itself ({error}). Close and open CleanSync to finish.",
                            outcome.installed_version
                        ),
                    )),
                }
            }
            Err(InstallError::Cancelled) => None,
            Err(err) => Some(Dialog::Message("Update failed".into(), err.to_string())),
        };
    }

    fn start_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.update_job.is_some() {
            return;
        }
        if manual {
            self.update_status = UpdateUiStatus::Checking;
        }
        let transport = self.update_transport.clone();
        let endpoint = self.update_endpoint.clone();
        let target = self.update_target;
        let installed = self.installed_version.clone();
        let ctx = ctx.clone();
        if let Ok(worker) = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let outcome = check_for_updates(&installed, target, &endpoint, transport.as_ref());
                ctx.request_repaint();
                outcome
            })
        {
            self.update_job = Some(UpdateCheckJob { manual, worker });
        }
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        if !self.startup_update_checked {
            self.startup_update_checked = true;
            if self.state.as_ref().is_ok_and(|s| s.settings.auto_cleanup)
                && let Some(dir) = self
                    .exe_path_override
                    .clone()
                    .or_else(|| std::env::current_exe().ok())
                    .as_deref()
                    .and_then(std::path::Path::parent)
            {
                let _ = cleanup_update_artifacts(dir);
            }
            if let Ok(state) = &self.state
                && state.settings.check_for_updates_on_startup
            {
                self.start_update_check(ctx, false);
            }
        }
        if self
            .update_job
            .as_ref()
            .is_some_and(|j| j.worker.is_finished())
        {
            let job = self.update_job.take().unwrap();
            let outcome = job.worker.join().unwrap_or(UpdateCheckOutcome::Error(
                cleansync_api::UpdateError::Offline("update worker stopped".into()),
            ));
            match outcome {
                UpdateCheckOutcome::UpToDate { .. } => {
                    if job.manual {
                        self.update_status = UpdateUiStatus::UpToDate;
                    }
                }
                UpdateCheckOutcome::Available(offer) => {
                    let dismissed =
                        self.dismissed_update_version.as_deref() == Some(offer.version.as_str());
                    self.update_status = UpdateUiStatus::Available(offer.clone());
                    if job.manual || (!dismissed && self.dialog.is_none()) {
                        self.dialog = Some(Dialog::UpdateAvailable(offer));
                    }
                }
                UpdateCheckOutcome::UnsupportedTarget { target, .. } => {
                    if job.manual {
                        self.update_status = UpdateUiStatus::Unsupported(target);
                    }
                }
                UpdateCheckOutcome::Error(err) => {
                    if job.manual {
                        self.update_status = UpdateUiStatus::Error(err.to_string());
                    }
                }
            }
        } else if self.update_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn current_unix_s(&self) -> i64 {
        #[cfg(test)]
        if let Some(ts) = self.now_override_unix_s {
            return ts;
        }
        now_unix_s()
    }

    fn persist_selected_profile(&mut self) {
        let Ok(state) = &self.state else { return };
        if self.profiles[self.selected].history.is_some() {
            return;
        }
        let has_valid_pair = self
            .preview
            .pairs
            .iter()
            .all(|p| !p.source.trim().is_empty() && !p.destination.trim().is_empty());
        if !has_valid_pair {
            return;
        }
        let profile = self
            .preview
            .to_profile(self.profiles[self.selected].name.clone());
        let saved = ProfileStore::open(&state.root).and_then(|store| {
            let saved = store.save(self.profiles[self.selected].id.as_deref(), &profile)?;
            let _ = store.record_recent(&saved.id);
            Ok(saved.id)
        });
        match saved {
            Ok(id) => self.profiles[self.selected].id = Some(id),
            Err(error) => {
                self.dialog = Some(Dialog::Message(
                    "Cannot save profile".into(),
                    format!("Your changes are still open. {}", error.message),
                ))
            }
        }
    }

    /// Save the mode, comparison and safety choices of the selected profile.
    /// Folder edits in the main window still wait for Edit profile.
    fn persist_sync_options(&mut self) {
        let Ok(state) = &self.state else { return };
        let session = &self.profiles[self.selected];
        if session.history.is_some() {
            return;
        }
        let Some(id) = session.id.clone() else {
            return self.persist_selected_profile();
        };
        let options = self.preview.to_profile(session.name.clone());
        let saved = ProfileStore::open(&state.root).and_then(|store| {
            let mut profile = store.get(&id)?.profile;
            profile.mode = options.mode;
            profile.comparison = options.comparison;
            profile.safety = options.safety;
            store.save(Some(&id), &profile)
        });
        if let Err(error) = saved {
            self.dialog = Some(Dialog::Message(
                "Cannot save this choice".into(),
                format!("It applies until you close CleanSync. {}", error.message),
            ));
        }
    }

    fn save_profile_with_bypass(
        &mut self,
        name: String,
        bypass: cleansync_api::FileBypass,
    ) -> Result<(), String> {
        let state = self
            .state
            .as_ref()
            .map_err(|e| format!("Portable storage unavailable: {e}"))?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Enter a profile name before saving this bypass.".into());
        }
        let mut candidate = self.preview.to_profile(trimmed.to_owned());
        if !candidate
            .filters
            .bypasses
            .iter()
            .any(|existing| existing.same_target(&bypass))
        {
            candidate.filters.bypasses.push(bypass.clone());
        }
        let store = ProfileStore::open(&state.root).map_err(|e| e.message)?;
        let saved = store
            .save(self.profiles[self.selected].id.as_deref(), &candidate)
            .map_err(|e| e.message)?;
        let _ = store.record_recent(&saved.id);
        self.profiles[self.selected].id = Some(saved.id);
        self.profiles[self.selected].name = saved.profile.name;
        self.preview.filters.bypasses = saved.profile.filters.bypasses;
        Ok(())
    }

    fn open_history(&mut self) {
        let runs = match &self.state {
            Ok(state) => HistoryStore::open(&state.root)
                .and_then(|h| h.list_runs(50))
                .map_err(|e| e.message),
            Err(message) => Err(message.clone()),
        };
        self.dialog = Some(match runs {
            Ok(runs) => Dialog::History(runs),
            Err(message) => Dialog::Message("Cannot open history".into(), message),
        });
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        // Drag-and-drop folders onto the workspace.
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| p.is_dir())
                .collect()
        });
        for dir in dropped {
            if let Ok(text) = dir.into_os_string().into_string() {
                if let Some(pair) = self
                    .preview
                    .pairs
                    .iter_mut()
                    .find(|p| p.source.trim().is_empty())
                {
                    pair.source = text;
                } else if let Some(pair) = self
                    .preview
                    .pairs
                    .iter_mut()
                    .find(|p| p.destination.trim().is_empty())
                {
                    pair.destination = text;
                } else {
                    self.preview.pairs.push(sample::Pair {
                        source: text,
                        ..Default::default()
                    });
                }
                self.preview.invalidate();
            }
        }

        // Global keyboard shortcuts when no modal is open.
        if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::N,
            ))
        }) {
            self.dialog = Some(Dialog::NewProfile(String::new()));
        } else if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::Comma,
            ))
        }) {
            if let Ok(st) = &self.state {
                self.settings_draft = dialogs::SettingsDraft::from_settings(&st.settings);
            }
            self.dialog = Some(Dialog::Settings);
        } else if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::H,
            ))
        }) {
            self.open_history();
        } else if ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::NONE,
                egui::Key::F5,
            )) || i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::R,
            ))
        }) && self.preview.included() > 0
        {
            self.start_scan(ctx, Default::default());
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
        self.poll_updates(ui.ctx());
        self.poll_update_install(ui.ctx());
        self.handle_shortcuts_and_drops(ui.ctx());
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
