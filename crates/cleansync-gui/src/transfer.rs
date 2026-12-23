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

impl TransferJob {
    /// Dedicated Frame 09 Transfer monitor matching `CleanSync.figcraft` (`1060 × 526`
    /// clamped cleanly to the live viewport with 16 pt margins; `728 × 526` at `760 × 560`).
    pub fn show_modal(&self, ui: &mut Ui) {
        let snap = self.snapshot.lock().unwrap().clone();
        let frac = if snap.bytes_total > 0 {
            (snap.bytes_completed as f32 / snap.bytes_total as f32).clamp(0.0, 1.0)
        } else if snap.items_total > 0 {
            (snap.items_completed as f32 / snap.items_total as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pct = (frac * 100.0).round() as u32;

        let content = ui.ctx().content_rect();
        let card_w = 1060.0_f32.min(content.width() - 32.0).max(520.0);
        let card_h = 526.0_f32.min(content.height() - 32.0).max(400.0);
        let compact = card_w < 860.0;
        let right_w = if compact {
            288.0_f32.min(card_w * 0.40)
        } else {
            388.0_f32.min(card_w * 0.37)
        };
        let left_w = card_w - right_w;
        let footer_h = 56.0_f32;

        let (card_rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), egui::Sense::hover());
        let border = color(ui, 0xdce4ef, 0x263850);

        // Edge-to-edge vertical pane divider and shared bottom footer hairline.
        let split_x = card_rect.left() + left_w;
        let footer_y = card_rect.bottom() - footer_h;
        ui.painter().line_segment(
            [
                Pos2::new(split_x, card_rect.top()),
                Pos2::new(split_x, card_rect.bottom()),
            ],
            Stroke::new(1.0, border),
        );
        ui.painter().line_segment(
            [
                Pos2::new(card_rect.left(), footer_y),
                Pos2::new(card_rect.right(), footer_y),
            ],
            Stroke::new(1.0, border),
        );

        let pad_x = if compact { 18.0 } else { 24.0 };
        let pad_y = 20.0;

        // === LEFT BODY ===
        let left_body_rect = Rect::from_min_max(
            Pos2::new(card_rect.left() + pad_x, card_rect.top() + pad_y),
            Pos2::new(split_x - pad_x, footer_y - 8.0),
        );
        let left_inner_w = left_body_rect.width();
        let mut left_ui = child(ui, left_body_rect);
        left_ui.set_max_width(left_inner_w);
        left_ui.spacing_mut().item_spacing.y = 0.0;

        // Title + overall percentage
        left_ui.horizontal(|ui| {
            ui.set_max_width(left_inner_w);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{pct}%"))
                        .font(theme::bold(20.0))
                        .color(accent(ui)),
                );
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Synchronizing {}", self.profile_name))
                                .font(theme::bold(20.0))
                                .color(ink(ui)),
                        )
                        .truncate(),
                    );
                });
            });
        });
        left_ui.add_space(4.0);

        // Source -> Destination subtitle
        left_ui.horizontal(|ui| {
            let max_half = ((left_inner_w - 30.0) * 0.5).max(80.0);
            let src_font = egui::FontId::proportional(12.5);
            let src_shown = fit(ui, &self.source_label, &src_font, max_half);
            let dst_shown = fit(ui, &self.dest_label, &src_font, max_half);
            ui.label(
                RichText::new(src_shown)
                    .font(src_font.clone())
                    .color(muted(ui)),
            )
            .on_hover_text(&self.source_label);
            let (arrow_r, _) = ui.allocate_exact_size(vec2(22.0, 16.0), egui::Sense::hover());
            Icon::Right.draw(ui, arrow_r.center(), accent(ui));
            ui.label(RichText::new(dst_shown).font(src_font).color(muted(ui)))
                .on_hover_text(&self.dest_label);
        });
        left_ui.add_space(12.0);

        // Clean pill progress bar (NO spinner!)
        draw_progress_bar(&mut left_ui, left_inner_w, 8.0, frac);
        left_ui.add_space(8.0);

        // Bytes & file count row
        left_ui.horizontal(|ui| {
            ui.set_max_width(left_inner_w);
            ui.label(
                RichText::new(format!(
                    "{} of {}",
                    review::bytes(snap.bytes_completed),
                    review::bytes(snap.bytes_total)
                ))
                .font(theme::bold(13.0))
                .color(ink(ui)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} of {} files",
                        format_count(snap.items_completed),
                        format_count(snap.items_total)
                    ))
                    .font(egui::FontId::proportional(13.0))
                    .color(muted(ui)),
                );
            });
        });
        left_ui.add_space(14.0);

        // Three equal metric columns with crisp vertical hairlines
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
        let elapsed_text =
            format_duration((snap.elapsed_active_ms / 1000).max(self.started.elapsed().as_secs()));
        let (metrics_rect, _) =
            left_ui.allocate_exact_size(vec2(left_inner_w, 42.0), egui::Sense::hover());
        let col_w = metrics_rect.width() / 3.0;
        let metrics = [
            ("Transfer speed", speed_text.as_str(), accent(&left_ui)),
            ("Time remaining", eta_text.as_str(), ink(&left_ui)),
            ("Elapsed time", elapsed_text.as_str(), ink(&left_ui)),
        ];
        for (idx, (label, val, val_color)) in metrics.iter().enumerate() {
            let x = metrics_rect.left() + idx as f32 * col_w;
            if idx > 0 {
                left_ui.painter().line_segment(
                    [
                        Pos2::new(x, metrics_rect.top() + 4.0),
                        Pos2::new(x, metrics_rect.bottom() - 4.0),
                    ],
                    Stroke::new(1.0, border),
                );
            }
            let pad_left = if idx == 0 { 0.0 } else { 14.0 };
            left_ui.painter().text(
                Pos2::new(x + pad_left, metrics_rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                *label,
                egui::FontId::proportional(12.0),
                muted(&left_ui),
            );
            left_ui.painter().text(
                Pos2::new(x + pad_left, metrics_rect.top() + 20.0),
                egui::Align2::LEFT_TOP,
                *val,
                theme::bold(17.0),
                *val_color,
            );
        }
        left_ui.add_space(12.0);

        // Compute exact heights so graph + fixed active-files area fill left body with ZERO jump!
        let active_h = 88.0_f32;
        let remaining_for_graph =
            (left_body_rect.bottom() - left_ui.cursor().top() - active_h - 16.0).max(96.0);
        draw_throughput_graph(
            &mut left_ui,
            left_inner_w,
            remaining_for_graph,
            &snap.samples_60s,
            compact,
        );
        left_ui.add_space(10.0);

        // Hairline rule above the fixed-height active files region
        let rule_y = left_ui.cursor().top();
        left_ui.painter().line_segment(
            [
                Pos2::new(left_body_rect.left(), rule_y),
                Pos2::new(left_body_rect.right(), rule_y),
            ],
            Stroke::new(1.0, border),
        );
        left_ui.add_space(8.0);

        // Fixed-height active files area: ALWAYS reserves the same vertical height,
        // NO "Preparing next file..." placeholder, so the bottom footer NEVER bounces!
        let active_rect = Rect::from_min_max(
            Pos2::new(left_body_rect.left(), left_ui.cursor().top()),
            Pos2::new(left_body_rect.right(), left_body_rect.bottom()),
        );
        let mut active_ui = child(&mut left_ui, active_rect);
        ScrollArea::vertical()
            .id_salt("active_files")
            .auto_shrink([false, false])
            .show(&mut active_ui, |ui| {
                let bar_w = ui.available_width().max(80.0);
                ui.set_max_width(bar_w);
                for active in &snap.active_files {
                    let file_frac = if active.total_bytes > 0 {
                        (active.bytes_copied as f32 / active.total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let rel = active.key.relative_path.as_path().display().to_string();
                    ui.horizontal(|ui| {
                        ui.set_max_width(bar_w);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{}%", (file_frac * 100.0).round() as u32))
                                    .font(theme::bold(12.5))
                                    .color(accent(ui)),
                            );
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&rel).font(theme::bold(12.5)).color(ink(ui)),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&rel);
                            });
                        });
                    });
                    ui.add_space(4.0);
                    draw_progress_bar(ui, bar_w, 4.0, file_frac);
                    ui.add_space(10.0);
                }
            });

        // === LEFT FOOTER (pinned at bottom, NEVER moves!) ===
        let left_footer_rect = Rect::from_min_max(
            Pos2::new(card_rect.left() + pad_x, footer_y),
            Pos2::new(split_x - pad_x, card_rect.bottom()),
        );
        let mut lf_ui = child(ui, left_footer_rect);
        lf_ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(
                RichText::new(format!(
                    "{} files remaining",
                    format_count(snap.remaining_items)
                ))
                .font(egui::FontId::proportional(12.5))
                .color(muted(ui)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let err_color = if snap.error_count > 0 {
                    ui.visuals().error_fg_color
                } else {
                    muted(ui)
                };
                ui.label(
                    RichText::new(format!("{} errors", format_count(snap.error_count)))
                        .font(egui::FontId::proportional(12.5))
                        .color(err_color),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new(format!("{} skipped", format_count(snap.skipped_items)))
                        .font(egui::FontId::proportional(12.5))
                        .color(muted(ui)),
                );
            });
        });

        // === RIGHT BODY (Recent activity) ===
        let right_body_rect = Rect::from_min_max(
            Pos2::new(split_x + pad_x, card_rect.top() + pad_y),
            Pos2::new(card_rect.right() - pad_x, footer_y - 6.0),
        );
        let right_inner_w = right_body_rect.width();
        let mut right_ui = child(ui, right_body_rect);
        right_ui.set_max_width(right_inner_w);
        right_ui.spacing_mut().item_spacing.y = 0.0;

        right_ui.label(
            RichText::new("Recent activity")
                .font(theme::bold(16.0))
                .color(ink(&right_ui)),
        );
        right_ui.add_space(12.0);

        // Table header: TIME | ACTION | FILE
        let time_col_w = 54.0_f32;
        let action_col_w = 68.0_f32;
        let (hdr_rect, _) =
            right_ui.allocate_exact_size(vec2(right_inner_w, 20.0), egui::Sense::hover());
        let hdr_font = theme::bold(10.5);
        right_ui.painter().text(
            Pos2::new(hdr_rect.left(), hdr_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "TIME",
            hdr_font.clone(),
            muted(&right_ui),
        );
        right_ui.painter().text(
            Pos2::new(hdr_rect.left() + time_col_w, hdr_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "ACTION",
            hdr_font.clone(),
            muted(&right_ui),
        );
        right_ui.painter().text(
            Pos2::new(
                hdr_rect.left() + time_col_w + action_col_w,
                hdr_rect.center().y,
            ),
            egui::Align2::LEFT_CENTER,
            "FILE",
            hdr_font,
            muted(&right_ui),
        );
        right_ui.painter().line_segment(
            [
                Pos2::new(hdr_rect.left(), hdr_rect.bottom()),
                Pos2::new(hdr_rect.right(), hdr_rect.bottom()),
            ],
            Stroke::new(1.0, border),
        );
        right_ui.add_space(2.0);

        let list_rect = Rect::from_min_max(
            Pos2::new(right_body_rect.left(), right_ui.cursor().top()),
            Pos2::new(right_body_rect.right(), right_body_rect.bottom()),
        );
        let mut list_ui = child(&mut right_ui, list_rect);
        ScrollArea::vertical()
            .id_salt("recent_activity")
            .auto_shrink([false, false])
            .show(&mut list_ui, |ui| {
                let row_w = ui.available_width().max(120.0);
                let file_col_w = (row_w - time_col_w - action_col_w).max(40.0);
                let row_font = egui::FontId::proportional(12.5);
                let act_font = theme::bold(12.5);
                let green = color(ui, 0x00845d, 0x68e4b7);
                for (idx, item) in snap.recent_activity.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(vec2(row_w, 32.0), egui::Sense::hover());
                    let display_action = if item.error.is_some() {
                        "Failed"
                    } else {
                        match item.action.as_str() {
                            "create" | "create_dir" | "Created" => "Created",
                            "update" | "copy" | "Copied" | "Updated" => "Updated",
                            "delete" | "trash" | "Deleted" => "Deleted",
                            other => other,
                        }
                    };
                    let act_color = match display_action {
                        "Created" => green,
                        "Updated" => accent(ui),
                        "Deleted" | "Failed" => ui.visuals().error_fg_color,
                        _ => ink(ui),
                    };
                    let full_path = item.full_path.as_deref().unwrap_or(item.path.as_str());
                    let file_name = item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path);
                    let shown_file = fit(ui, file_name, &row_font, file_col_w - 8.0);
                    let file_rect = Rect::from_min_max(
                        Pos2::new(r.left() + time_col_w + action_col_w - 4.0, r.top() + 3.0),
                        Pos2::new(r.right(), r.bottom() - 3.0),
                    );
                    let tooltip_text = if let Some(err) = &item.error {
                        format!("{full_path}\n{err}")
                    } else {
                        full_path.to_owned()
                    };
                    let file_resp = ui
                        .push_id(("activity_file", idx), |ui| {
                            let resp = ui
                                .allocate_rect(file_rect, egui::Sense::focusable_noninteractive());
                            let accessible = if let Some(err) = &item.error {
                                format!("{display_action} · {full_path} · {err}")
                            } else {
                                format!("{display_action} · {full_path}")
                            };
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Label, true, &accessible)
                            });
                            resp
                        })
                        .inner;
                    if file_resp.has_focus() || file_resp.hovered() {
                        ui.painter().rect_filled(file_rect, 4.0, tint(ui));
                    }
                    if file_resp.has_focus() {
                        ui.painter().rect_stroke(
                            file_rect,
                            4.0,
                            Stroke::new(1.5, accent(ui)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.painter().text(
                        Pos2::new(r.left(), r.center().y),
                        egui::Align2::LEFT_CENTER,
                        format_mmss(item.elapsed_ms / 1000),
                        row_font.clone(),
                        muted(ui),
                    );
                    ui.painter().text(
                        Pos2::new(r.left() + time_col_w, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        display_action,
                        act_font.clone(),
                        act_color,
                    );
                    ui.painter().text(
                        Pos2::new(r.left() + time_col_w + action_col_w, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        shown_file,
                        row_font.clone(),
                        if file_resp.has_focus() {
                            accent(ui)
                        } else {
                            ink(ui)
                        },
                    );
                    ui.painter().line_segment(
                        [
                            Pos2::new(r.left(), r.bottom()),
                            Pos2::new(r.right(), r.bottom()),
                        ],
                        Stroke::new(0.5, border),
                    );
                    tip(&file_resp, &tooltip_text);
                }
            });

        // === RIGHT FOOTER (Cancel + primary Pause/Resume pinned at bottom right) ===
        let right_footer_rect = Rect::from_min_max(
            Pos2::new(split_x + pad_x, footer_y),
            Pos2::new(card_rect.right() - pad_x, card_rect.bottom()),
        );
        let mut rf_ui = child(ui, right_footer_rect);
        rf_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().button_padding = vec2(16.0, 8.0);
            if self.token.is_cancelled() {
                ui.weak("Cancelling…");
            } else {
                let paused = self.token.is_paused();
                let label = if paused { "Resume" } else { "Pause" };
                if ui
                    .add(
                        Button::new(
                            RichText::new(label)
                                .font(theme::bold(13.0))
                                .color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(34, 91, 211)),
                    )
                    .clicked()
                {
                    self.token.set_paused(!paused);
                }
                ui.add_space(6.0);
                if ui
                    .add(Button::new(RichText::new("Cancel").font(theme::bold(13.0))))
                    .clicked()
                {
                    self.token.cancel();
                }
            }
        });
    }

    #[allow(dead_code)]
    pub fn body(&self, ui: &mut Ui) {
        self.show_modal(ui);
    }

    #[allow(dead_code)]
    pub fn buttons(&self, _ui: &mut Ui) {}
}

