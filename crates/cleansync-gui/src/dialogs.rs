use super::*;
use cleansync_api::{
    Action, ApprovalActor, Comparison, CopyConcurrency, CustomAction, CustomRules, DeletionPolicy,
    McpAccess, Plan, PlanOptions, PlanStore, Safety, Settings, Side, SyncMode,
    parse_copy_concurrency_str,
};
use egui::{Align, Button, Color32, ComboBox, Layout, RichText, ScrollArea};

#[derive(Clone, Debug)]
pub(super) struct SettingsDraft {
    pub respect_gitignore: bool,
    pub check_for_updates_on_startup: bool,
    pub copy_concurrency: CopyConcurrency,
    pub custom_mode: bool,
    pub custom_input: String,
    pub error: Option<String>,
}

impl Default for SettingsDraft {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            check_for_updates_on_startup: true,
            copy_concurrency: CopyConcurrency::Auto,
            custom_mode: false,
            custom_input: "4".into(),
            error: None,
        }
    }
}

impl SettingsDraft {
    pub fn from_settings(s: &Settings) -> Self {
        let is_preset = match s.copy_concurrency {
            CopyConcurrency::Auto => true,
            CopyConcurrency::Fixed(n) => matches!(n.get(), 1 | 2 | 4 | 8 | 16),
        };
        let custom_input = match s.copy_concurrency {
            CopyConcurrency::Auto => "4".into(),
            CopyConcurrency::Fixed(n) => n.get().to_string(),
        };
        Self {
            respect_gitignore: s.respect_gitignore,
            check_for_updates_on_startup: s.check_for_updates_on_startup,
            copy_concurrency: s.copy_concurrency,
            custom_mode: !is_preset,
            custom_input,
            error: None,
        }
    }

    pub fn resolved_concurrency(&self) -> Result<CopyConcurrency, String> {
        if self.custom_mode {
            parse_copy_concurrency_str(&self.custom_input).map_err(|e| e.message)
        } else {
            Ok(self.copy_concurrency)
        }
    }
}

pub(super) struct SyncDraft {
    pub mode: SyncMode,
    pub custom_rules: CustomRules,
    pub safety: Safety,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ConflictChoice {
    Skip,
    ReplaceDestination,
    ReplaceSource,
}

pub(super) struct ConflictDraft {
    pub pair_idx: usize,
    pub entry_idx: usize,
    pub pair_number: usize,
    pub path: String,
    pub problem: String,
    pub left_detail: String,
    pub right_detail: String,
    pub can_replace_dest: bool,
    pub can_replace_source: bool,
    pub choice: ConflictChoice,
}

pub(super) struct ConfirmDraft {
    pub plan: Plan,
    pub action_digest: String,
    pub deletions: Vec<(String, String)>,
}

impl Desktop {
    pub(super) fn open_confirm_sync(&mut self) {
        let Some(view) = &self.preview.scan else {
            return;
        };
        let Ok(state) = &self.state else {
            return;
        };
        let plan = match view.build_plan(PlanOptions::default()) {
            Ok(plan) => plan,
            Err(error) => {
                self.dialog = Some(Dialog::Message("Cannot prepare plan".into(), error.message));
                return;
            }
        };
        let store = match PlanStore::open(&state.root) {
            Ok(store) => store,
            Err(error) => {
                self.dialog = Some(Dialog::Message("Cannot save plan".into(), error.message));
                return;
            }
        };
        let stored = match store.save(&plan) {
            Ok(stored) => stored,
            Err(error) => {
                self.dialog = Some(Dialog::Message("Cannot save plan".into(), error.message));
                return;
            }
        };
        let multi = plan.profile.folders.len() > 1;
        let deletions: Vec<(String, String)> = plan
            .items
            .iter()
            .filter(|item| item.action.is_delete())
            .map(|item| {
                let path = item
                    .expected
                    .key
                    .relative_path
                    .as_path()
                    .display()
                    .to_string();
                let label = if multi {
                    let pair_idx = plan
                        .profile
                        .folders
                        .iter()
                        .position(|p| p.id == item.expected.key.pair_id)
                        .map_or(1, |i| i + 1);
                    format!("Pair {pair_idx} · {path}")
                } else {
                    path
                };
                let size_text = match item.action {
                    Action::Delete {
                        target: Side::Left, ..
                    } => review::size(&item.expected.left).map_or_else(
                        || "Folder (source)".into(),
                        |n| format!("{} (source)", review::bytes(n)),
                    ),
                    _ => review::size(&item.expected.right)
                        .map_or_else(|| "Folder".into(), review::bytes),
                };
                (label, size_text)
            })
            .collect();
        self.dialog = Some(Dialog::ConfirmSync(ConfirmDraft {
            plan: stored.plan,
            action_digest: stored.action_digest,
            deletions,
        }));
    }

