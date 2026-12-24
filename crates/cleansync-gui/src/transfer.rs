//! Background synchronization worker and the dialogs that follow it: Frame 10
//! (Interrupted) and Frame 11 (Report). `monitor` draws the running transfer.

use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use cleansync_api::{
    CancellationToken, ErrorCode, ExecuteOptions, JobState, OsCopyBackend, Plan, RunOutcome,
    RunRecord, SyncError, SystemClock, TransferSnapshot, TransferTracker, execute_plan,
};
use eframe::egui::{self, Align, Button, Color32, Layout, Pos2, Rect, RichText, Ui, vec2};

use super::*;

pub(super) struct TransferJob {
    pub profile_name: String,
    pub plan_id: String,
    pub token: CancellationToken,
    pub worker: Option<JoinHandle<Result<RunRecord, SyncError>>>,
    pub snapshot: Arc<Mutex<TransferSnapshot>>,
}

impl Drop for TransferJob {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.token.cancel();
        }
    }
}

pub(super) struct InterruptedDraft {
    pub record: RunRecord,
    pub apply_to_similar: bool,
    pub plan_id: String,
}

impl Desktop {
    pub(super) fn start_transfer(
        &mut self,
        ctx: &egui::Context,
        plan: &Plan,
        token: CancellationToken,
    ) {
        let Ok(state) = &self.state else { return };
        let data_dir = state.root.clone();
        let filter_options = state.settings.filter_options(None);
        let trash = Arc::clone(&self.trash);
        let plan_id = plan.plan_id.clone();
        let profile_name = self.profiles[self.selected].name.clone();
        let initial = TransferTracker::for_plan(String::new(), plan, 0).snapshot(0);
        let snapshot = Arc::new(Mutex::new(initial));
        let snap_cb = Arc::clone(&snapshot);
        let tok_worker = token.clone();
        let pid_worker = plan_id.clone();
        let prof_id = self.profiles[self.selected]
            .id
            .clone()
            .or_else(|| Some(profile_name.clone()));
        let ctx_done = ctx.clone();
        let ctx_worker = ctx.clone();

        let worker = thread::Builder::new()
            .name("desktop-transfer".into())
            .spawn(move || {
                let clock = SystemClock::default();
                let res = execute_plan(
                    &data_dir,
                    &pid_worker,
                    &ExecuteOptions {
                        profile_id: prof_id,
                        filter_options,
                        ..ExecuteOptions::default()
                    },
                    &OsCopyBackend,
                    trash.as_ref(),
                    &clock,
                    &tok_worker,
                    move |snap| {
                        *snap_cb.lock().unwrap() = snap;
                        ctx_worker.request_repaint();
                    },
                );
                ctx_done.request_repaint();
                res
            });

        self.dialog = Some(match worker {
            Ok(handle) => Dialog::Transferring(TransferJob {
                profile_name,
                plan_id,
                token,
                worker: Some(handle),
                snapshot,
            }),
            Err(error) => Dialog::Message("Cannot start synchronization".into(), error.to_string()),
        });
    }

    pub(super) fn poll_transfer(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Transferring(job)) = &mut self.dialog else {
            return;
        };
        let Some(worker) = job.worker.as_ref() else {
            return;
        };
        if !worker.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let plan_id = job.plan_id.clone();
        let result = job.worker.take().unwrap().join().unwrap_or_else(|_| {
            Err(SyncError::new(
                ErrorCode::Unexpected,
                "The transfer worker stopped unexpectedly.",
            ))
        });
        self.preview.reset_exclusions();
        self.preview.clear_temp_bypasses();
        self.preview.invalidate();
        match result {
            Ok(record) => {
                if !record.failed.is_empty() && record.state != JobState::Cancelled {
                    self.dialog = Some(Dialog::Interrupted(InterruptedDraft {
                        record,
                        apply_to_similar: false,
                        plan_id,
                    }));
                } else {
                    self.dialog = Some(Dialog::Report(record));
                }
            }
            Err(error) => {
                self.dialog = Some(Dialog::Message(
                    "Synchronization failed".into(),
                    error.message,
                ));
            }
        }
    }
}