fn draw_progress_bar(ui: &mut Ui, width: f32, height: f32, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(4.0), height), egui::Sense::hover());
    let radius = height * 0.5;
    let track = color(ui, 0xe7eef6, 0x24364e);
    ui.painter().rect_filled(rect, radius, track);
    let fill_w = (rect.width() * frac.clamp(0.0, 1.0)).max(0.0);
    if fill_w > 0.5 {
        let fill_rect =
            Rect::from_min_size(rect.min, vec2(fill_w.max(height.min(rect.width())), height));
        ui.painter().rect_filled(fill_rect, radius, accent(ui));
    }
}

fn draw_throughput_graph(ui: &mut Ui, width: f32, height: f32, samples: &[u64], compact: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    let paint = ui.painter();
    let axis_w = 36.0_f32;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + axis_w, rect.top() + 8.0),
        Pos2::new(rect.right() - 4.0, rect.bottom() - 20.0),
    );
    let raw_max = samples.iter().copied().max().unwrap_or(0);
    // Pick clean rounded MiB/s (or KiB/s for low rates) ceiling in 3 steps matching FigCraft (0, 50, 100, 150).
    let (scale_max, y_labels): (u64, [String; 4]) = if raw_max >= 3 * 1024 * 1024 {
        let max_mib = raw_max.div_ceil(1024 * 1024);
        let step_mib = nice_step(max_mib.div_ceil(3));
        let top_mib = step_mib * 3;
        (
            top_mib * 1024 * 1024,
            [
                "0".into(),
                format!("{step_mib}"),
                format!("{}", step_mib * 2),
                format!("{top_mib}"),
            ],
        )
    } else {
        let max_kib = raw_max.div_ceil(1024).max(3);
        let step_kib = nice_step(max_kib.div_ceil(3));
        let top_kib = step_kib * 3;
        (
            top_kib * 1024,
            [
                "0".into(),
                format!("{step_kib}K"),
                format!("{}K", step_kib * 2),
                format!("{top_kib}K"),
            ],
        )
    };

    // Horizontal gridlines + Y-axis labels
    let grid_color = color(ui, 0xe4ebf3, 0x263850);
    let axis_font = egui::FontId::proportional(10.5);
    for (i, label) in y_labels.iter().enumerate() {
        let frac = i as f32 / 3.0;
        let y = plot.bottom() - frac * plot.height();
        paint.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, grid_color),
        );
        paint.text(
            Pos2::new(plot.left() - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            label,
            axis_font.clone(),
            muted(ui),
        );
    }

    let n = samples.len().max(2);
    let step = plot.width() / (n - 1) as f32;
    let points: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, &bps)| {
            let x = plot.left() + i as f32 * step;
            let ratio = (bps as f32 / scale_max.max(1) as f32).clamp(0.0, 1.0);
            let y = plot.bottom() - ratio * plot.height();
            Pos2::new(x, y)
        })
        .collect();

    // Translucent shaded area fill beneath the throughput curve.
    if points.len() >= 2 {
        let fill = color(ui, 0xdbeafe, 0x1c3558).gamma_multiply(0.55);
        for w in points.windows(2) {
            let p0 = w[0];
            let p1 = w[1];
            if p0.y < plot.bottom() - 0.5 || p1.y < plot.bottom() - 0.5 {
                let mut mesh = egui::Mesh::default();
                let base_idx = mesh.vertices.len() as u32;
                mesh.colored_vertex(Pos2::new(p0.x, plot.bottom()), fill);
                mesh.colored_vertex(p0, fill);
                mesh.colored_vertex(p1, fill);
                mesh.colored_vertex(Pos2::new(p1.x, plot.bottom()), fill);
                mesh.add_triangle(base_idx, base_idx + 1, base_idx + 2);
                mesh.add_triangle(base_idx, base_idx + 2, base_idx + 3);
                paint.add(Shape::mesh(mesh));
            }
        }
        paint.add(Shape::line(points.clone(), Stroke::new(1.8, accent(ui))));
    }
    if let Some(&last) = points.last() {
        paint.circle_filled(last, 3.2, accent(ui));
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
            Pos2::new(x, rect.bottom() - 2.0),
            align,
            label,
            axis_font.clone(),
            muted(ui),
        );
    }
}