    pub(super) fn dialog(&mut self, ctx: &egui::Context) {
        let Some(mut view) = self.dialog.take() else {
            return;
        };
        if let Dialog::Transferring(job) = &view {
            let modal = egui::Modal::new(egui::Id::unique("Transfer monitor"))
                .frame(Frame::window(&ctx.global_style()).inner_margin(0))
                .show(ctx, |ui| {
                    job.show_modal(ui);
                });
            if modal.should_close() {
                job.token.cancel();
            }
            self.dialog = Some(view);
            return;
        }
        let title: String = match &view {
            Dialog::Settings => "Settings".into(),
            Dialog::Comparison(_) => "Compare files".into(),
            Dialog::SyncSettings(_) => "Synchronization".into(),
            Dialog::ConfirmSync(draft) => match draft.plan.profile.mode {
                SyncMode::Mirror => "Review Mirror changes".into(),
                SyncMode::TwoWay => "Review Two-way changes".into(),
                SyncMode::Custom => "Review Custom changes".into(),
                SyncMode::Update => "Review Update changes".into(),
            },
            Dialog::Conflict(_) => "Both copies changed".into(),
            Dialog::McpPolicy(_) => "MCP permissions".into(),
            Dialog::About => "About CleanSync".into(),
            Dialog::GplLicense => "GNU General Public License v3.0".into(),
            Dialog::ThirdPartyNotices => "Third-party notices".into(),
            Dialog::License(index) => theme::LICENSES[*index].0.into(),
            Dialog::EditPairs(_) => "Edit profile".into(),
            Dialog::Filters(_) => "Filters".into(),
            Dialog::Scanning(_) => "Comparing folders".into(),
            Dialog::Transferring(_) => "Transfer".into(),
            Dialog::Interrupted(_) => "Interrupted".into(),
            Dialog::Report(rec) => transfer::report_title(rec).into(),
            Dialog::History(_) => "History".into(),
            Dialog::UpdateAvailable(_) => "Update available".into(),
            Dialog::InstallingUpdate(job) => format!("Installing CleanSync {}", job.version),
            Dialog::Ignored(info) => {
                if info.bypass.is_some() {
                    "Ignored file".into()
                } else {
                    "Ignored path".into()
                }
            }
            Dialog::NewProfile(_) => "New profile".into(),
            Dialog::Message(name, _) => name.clone(),
        };
        let mut close = false;
        let width: f32 = if matches!(view, Dialog::Transferring(_)) {
            1060.0_f32.min(ctx.content_rect().width() - 32.0).max(440.0)
        } else if matches!(view, Dialog::Report(_)) {
            580.
        } else if matches!(
            view,
            Dialog::EditPairs(_)
                | Dialog::GplLicense
                | Dialog::ThirdPartyNotices
                | Dialog::License(_)
        ) {
            548.
        } else {
            444.
        };
        let modal = egui::Modal::new(egui::Id::unique(&title))
            .frame(Frame::window(&ctx.global_style()).inner_margin(22))
            .show(ctx, |ui| {
                let inner_w = (width.min(ctx.content_rect().width() - 32.) - 46.).max(260.);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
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
                        if let Dialog::Comparison(method) = &view {
                            if ui.button("Apply").clicked() {
                                if *method != self.preview.comparison {
                                    self.preview.comparison = *method;
                                    self.preview.invalidate();
                                    self.table.reset_scroll();
                                }
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::SyncSettings(draft) = &view {
                            if ui
                                .add(
                                    Button::new(RichText::new("Apply").color(Color32::WHITE))
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked()
                            {
                                if draft.mode != self.preview.mode
                                    || draft.custom_rules != self.preview.custom_rules
                                    || draft.safety != self.preview.safety
                                {
                                    self.preview.mode = draft.mode;
                                    self.preview.custom_rules = draft.custom_rules;
                                    self.preview.safety = draft.safety.clone();
                                    self.preview.invalidate();
                                    self.table.reset_scroll();
                                }
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::Conflict(draft) = &view {
                            if ui
                                .add(
                                    Button::new(RichText::new("Resolve").color(Color32::WHITE))
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked()
                            {
                                if let Some(scan) = &mut self.preview.scan {
                                    let entry = &scan.data.report.scan().pairs()[draft.pair_idx]
                                        .entries[draft.entry_idx];
                                    let action = match draft.choice {
                                        ConflictChoice::Skip => Action::Skip,
                                        ConflictChoice::ReplaceDestination => {
                                            if matches!(
                                                entry.right,
                                                cleansync_api::ScanOutcome::Missing
                                            ) {
                                                Action::Create {
                                                    target: Side::Right,
                                                }
                                            } else {
                                                Action::Update {
                                                    target: Side::Right,
                                                }
                                            }
                                        }
                                        ConflictChoice::ReplaceSource => {
                                            if matches!(
                                                entry.left,
                                                cleansync_api::ScanOutcome::Missing
                                            ) {
                                                Action::Create { target: Side::Left }
                                            } else {
                                                Action::Update { target: Side::Left }
                                            }
                                        }
                                    };
                                    scan.resolutions
                                        .insert((draft.pair_idx, draft.entry_idx), action);
                                }
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::ConfirmSync(draft) = &view {
                            let destructive = !draft.deletions.is_empty();
                            let fill = if destructive {
                                Color32::from_rgb(206, 36, 56)
                            } else {
                                Color32::from_rgb(34, 91, 211)
                            };
                            if ui
                                .add(
                                    Button::new(RichText::new("Synchronize").color(Color32::WHITE))
                                        .fill(fill),
                                )
                                .clicked()
                            {
                                if let Ok(state) = &self.state {
                                    let now = cleansync_api::plan_store::now_unix_s();
                                    match PlanStore::open(&state.root).and_then(|store| {
                                        store.approve(
                                            &draft.plan.plan_id,
                                            &draft.action_digest,
                                            ApprovalActor::DesktopUser,
                                            now,
                                        )
                                    }) {
                                        Ok(_) => {
                                            let plan = draft.plan.clone();
                                            self.start_transfer(
                                                ctx,
                                                &plan,
                                                cleansync_api::CancellationToken::default(),
                                            );
                                        }
                                        Err(error) => {
                                            self.dialog = Some(Dialog::Message(
                                                "Approval failed".into(),
                                                error.message,
                                            ));
                                        }
                                    }
                                }
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::McpPolicy(policy) = &view {
                            if ui
                                .add(
                                    Button::new(RichText::new("Save policy").color(Color32::WHITE))
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked()
                            {
                                if let Ok(state) = &mut self.state {
                                    match state.save_mcp_policy(*policy) {
                                        Ok(()) => state.settings.mcp = *policy,
                                        Err(error) => {
                                            self.dialog = Some(Dialog::Message(
                                                "Cannot save policy".into(),
                                                error.to_string(),
                                            ));
                                        }
                                    }
                                }
                                close = true;
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::EditPairs(draft) = &mut view {
                            close |= draft.save(ui, self);
                        } else if let Dialog::Filters(draft) = &mut view {
                            close |= draft.save(ui, self);
                        } else if let Dialog::Scanning(job) = &view {
                            job.buttons(ui);
                        } else if let Dialog::Transferring(job) = &view {
                            job.buttons(ui);
                        } else if let Dialog::Interrupted(draft) = &view {
                            if ui.button("Retry").clicked() {
                                if let Ok(state) = &self.state
                                    && let Ok(stored) = PlanStore::open(&state.root)
                                        .and_then(|s| s.load(&draft.plan_id))
                                {
                                    self.start_transfer(
                                        ctx,
                                        &stored.plan,
                                        cleansync_api::CancellationToken::default(),
                                    );
                                }
                                close = true;
                            }
                            close |= transfer::interrupted_buttons(ui, draft, &mut self.dialog);
                        } else if let Dialog::Report(_) = &view {
                            close |= ui
                                .add(
                                    Button::new(RichText::new("Close").color(Color32::WHITE))
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked();
                            if ui.button("View history").clicked() {
                                self.open_history();
                                close = true;
                            }
                        } else if let Dialog::History(_) = &view {
                            close |= ui.button("Done").clicked();
                        } else if let Dialog::UpdateAvailable(offer) = &view {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new("Install and restart").color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked()
                            {
                                self.start_update_install(ctx, offer.clone());
                                close = true;
                            }
                            if ui.button("Not now").clicked() {
                                self.dismissed_update_version = Some(offer.version.clone());
                                close = true;
                            }
                        } else if let Dialog::InstallingUpdate(job) = &view {
                            if ui.button("Cancel").clicked() {
                                job.token.cancel();
                            }
                        } else if matches!(view, Dialog::Settings) {
                            if ui.button("Done").clicked() {
                                match self.settings_draft.resolved_concurrency() {
                                    Ok(conc) => {
                                        if let Ok(state) = &mut self.state {
                                            if let Err(err) = state.save_general_settings(
                                                self.settings_draft.respect_gitignore,
                                                self.settings_draft.check_for_updates_on_startup,
                                                conc,
                                            ) {
                                                self.settings_draft.error = Some(err.to_string());
                                            } else {
                                                state.settings.respect_gitignore =
                                                    self.settings_draft.respect_gitignore;
                                                state.settings.check_for_updates_on_startup = self
                                                    .settings_draft
                                                    .check_for_updates_on_startup;
                                                state.settings.copy_concurrency = conc;
                                                self.settings_draft.error = None;
                                                close = true;
                                            }
                                        } else {
                                            close = true;
                                        }
                                    }
                                    Err(msg) => {
                                        self.settings_draft.error = Some(msg);
                                    }
                                }
                            }
                            close |= ui.button("Cancel").clicked();
                        } else if let Dialog::Ignored(info) = &mut view {
                            if let Some(bypass) = info.bypass.clone() {
                                let primary_label = if info.save_in_profile {
                                    "Save and compare"
                                } else {
                                    "Bypass and compare"
                                };
                                let can_submit = !info.save_in_profile
                                    || !info.needs_profile_name
                                    || !info.profile_name.trim().is_empty();
                                if ui
                                    .add_enabled(
                                        can_submit,
                                        Button::new(
                                            RichText::new(primary_label).color(Color32::WHITE),
                                        )
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                    )
                                    .clicked()
                                {
                                    if info.save_in_profile {
                                        let target_name = if info.needs_profile_name {
                                            info.profile_name.trim().to_owned()
                                        } else {
                                            self.profiles[self.selected].name.clone()
                                        };
                                        match self.save_profile_with_bypass(target_name, bypass) {
                                            Ok(()) => {
                                                close = true;
                                                self.start_scan_with_bypasses(
                                                    ctx,
                                                    Default::default(),
                                                );
                                            }
                                            Err(err) => {
                                                info.error = Some(err);
                                            }
                                        }
                                    } else {
                                        if !self.preview.temp_bypasses.contains(&bypass) {
                                            self.preview.temp_bypasses.push(bypass);
                                        }
                                        close = true;
                                        self.start_scan_with_bypasses(ctx, Default::default());
                                    }
                                }
                                close |= ui.button("Cancel").clicked();
                            } else {
                                close |= ui.button("Close").clicked();
                            }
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
                        } else if matches!(view, Dialog::About) {
                            close |= ui
                                .add(
                                    Button::new(RichText::new("Close").color(Color32::WHITE))
                                        .fill(Color32::from_rgb(34, 91, 211)),
                                )
                                .clicked();
                        } else if matches!(view, Dialog::GplLicense | Dialog::ThirdPartyNotices) {
                            if ui.add(Button::new((Icon::Back.atom(), "Back"))).clicked() {
                                self.dialog = Some(Dialog::About);
                            }
                        } else if matches!(view, Dialog::License(_)) {
                            if ui.add(Button::new((Icon::Back.atom(), "Back"))).clicked() {
                                self.dialog = Some(Dialog::ThirdPartyNotices);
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
        } else if let Dialog::Transferring(job) = &view {
            if dismissed {
                job.token.cancel();
            }
            self.dialog = Some(view);
        } else if let Dialog::InstallingUpdate(job) = &view {
            if dismissed {
                job.token.cancel();
            }
            self.dialog = Some(view);
        } else if !dismissed && self.dialog.is_none() {
            self.dialog = Some(view);
        }
    }

    fn dialog_body(&mut self, ui: &mut Ui, view: &mut Dialog) {
        match view {
            Dialog::Comparison(method) => {
                ui.label("Choose how differences are detected.");
                ui.add_space(6.);
                for (choice, label, description) in [
                    (
                        Comparison::TimeAndSize,
                        "Size and modification time",
                        "Compare file sizes and recorded modification times.",
                    ),
                    (
                        Comparison::SizeOnly,
                        "File size only",
                        "Treat files of the same size as identical.",
                    ),
                    (
                        Comparison::Blake3,
                        "Content hash",
                        "Compare BLAKE3 hashes for files of the same size.",
                    ),
                    (
                        Comparison::ByteByByte,
                        "Byte by byte",
                        "Read both files until the first difference.",
                    ),
                ] {
                    let response = ui.radio_value(method, choice, label);
                    tip(&response, description);
                }
                ui.separator();
                ui.add_enabled(
                    false,
                    egui::Checkbox::new(&mut false, "Follow symbolic links"),
                );
                ui.weak("Symbolic links and junctions are always skipped.");
            }
            Dialog::SyncSettings(draft) => {
                ui.label("Choose how to handle differences.");
                ui.add_space(6.);
                for (choice, label, subtitle) in [
                    (SyncMode::Update, "Update", "Keep extra files"),
                    (SyncMode::Mirror, "Mirror", "Match source"),
                    (SyncMode::TwoWay, "Two-way", "Track both sides"),
                    (SyncMode::Custom, "Custom", "Edit actions"),
                ] {
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut draft.mode,
                            choice,
                            (workspace::mode_icon(choice).atom(), label),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.weak(subtitle);
                        });
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Deletions");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current = match draft.safety.deletion_policy {
                            DeletionPolicy::Trash => "Recycle Bin",
                            DeletionPolicy::Permanent => "Permanent deletion",
                        };
                        ComboBox::from_id_salt("deletion policy")
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut draft.safety.deletion_policy,
                                    DeletionPolicy::Trash,
                                    "Recycle Bin",
                                );
                                ui.selectable_value(
                                    &mut draft.safety.deletion_policy,
                                    DeletionPolicy::Permanent,
                                    "Permanent deletion",
                                );
                            });
                    });
                });
                if draft.safety.deletion_policy == DeletionPolicy::Permanent {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Permanent deletions cannot be recovered from Trash.",
                    );
                }
                ui.checkbox(&mut draft.safety.confirm_deletions, "Confirm deletions");
                if draft.mode == SyncMode::Custom {
                    ui.separator();
                    ui.strong("Custom actions");
                    let action_name = |a: CustomAction| match a {
                        CustomAction::CopyToRight => "Copy to destination",
                        CustomAction::CopyToLeft => "Copy to source",
                        CustomAction::DeleteRight => "Delete on destination",
                        CustomAction::DeleteLeft => "Delete on source",
                        CustomAction::Skip => "Skip",
                        CustomAction::Conflict => "Conflict",
                    };
                    let mut row =
                        |id: &str, label: &str, val: &mut CustomAction, opts: &[CustomAction]| {
                            ui.horizontal(|ui| {
                                ui.label(label);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ComboBox::from_id_salt(id)
                                        .selected_text(action_name(*val))
                                        .show_ui(ui, |ui| {
                                            for &opt in opts {
                                                ui.selectable_value(val, opt, action_name(opt));
                                            }
                                        });
                                });
                            });
                        };
                    row(
                        "custom source only",
                        "Source only",
                        &mut draft.custom_rules.source_only,
                        &[
                            CustomAction::CopyToRight,
                            CustomAction::DeleteLeft,
                            CustomAction::Skip,
                            CustomAction::Conflict,
                        ],
                    );
                    row(
                        "custom dest only",
                        "Destination only",
                        &mut draft.custom_rules.destination_only,
                        &[
                            CustomAction::CopyToLeft,
                            CustomAction::DeleteRight,
                            CustomAction::Skip,
                            CustomAction::Conflict,
                        ],
                    );
                    row(
                        "custom left newer",
                        "Source newer",
                        &mut draft.custom_rules.left_newer,
                        &[
                            CustomAction::CopyToRight,
                            CustomAction::CopyToLeft,
                            CustomAction::Skip,
                            CustomAction::Conflict,
                        ],
                    );
                    row(
                        "custom right newer",
                        "Destination newer",
                        &mut draft.custom_rules.right_newer,
                        &[
                            CustomAction::CopyToRight,
                            CustomAction::CopyToLeft,
                            CustomAction::Skip,
                            CustomAction::Conflict,
                        ],
                    );
                    row(
                        "custom equal diff",
                        "Same time, different",
                        &mut draft.custom_rules.equal_time_different,
                        &[
                            CustomAction::CopyToRight,
                            CustomAction::CopyToLeft,
                            CustomAction::Skip,
                            CustomAction::Conflict,
                        ],
                    );
                }
            }
            Dialog::Conflict(draft) => {
                ui.strong(format!("Pair {} · {}", draft.pair_number, draft.path));
                ui.weak(&draft.problem);
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    ui.label("Source");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak(&draft.left_detail);
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Destination");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak(&draft.right_detail);
                    });
                });
                ui.separator();
                ui.radio_value(&mut draft.choice, ConflictChoice::Skip, "Skip this file");
                ui.add_enabled(
                    draft.can_replace_dest,
                    egui::RadioButton::new(
                        draft.choice == ConflictChoice::ReplaceDestination,
                        "Replace destination",
                    ),
                )
                .clicked()
                .then(|| draft.choice = ConflictChoice::ReplaceDestination);
                ui.add_enabled(
                    draft.can_replace_source,
                    egui::RadioButton::new(
                        draft.choice == ConflictChoice::ReplaceSource,
                        "Replace source",
                    ),
                )
                .clicked()
                .then(|| draft.choice = ConflictChoice::ReplaceSource);
            }
            Dialog::ConfirmSync(draft) => {
                let counts = draft.plan.counts();
                if !draft.deletions.is_empty() {
                    let target_text = match draft.plan.profile.safety.deletion_policy {
                        DeletionPolicy::Trash => format!(
                            "Move {} destination {} to the Recycle Bin?",
                            draft.deletions.len(),
                            if draft.deletions.len() == 1 {
                                "entry"
                            } else {
                                "entries"
                            }
                        ),
                        DeletionPolicy::Permanent => format!(
                            "Permanently delete {} destination {}? This cannot be undone.",
                            draft.deletions.len(),
                            if draft.deletions.len() == 1 {
                                "entry"
                            } else {
                                "entries"
                            }
                        ),
                    };
                    ui.label(target_text);
                    ui.add_space(4.);
                    for (path, size) in &draft.deletions {
                        ui.horizontal(|ui| {
                            ui.colored_label(ui.visuals().error_fg_color, path);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.weak(size);
                            });
                        });
                        ui.separator();
                    }
                }
                ui.horizontal(|ui| {
                    ui.strong("Other changes");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak(format!(
                            "{} new, {} updates · {}",
                            counts.create,
                            counts.update,
                            review::bytes(draft.plan.transfer_bytes)
                        ));
                    });
                });
                for warning in &draft.plan.warnings {
                    ui.colored_label(ui.visuals().warn_fg_color, &warning.message);
                }
            }
            Dialog::McpPolicy(policy) => {
                ui.label("Choose what agents can do through MCP.");
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    ui.label("Transport");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak("Standard I/O");
                    });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Access level");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = |a: McpAccess| match a {
                            McpAccess::ReadOnly => "Read only",
                            McpAccess::Additive => "Additive",
                            McpAccess::Update => "Update",
                            McpAccess::FullSync => "Full sync",
                        };
                        ComboBox::from_id_salt("mcp access level")
                            .selected_text(label(policy.access))
                            .show_ui(ui, |ui| {
                                for level in [
                                    McpAccess::ReadOnly,
                                    McpAccess::Additive,
                                    McpAccess::Update,
                                    McpAccess::FullSync,
                                ] {
                                    ui.selectable_value(&mut policy.access, level, label(level));
                                }
                            });
                    });
                });
                ui.add_space(4.);
                ui.checkbox(&mut policy.allow_profile_changes, "Allow profile changes");
                ui.checkbox(&mut policy.allow_delete, "Allow deletions");
            }
            Dialog::Settings => {
                ui.horizontal(|ui| {
                    ui.label("Appearance");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        controls::appearance(ui);
                    });
                });
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label("Copies per device");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current_label = if self.settings_draft.custom_mode {
                            "Custom".to_owned()
                        } else {
                            match self.settings_draft.copy_concurrency {
                                CopyConcurrency::Auto => "Auto".to_owned(),
                                CopyConcurrency::Fixed(n) => n.get().to_string(),
                            }
                        };
                        ComboBox::from_id_salt("copies per device")
                            .selected_text(current_label)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(
                                        !self.settings_draft.custom_mode
                                            && self.settings_draft.copy_concurrency
                                                == CopyConcurrency::Auto,
                                        "Auto",
                                    )
                                    .clicked()
                                {
                                    self.settings_draft.custom_mode = false;
                                    self.settings_draft.copy_concurrency = CopyConcurrency::Auto;
                                    self.settings_draft.error = None;
                                }
                                for preset in [1usize, 2, 4, 8, 16] {
                                    let val = CopyConcurrency::Fixed(
                                        std::num::NonZeroUsize::new(preset).unwrap(),
                                    );
                                    if ui
                                        .selectable_label(
                                            !self.settings_draft.custom_mode
                                                && self.settings_draft.copy_concurrency == val,
                                            preset.to_string(),
                                        )
                                        .clicked()
                                    {
                                        self.settings_draft.custom_mode = false;
                                        self.settings_draft.copy_concurrency = val;
                                        self.settings_draft.error = None;
                                    }
                                }
                                if ui
                                    .selectable_label(self.settings_draft.custom_mode, "Custom")
                                    .clicked()
                                {
                                    self.settings_draft.custom_mode = true;
                                }
                            });
                    });
                });
                if self.settings_draft.custom_mode {
                    ui.horizontal(|ui| {
                        ui.weak("Custom limit (1–64)");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let ed = ui.add(
                                egui::TextEdit::singleline(&mut self.settings_draft.custom_input)
                                    .desired_width(64.),
                            );
                            ui.ctx().accesskit_node_builder(ed.id, |n| {
                                n.set_label("Custom copies per device");
                            });
                        });
                    });
                }
                if let Some(err) = &self.settings_draft.error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                ui.separator();

                ui.checkbox(
                    &mut self.settings_draft.respect_gitignore,
                    "Respect .gitignore by default",
                );
                ui.checkbox(
                    &mut self.settings_draft.check_for_updates_on_startup,
                    "Check for updates at startup",
                );
                ui.horizontal(|ui| {
                    let checking = matches!(self.update_status, UpdateUiStatus::Checking);
                    if ui
                        .add_enabled(!checking, Button::new("Check for updates"))
                        .clicked()
                    {
                        self.start_update_check(ui.ctx(), true);
                    }
                    match &self.update_status {
                        UpdateUiStatus::Idle => {}
                        UpdateUiStatus::Checking => {
                            ui.weak("Checking for updates…");
                        }
                        UpdateUiStatus::UpToDate => {
                            ui.weak("CleanSync is up to date.");
                        }
                        UpdateUiStatus::Available(offer) => {
                            ui.strong(format!("CleanSync {} available", offer.version));
                        }
                        UpdateUiStatus::Unsupported(target) => {
                            ui.weak(format!("No package available for {target}."));
                        }
                        UpdateUiStatus::Error(msg) => {
                            ui.colored_label(ui.visuals().error_fg_color, msg);
                        }
                    }
                });
                ui.separator();

                if let Ok(state) = &self.state {
                    ui.horizontal(|ui| {
                        ui.label("Agent access");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("MCP permissions").clicked() {
                                let current = PortableState::load_mcp_policy(&state.root)
                                    .unwrap_or(state.settings.mcp);
                                self.dialog = Some(Dialog::McpPolicy(current));
                            }
                        });
                    });
                    ui.separator();
                    ui.label("Portable data");
                    ui.label(state.root.display().to_string());
                }
            }
            Dialog::About => {
                let tex = self.app_icon_tex.get_or_insert_with(|| {
                    let icon = app_icon();
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [icon.width as usize, icon.height as usize],
                        &icon.rgba,
                    );
                    ui.ctx().load_texture(
                        "cleansync_about_icon",
                        image,
                        egui::TextureOptions::LINEAR,
                    )
                });
                let tex_id = tex.id();
                ui.horizontal(|ui| {
                    ui.image(egui::load::SizedTexture::new(tex_id, vec2(48., 48.)));
                    ui.add_space(6.);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("CleanSync").font(theme::bold(18.)));
                        ui.weak(format!(
                            "Version {} · {}",
                            env!("CARGO_PKG_VERSION"),
                            theme::platform_label()
                        ));
                    });
                });
                ui.add_space(8.);
                ui.separator();
                ui.add_space(6.);
                ui.strong(theme::COPYRIGHT);
                ui.weak(theme::LICENSE_SUMMARY);
                ui.add_space(10.);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            Button::new(
                                RichText::new("View GPL license")
                                    .font(theme::bold(14.))
                                    .color(accent(ui)),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.dialog = Some(Dialog::GplLicense);
                    }
                    ui.add_space(12.);
                    if ui
                        .add(
                            Button::new(
                                RichText::new("Third-party notices")
                                    .font(theme::bold(14.))
                                    .color(accent(ui)),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.dialog = Some(Dialog::ThirdPartyNotices);
                    }
                });
            }
            Dialog::GplLicense => {
                ui.add(egui::Label::new(theme::GPL_LICENSE).wrap());
            }
            Dialog::ThirdPartyNotices => {
                ui.weak("Bundled font and third-party notices embedded in this executable.");
                ui.add_space(6.);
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
                ui.add(egui::Label::new(theme::LICENSES[*i].1).wrap());
            }
            Dialog::Filters(draft) => draft.body(ui),
            Dialog::EditPairs(draft) => draft.body(ui, self.picker),
            Dialog::Scanning(job) => job.body(ui, &self.preview),
            Dialog::Transferring(job) => job.body(ui),
            Dialog::Interrupted(draft) => transfer::interrupted_body(ui, draft),
            Dialog::Report(record) => transfer::report_body(ui, record),
            Dialog::History(runs) => {
                ui.strong("Latest synchronization runs");
                ui.add_space(6.);
                if runs.is_empty() {
                    ui.weak("No synchronization runs recorded yet.");
                } else {
                    let mut open_record = None;
                    for run in runs.iter() {
                        let status = match run.outcome {
                            cleansync_api::RunOutcome::Success => format!(
                                "{} actions completed",
                                run.copied_files.len()
                                    + run.created_dirs.len()
                                    + run.trashed.len()
                                    + run.permanently_deleted.len()
                            ),
                            cleansync_api::RunOutcome::Warning => {
                                format!("{} warnings", run.warnings.len().max(1))
                            }
                            cleansync_api::RunOutcome::Error => {
                                format!("{} errors", run.failed.len().max(1))
                            }
                            cleansync_api::RunOutcome::Cancelled => "Cancelled".into(),
                        };
                        ui.horizontal(|ui| {
                            ui.strong(&run.profile_name);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Report").clicked() {
                                    open_record = Some(run.clone());
                                }
                                ui.weak(status);
                            });
                        });
                        ui.separator();
                    }
                    if let Some(rec) = open_record {
                        self.dialog = Some(Dialog::Report(rec));
                    }
                }
            }
            Dialog::UpdateAvailable(offer) => {
                ui.strong(format!("CleanSync {} is ready to install.", offer.version));
                ui.weak(format!("Current version {}", offer.current_version));
                ui.add_space(6.);
                if !offer.release_notes_url.is_empty() {
                    ui.hyperlink_to("View release notes on GitHub", &offer.release_notes_url);
                    ui.add_space(6.);
                }
                ui.weak("CleanSync will restart. Your profiles will be preserved.");
            }
            Dialog::InstallingUpdate(job) => {
                let prog = *job.progress.lock().unwrap();
                let phase_text = match prog.phase {
                    UpdateInstallPhase::Downloading => "Downloading from GitHub",
                    UpdateInstallPhase::Verifying => "Verifying download",
                    UpdateInstallPhase::Staging => "Staging update",
                    UpdateInstallPhase::Restarting => "Restarting…",
                };
                ui.strong(phase_text);
                ui.add_space(6.);
                let frac =
                    (prog.downloaded_bytes as f32 / prog.total_bytes.max(1) as f32).clamp(0.0, 1.0);
                let pct = (frac * 100.0).round() as u32;
                ui.add(egui::ProgressBar::new(frac).text(format!("{pct}%")));
                ui.weak(format!(
                    "{} of {}",
                    review::bytes(prog.downloaded_bytes),
                    review::bytes(prog.total_bytes)
                ));
                ui.add_space(6.);
                ui.weak("CleanSync will verify the download before restarting.");
            }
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