pub(super) fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(super) fn interrupted_body(ui: &mut Ui, draft: &mut InterruptedDraft) {
    let first = draft
        .record
        .effective_issues()
        .into_iter()
        .find(|i| i.severity == cleansync_api::IssueSeverity::Error);
    ui.strong("File operation interrupted");
    // Only claim the original survived when the executor confirmed it.
    ui.label(match &first {
        Some(issue) if issue.original_intact => {
            "The original file is intact. Close any program using it and retry, or skip."
        }
        _ => "Review the error below, then retry or skip.",
    });
    ui.add_space(6.0);
    if let Some(issue) = first {
        let path_str = issue
            .relative_path
            .as_ref()
            .map(|p| p.as_path().display().to_string())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.weak("File");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&path_str).strong()).truncate())
                    .on_hover_text(&path_str);
            });
        });
        ui.horizontal(|ui| {
            ui.weak("Operation");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(&issue.operation);
            });
        });
        ui.colored_label(ui.visuals().error_fg_color, &issue.message);
    }
    ui.add_space(6.0);
    ui.checkbox(&mut draft.apply_to_similar, "Apply to similar errors");
}

pub(super) fn report_title(record: &RunRecord) -> &'static str {
    match (record.state, record.outcome) {
        (JobState::Interrupted, _) => "Synchronization interrupted",
        (JobState::Cancelled, _) => "Synchronization cancelled",
        (_, RunOutcome::Error) => "Completed with errors",
        (_, RunOutcome::Warning) => "Completed with warnings",
        _ => "Synchronization complete",
    }
}

fn report_count(count: usize, unit: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{} {unit}{suffix}", format_count(count as u64))
}

