//! Background synchronization worker and dialogs for Frame 09 (Transfer monitor
//! with 60-second throughput graph), Frame 10 (Interrupted) and Frame 11 (Report).

use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use cleansync_api::{
    CancellationToken, ErrorCode, ExecuteOptions, JobState, OsCopyBackend, Plan, RunOutcome,
    RunRecord, SyncError, SystemClock, TransferSnapshot, execute_plan,
};
use eframe::egui::{
    self, Align, Button, Color32, Layout, Pos2, Rect, RichText, ScrollArea, Shape, Stroke, Ui, vec2,
};

use super::*;

pub(super) struct TransferJob {
    pub profile_name: String,
    pub plan_id: String,
    pub source_label: String,
    pub dest_label: String,
    pub token: CancellationToken,
    pub worker: Option<JoinHandle<Result<RunRecord, SyncError>>>,
    pub snapshot: Arc<Mutex<TransferSnapshot>>,
    pub started: Instant,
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
        let (source_label, dest_label) = plan
            .profile
            .folders
            .first()
            .map(|p| (p.left.display().to_string(), p.right.display().to_string()))
            .unwrap_or_default();
        let total_ops = plan.counts().total_changes() as u64;
        let initial = TransferSnapshot {
            job_id: String::new(),
            phase: cleansync_api::Phase::Transferring,
            paused: false,
            items_completed: 0,
            items_total: total_ops,
            bytes_completed: 0,
            bytes_total: plan.transfer_bytes,
            remaining_items: total_ops,
            skipped_items: 0,
            error_count: 0,
            elapsed_active_ms: 0,
            current_bytes_per_sec: 0,
            eta_seconds: None,
            effective_copy_limit: 1,
            samples_60s: vec![0; 60],
            active_files: Vec::new(),
            recent_activity: Vec::new(),
        };
        let snapshot = Arc::new(Mutex::new(initial));
        let snap_cb = Arc::clone(&snapshot);
        let tok_worker = token.clone();
        let pid_worker = plan_id.clone();
        let prof_id = self.profiles[self.selected]
            .id
            .clone()
            .or_else(|| Some(profile_name.clone()));
        let default_concurrency = Some(state.settings.copy_concurrency);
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
                        concurrency: default_concurrency,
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
                source_label,
                dest_label,
                token,
                worker: Some(handle),
                snapshot,
                started: Instant::now(),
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

impl TransferJob {
    pub fn body(&self, ui: &mut Ui) {
        let snap = self.snapshot.lock().unwrap().clone();
        let frac = if snap.bytes_total > 0 {
            (snap.bytes_completed as f32 / snap.bytes_total as f32).clamp(0.0, 1.0)
        } else if snap.items_total > 0 {
            (snap.items_completed as f32 / snap.items_total as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pct = (frac * 100.0).round() as u32;
        let inner_w = ui.available_width();
        let compact = inner_w < 680.0;

        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Synchronizing {}", self.profile_name)).strong(),
                )
                .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.strong(format!("{pct}%"));
            });
        });
        ui.add(
            egui::ProgressBar::new(frac)
                .desired_width(inner_w)
                .desired_height(8.0)
                .animate(!self.token.is_paused() && !self.token.is_cancelled()),
        );
        ui.horizontal(|ui| {
            let half = ((inner_w - 28.0) * 0.5).max(80.0);
            ui.allocate_ui_with_layout(
                vec2(half, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_max_width(half);
                    ui.add(egui::Label::new(RichText::new(&self.source_label).weak()).truncate())
                        .on_hover_text(&self.source_label);
                },
            );
            ui.weak("→");
            ui.allocate_ui_with_layout(
                vec2(half, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_max_width(half);
                    ui.add(egui::Label::new(RichText::new(&self.dest_label).weak()).truncate())
                        .on_hover_text(&self.dest_label);
                },
            );
        });
        ui.add_space(6.0);

        // Two-column layout: left = metrics + 60s graph + active files; right = Recent activity.
        let right_w = if compact {
            (inner_w * 0.38).clamp(180.0, 288.0)
        } else {
            288.0_f32.min(inner_w * 0.34)
        };
        let left_w = (inner_w - right_w - 18.0).max(200.0);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(left_w, 310.0), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} of {}",
                        review::bytes(snap.bytes_completed),
                        review::bytes(snap.bytes_total)
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak(format!(
                            "{} of {} files",
                            snap.items_completed, snap.items_total
                        ));
                    });
                });
                ui.add_space(4.0);

                // Key transfer metrics accessible without the graph.
                let speed_text = if snap.paused {
                    "Paused".into()
                } else {
                    format!("{}/s", review::bytes(snap.current_bytes_per_sec))
                };
                let eta_text = if snap.paused {
                    "Paused".into()
                } else {
                    match snap.eta_seconds {
                        Some(s) => format!("~{}", format_duration(s)),
                        None => "Estimating".into(),
                    }
                };
                let elapsed_text = format_duration(
                    (snap.elapsed_active_ms / 1000).max(self.started.elapsed().as_secs()),
                );
                ui.horizontal(|ui| {
                    for (label, val) in [
                        ("Transfer speed", speed_text.as_str()),
                        ("Time remaining", eta_text.as_str()),
                        ("Elapsed time", elapsed_text.as_str()),
                    ] {
                        ui.vertical(|ui| {
                            ui.weak(label);
                            ui.strong(val);
                        });
                        ui.add_space(12.0);
                    }
                });
                ui.add_space(6.0);

                // 60-second aggregate throughput graph.
                draw_throughput_graph(ui, left_w, 96.0, &snap.samples_60s, compact);
                ui.add_space(6.0);

                // Active files directly under the graph (bounded vertical scroll).
                let active_bar_w = (left_w - 14.0).max(120.0);
                ScrollArea::vertical()
                    .id_salt("active_files")
                    .max_height(88.0)
                    .max_width(left_w)
                    .show(ui, |ui| {
                        ui.set_width(active_bar_w);
                        ui.set_max_width(active_bar_w);
                        if snap.active_files.is_empty() {
                            ui.weak("Preparing next file…");
                        } else {
                            for active in &snap.active_files {
                                let file_frac = if active.total_bytes > 0 {
                                    (active.bytes_copied as f32 / active.total_bytes as f32)
                                        .clamp(0.0, 1.0)
                                } else {
                                    1.0
                                };
                                let rel = active.key.relative_path.as_path().display().to_string();
                                ui.horizontal(|ui| {
                                    ui.set_max_width(active_bar_w);
                                    let pct_text =
                                        format!("{}%", (file_frac * 100.0).round() as u32);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.weak(pct_text);
                                        ui.with_layout(
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.add(egui::Label::new(&rel).truncate())
                                                    .on_hover_text(&rel);
                                            },
                                        );
                                    });
                                });
                                ui.add(
                                    egui::ProgressBar::new(file_frac)
                                        .desired_width(active_bar_w)
                                        .desired_height(4.0),
                                );
                                ui.add_space(2.0);
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.weak(format!("{} files remaining", snap.remaining_items));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.weak(format!(
                            "{} skipped · {} errors · {} copy limit",
                            snap.skipped_items,
                            snap.error_count,
                            snap.effective_copy_limit.max(1)
                        ));
                    });
                });
            });

            ui.separator();

            ui.allocate_ui_with_layout(vec2(right_w, 310.0), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(right_w);
                ui.set_max_width(right_w);
                ui.strong("Recent activity");
                ui.add_space(4.0);
                let list_w = (right_w - 12.0).max(120.0);
                ScrollArea::vertical()
                    .id_salt("recent_activity")
                    .max_height(270.0)
                    .max_width(right_w)
                    .show(ui, |ui| {
                        ui.set_width(list_w);
                        ui.set_max_width(list_w);
                        if snap.recent_activity.is_empty() {
                            ui.weak("Waiting for completed operations…");
                        } else {
                            for item in &snap.recent_activity {
                                ui.horizontal(|ui| {
                                    ui.set_max_width(list_w);
                                    ui.weak(format_duration(item.elapsed_ms / 1000));
                                    if item.error.is_some() {
                                        ui.colored_label(ui.visuals().error_fg_color, &item.action);
                                    } else {
                                        ui.strong(&item.action);
                                    }
                                    ui.add(egui::Label::new(&item.path).truncate())
                                        .on_hover_text(&item.path);
                                });
                            }
                        }
                    });
            });
        });
    }

    pub fn buttons(&self, ui: &mut Ui) {
        if self.token.is_cancelled() {
            ui.label("Cancelling…");
            return;
        }
        let paused = self.token.is_paused();
        if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
            self.token.set_paused(!paused);
        }
        if ui.button("Cancel").clicked() {
            self.token.cancel();
        }
    }
}