fn nice_step(min_step: u64) -> u64 {
    for &step in &[
        1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 5000,
    ] {
        if step >= min_step {
            return step;
        }
    }
    min_step.next_power_of_two()
}

fn format_count(n: u64) -> String {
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

fn format_mmss(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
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

pub(super) fn report_title(record: &RunRecord) -> &'static str {
    match (record.state, record.outcome) {
        (JobState::Cancelled, _) => "Synchronization cancelled",
        (_, RunOutcome::Error) => "Completed with errors",
        (_, RunOutcome::Warning) => "Completed with warnings",
        _ => "Synchronization complete",
    }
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
        ui.strong(&record.profile_name);
        if err_count > 0 || warn_count > 0 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let warn_text = format!(
                    "{warn_count} {}",
                    if warn_count == 1 {
                        "warning"
                    } else {
                        "warnings"
                    }
                );
                let err_text = format!(
                    "{err_count} {}",
                    if err_count == 1 { "error" } else { "errors" }
                );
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
            });
        }
    });
    ui.add_space(8.0);

    // Summary stats card (4 columns matching Frames 32 & 33).
    let deleted_label = if !record.permanently_deleted.is_empty() {
        "Deleted"
    } else {
        "Recycled"
    };
    let deleted_count = record.trashed.len() + record.permanently_deleted.len();
    let has_split_counts = record.created_files_count > 0
        || record.updated_files_count > 0
        || record.copied_files.is_empty();
    let (c1_label, c1_val, c2_label, c2_val) = if has_split_counts {
        let created_total = record.created_files_count + record.created_dirs.len();
        (
            "Created",
            format!(
                "{created_total} {}",
                if created_total == 1 { "file" } else { "files" }
            ),
            "Updated",
            format!(
                "{} {}",
                record.updated_files_count,
                if record.updated_files_count == 1 {
                    "file"
                } else {
                    "files"
                }
            ),
        )
    } else {
        (
            "Copied",
            format!("{} files", record.copied_files.len()),
            "Folders",
            format!("{}", record.created_dirs.len()),
        )
    };
    let stats = [
        (c1_label, c1_val),
        (c2_label, c2_val),
        (
            deleted_label,
            format!(
                "{deleted_count} {}",
                if deleted_count == 1 { "file" } else { "files" }
            ),
        ),
        ("Transferred", review::bytes(record.bytes_copied)),
    ];
    egui::Frame::new()
        .fill(color(ui, 0xf3f7fc, 0x162436))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            let col_w = (ui.available_width() / 4.0).max(70.0);
            ui.horizontal(|ui| {
                for (label, value) in &stats {
                    ui.allocate_ui_with_layout(
                        vec2(col_w, 36.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.weak(*label);
                            ui.strong(value);
                        },
                    );
                }
            });
        });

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

fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} sec")
    } else {
        format!("{} min {:02} sec", secs / 60, secs % 60)
    }
}