pub(super) fn report_body(ui: &mut Ui, record: &RunRecord) {
    use cleansync_api::IssueSeverity;

    let issues = record.effective_issues();
    let err_count = issues
        .iter()
        .filter(|i| i.severity == IssueSeverity::Error)
        .count();
    let warn_count = issues
        .iter()
        .filter(|i| i.severity == IssueSeverity::Warning)
        .count();

    // Subtitle row: status icon + profile name on left, severity summary on right.
    ui.horizontal(|ui| {
        let icon = match (record.state, record.outcome) {
            (JobState::Cancelled, _) => Icon::Dash,
            (_, RunOutcome::Error) => Icon::Error,
            (_, RunOutcome::Warning) => Icon::Warning,
            _ => Icon::Success,
        };
        let (ir, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
        icon.draw(ui, ir.center(), muted(ui));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if err_count > 0 || warn_count > 0 {
                let warn_text = report_count(warn_count, "warning");
                let err_text = report_count(err_count, "error");
                let sev_color = if err_count > 0 {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().warn_fg_color
                };
                ui.label(
                    RichText::new(format!("{err_text} · {warn_text}"))
                        .font(theme::bold(13.0))
                        .color(sev_color),
                );
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&record.profile_name).strong()).truncate())
                    .on_hover_text(&record.profile_name);
            });
        });
    });
    ui.add_space(8.0);

    // Summary stats card (4 columns matching Frames 32 & 33).
    let duration = record
        .completed_at_unix_s
        .and_then(|end| u64::try_from(end.saturating_sub(record.started_at_unix_s)).ok())
        .map_or_else(|| "Unknown".to_owned(), format_duration);
    let has_split_counts = record.created_files_count > 0
        || record.updated_files_count > 0
        || record.copied_files.is_empty();
    let (c1_label, c1_val, c2_label, c2_val) = if has_split_counts {
        let created_total = record.created_files_count + record.created_dirs.len();
        (
            "Created",
            report_count(
                created_total,
                if record.created_dirs.is_empty() {
                    "file"
                } else {
                    "item"
                },
            ),
            "Updated",
            report_count(record.updated_files_count, "file"),
        )
    } else {
        (
            "Copied",
            report_count(record.copied_files.len(), "file"),
            "Folders",
            format!("{}", record.created_dirs.len()),
        )
    };
    let stats = [
        (c1_label, c1_val),
        (c2_label, c2_val),
        ("Transferred", review::bytes(record.bytes_copied)),
        ("Duration", duration),
    ];
    egui::Frame::new()
        .fill(color(ui, 0xf3f7fc, 0x162436))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            let inner_w = ui.available_width().max(260.0);
            ui.set_width(inner_w);
            let (card_rect, _) = ui.allocate_exact_size(vec2(inner_w, 42.0), egui::Sense::hover());
            let col_w = card_rect.width() / stats.len() as f32;
            for (idx, (label, value)) in stats.iter().enumerate() {
                let col_rect = Rect::from_min_size(
                    Pos2::new(card_rect.left() + idx as f32 * col_w, card_rect.top()),
                    vec2((col_w - 8.0).max(40.0), card_rect.height()),
                );
                let mut col_ui = child(ui, col_rect);
                col_ui.spacing_mut().item_spacing.y = 2.0;
                col_ui
                    .add(egui::Label::new(RichText::new(*label).color(muted(&col_ui))).truncate());
                col_ui
                    .add(egui::Label::new(RichText::new(value).strong()).truncate())
                    .on_hover_text(value);
            }
        });

    // Describe only confirmed removals, including in partial and cancelled runs.
    let recycle_action = if cfg!(target_os = "windows") {
        "moved to the Recycle Bin"
    } else {
        "moved to the Trash"
    };
    for (count, action) in [
        (record.confirmed_recycled(), recycle_action),
        (record.permanently_deleted.len(), "permanently deleted"),
    ] {
        if count > 0 {
            ui.add_space(6.0);
            let verb = if count == 1 { "was" } else { "were" };
            ui.label(format!("{} {verb} {action}.", report_count(count, "item")));
        }
    }
    let unverified = record.unverified_removals();
    if unverified > 0 {
        ui.add_space(6.0);
        let verb = if unverified == 1 { "was" } else { "were" };
        ui.label(format!(
            "{} {verb} removed. This older report can't confirm they reached the Recycle Bin.",
            report_count(unverified, "item")
        ));
    }

    let (file_issues, run_issues): (Vec<_>, Vec<_>) = issues
        .into_iter()
        .partition(|i| i.resolved_path.is_some() || i.relative_path.is_some());

    if !file_issues.is_empty() {
        ui.add_space(12.0);
        ui.strong("Files needing attention");
        ui.add_space(4.0);
        for issue in &file_issues {
            ui.separator();
            let is_err = issue.severity == IssueSeverity::Error;
            let sev_label = if is_err { "Error" } else { "Warning" };
            let sev_color = if is_err {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().warn_fg_color
            };
            let display_path = issue
                .resolved_path
                .as_deref()
                .or_else(|| {
                    issue
                        .relative_path
                        .as_ref()
                        .and_then(|p| p.as_path().to_str())
                })
                .unwrap_or("Unknown path");
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
                (if is_err { Icon::Error } else { Icon::Warning }).draw(ui, ir.center(), sev_color);
                ui.label(
                    RichText::new(sev_label)
                        .font(theme::bold(13.0))
                        .color(sev_color),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(&issue.operation);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(display_path).font(theme::bold(13.0)))
                                .truncate(),
                        )
                        .on_hover_text(display_path);
                    });
                });
            });
            let detail = match &issue.recovery_hint {
                Some(hint) if !issue.message.contains(hint.as_str()) => {
                    format!("{} {}", issue.message, hint)
                }
                _ => issue.message.clone(),
            };
            ui.add(egui::Label::new(RichText::new(detail).color(muted(ui))).wrap());
        }
    }

    if !run_issues.is_empty() {
        ui.add_space(10.0);
        ui.strong("Run notices");
        ui.add_space(4.0);
        for issue in &run_issues {
            let color = if issue.severity == IssueSeverity::Error {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().warn_fg_color
            };
            ui.add(egui::Label::new(RichText::new(&issue.message).color(color)).wrap());
        }
    }
}

pub(super) fn interrupted_buttons(
    ui: &mut Ui,
    draft: &InterruptedDraft,
    next_dialog: &mut Option<Dialog>,
) -> bool {
    let mut close = false;
    if ui
        .add(
            Button::new(RichText::new("Skip").color(Color32::WHITE))
                .fill(Color32::from_rgb(34, 91, 211)),
        )
        .clicked()
    {
        *next_dialog = Some(Dialog::Report(draft.record.clone()));
        close = true;
    }
    if ui.button("Cancel").clicked() {
        *next_dialog = Some(Dialog::Report(draft.record.clone()));
        close = true;
    }
    close
}

pub(super) fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} sec")
    } else if secs >= 3600 {
        format!("{} h {:02} min", secs / 3600, secs / 60 % 60)
    } else {
        format!("{} min {:02} sec", secs / 60, secs % 60)
    }
}