fn draw_throughput_graph(ui: &mut Ui, width: f32, height: f32, samples: &[u64], compact: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    let paint = ui.painter();
    paint.rect_filled(rect, 4.0, color(ui, 0xf3f6fb, 0x1a2638));
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 8.0),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 20.0),
    );
    let max_bps = samples.iter().copied().max().unwrap_or(0).max(1);
    let n = samples.len().max(2);
    let step = plot.width() / (n - 1) as f32;
    let points: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, &bps)| {
            let x = plot.left() + i as f32 * step;
            let y = plot.bottom() - (bps as f32 / max_bps as f32) * plot.height();
            Pos2::new(x, y)
        })
        .collect();
    // Baseline + throughput polyline + latest sample dot.
    paint.line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0, muted(ui)),
    );
    if points.len() >= 2 {
        paint.add(Shape::line(points.clone(), Stroke::new(1.8, accent(ui))));
    }
    if let Some(&last) = points.last() {
        paint.circle_filled(last, 3.0, accent(ui));
    }
    let ticks: &[(&str, f32)] = if compact {
        &[("60s ago", 0.0), ("30s", 0.5), ("Now", 1.0)]
    } else {
        &[
            ("60s ago", 0.0),
            ("45s", 0.25),
            ("30s", 0.5),
            ("15s", 0.75),
            ("Now", 1.0),
        ]
    };
    for &(label, frac) in ticks {
        let x = plot.left() + plot.width() * frac;
        let align = if frac == 0.0 {
            egui::Align2::LEFT_BOTTOM
        } else if frac == 1.0 {
            egui::Align2::RIGHT_BOTTOM
        } else {
            egui::Align2::CENTER_BOTTOM
        };
        paint.text(
            Pos2::new(x, rect.bottom() - 3.0),
            align,
            label,
            egui::FontId::proportional(10.0),
            muted(ui),
        );
    }
}

