use super::*;
use cleansync_api::{
    ApprovalActor, Comparison, DeletionPolicy, McpAccess, Plan, PlanOptions, PlanStore, Safety,
    SyncMode,
};
use egui::{Align, Button, Color32, ComboBox, Layout, RichText, ScrollArea};

pub(super) struct SyncDraft {
    pub mode: SyncMode,
    pub safety: Safety,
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
                let size_text = review::size(&item.expected.right)
                    .map_or_else(|| "Folder".into(), review::bytes);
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
        let title = match &view {
            Dialog::Settings => "Settings",
            Dialog::Comparison(_) => "Compare files",
            Dialog::SyncSettings(_) => "Synchronization",
            Dialog::ConfirmSync(draft) => match draft.plan.profile.mode {
                SyncMode::Mirror => "Review Mirror changes",
                _ => "Review Update changes",
            },
            Dialog::McpPolicy(_) => "MCP permissions",
            Dialog::About => "About CleanSync",
            Dialog::License(index) => theme::LICENSES[*index].0,
            Dialog::EditPairs(_) => "Edit profile",
            Dialog::Filters(_) => "Filters",
            Dialog::Scanning(_) => "Comparing folders",
            Dialog::Transferring(_) => "Transfer",
            Dialog::Interrupted(_) => "Interrupted",
            Dialog::Report(_) => "Report",
            Dialog::Ignored(_) => "Ignored path",
            Dialog::NewProfile(_) => "New profile",
            Dialog::Message(name, _) => name.as_str(),
        };
        let title = title.to_owned();
        let mut close = false;
        let width: f32 = if matches!(view, Dialog::Transferring(_)) {
            1060.0_f32.min(ctx.content_rect().width() - 32.0).max(440.0)
        } else if matches!(view, Dialog::EditPairs(_) | Dialog::License(_)) {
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
                                    || draft.safety != self.preview.safety
                                {
                                    self.preview.mode = draft.mode;
                                    self.preview.safety = draft.safety.clone();
                                    self.preview.invalidate();
                                    self.table.reset_scroll();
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
                            close |= ui.button("Done").clicked();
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
        } else if let Dialog::Transferring(job) = &view {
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
                        ui.radio_value(&mut draft.mode, choice, label);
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
                    controls::appearance(ui);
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
                ui.label(format!(
                    "Version {} · {} · {}",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ));
                ui.weak("Read-only folder comparison. Synchronization is in development.");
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
            Dialog::Transferring(job) => job.body(ui),
            Dialog::Interrupted(draft) => transfer::interrupted_body(ui, draft),
            Dialog::Report(record) => transfer::report_body(ui, record),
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