pub(super) fn interrupted_body(ui: &mut Ui, draft: &mut InterruptedDraft) {
    let first = draft.record.failed.first();
    ui.strong("File operation interrupted");
    ui.label("The original file is intact. Close any program using it and retry, or skip.");
    ui.add_space(6.0);
    if let Some((key, err)) = first {
        ui.horizontal(|ui| {
            ui.weak("File");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.strong(key.relative_path.as_path().display().to_string());
            });
        });
        ui.horizontal(|ui| {
            ui.weak("Operation");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label("Replace destination");
            });
        });
        ui.colored_label(ui.visuals().error_fg_color, &err.message);
    }
    ui.add_space(6.0);
    ui.checkbox(&mut draft.apply_to_similar, "Apply to similar errors");
}

pub(super) fn report_body(ui: &mut Ui, record: &RunRecord) {
    let heading = match (record.state, record.outcome) {
        (JobState::Cancelled, _) => "Synchronization cancelled",
        (_, RunOutcome::Error) => "Synchronization completed with errors",
        (_, RunOutcome::Warning) => "Synchronization completed with warnings",
        _ => "Synchronization complete",
    };
    ui.strong(heading);
    ui.weak(&record.profile_name);
    ui.add_space(8.0);

    let deleted_label = if !record.permanently_deleted.is_empty() {
        "Permanently deleted"
    } else {
        "Moved to Recycle Bin"
    };
    let deleted_count = record.trashed.len() + record.permanently_deleted.len();

    for (label, value) in [
        (
            "Created / copied",
            format!(
                "{} files, {} folders",
                record.copied_files.len(),
                record.created_dirs.len()
            ),
        ),
        (deleted_label, format!("{deleted_count} items")),
        ("Transferred", review::bytes(record.bytes_copied)),
        ("Skipped", format!("{} items", record.skipped.len())),
        (
            "Errors",
            if record.failed.is_empty() {
                "None".into()
            } else {
                format!("{} failed", record.failed.len())
            },
        ),
    ] {
        ui.horizontal(|ui| {
            ui.label(label);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.strong(value);
            });
        });
        ui.separator();
    }

    for (key, err) in &record.failed {
        ui.colored_label(
            ui.visuals().error_fg_color,
            format!("{}: {}", key.relative_path.as_path().display(), err.message),
        );
    }
    for w in &record.warnings {
        ui.colored_label(ui.visuals().warn_fg_color, &w.message);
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

fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} sec")
    } else {
        format!("{} min {:02} sec", secs / 60, secs % 60)
    }
}
