//! Transfer monitor (frames 09, 31 and 35–40). It only draws the latest snapshot.

use cleansync_api::{
    ActivityItem, OperationKind, StageProgress, StageStatus, TransferSnapshot, TransferStage,
};
use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Layout, Pos2, Rect, RichText, ScrollArea, Sense,
    Shape, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

use super::{
    transfer::{TransferJob, format_count, format_duration},
    *,
};

const CARD: egui::Vec2 = vec2(1060., 526.);
const FOOTER: f32 = 68.;
const BODY: f32 = CARD.y - FOOTER;
/// Narrower windows put activity below progress instead of beside it.
const MIN_TWO_PANES: f32 = 700.;
const STACKED_ACTIVITY: f32 = 320.;
const ROW: f32 = 35.;

const BIN: &str = if cfg!(target_os = "windows") {
    "Recycle Bin"
} else {
    "Trash"
};

impl TransferJob {
    pub fn is_finalizing(&self) -> bool {
        self.snapshot.lock().unwrap().stage == TransferStage::Finalizing
    }

    pub fn show_modal(&self, ui: &mut Ui) {
        let snap = self.snapshot.lock().unwrap().clone();
        if snap.items_total == 0 {
            // Nothing to monitor. The report follows as soon as it is saved.
            ui.set_width(240.);
            ui.add_space(16.);
            ui.vertical_centered(|ui| ui.label("Nothing to synchronize."));
            ui.add_space(16.);
            return;
        }
        let area = ui.ctx().content_rect().size() - vec2(32., 32.);
        let size = area.min(CARD).max(vec2(320., 240.));
        let (card, _) = ui.allocate_exact_size(size, Sense::hover());
        let stacked = size.x < MIN_TWO_PANES;
        let compact = size.x < 900.;
        let split = if stacked {
            card.right()
        } else if compact {
            card.left() + (size.x - 288.).max(size.x * 0.6)
        } else {
            card.left() + size.x * 660. / CARD.x
        };
        let footer = card.bottom() - FOOTER;
        let (pad, right_pad) = if compact { (18., 16.) } else { (26., 24.) };
        let view = View {
            job: self,
            snap: &snap,
            compact,
            border: Stroke::new(1., color(ui, 0xdce4ef, 0x263850)),
        };

        let body = Rect::from_min_max(card.min, pos2(card.right(), footer));
        let mut body_ui = child(ui, body);
        ScrollArea::vertical()
            .id_salt("transfer_body")
            .auto_shrink([false, false])
            .show(&mut body_ui, |ui| {
                let height = if stacked {
                    BODY + STACKED_ACTIVITY
                } else {
                    BODY
                };
                let (r, _) = ui.allocate_exact_size(vec2(size.x, height), Sense::hover());
                view.progress(
                    ui,
                    Rect::from_min_max(
                        pos2(r.left() + pad, r.top()),
                        pos2(split - pad, r.top() + BODY),
                    ),
                );
                let activity = if stacked {
                    ui.painter().hline(r.x_range(), r.top() + BODY, view.border);
                    Rect::from_min_max(
                        pos2(r.left() + pad, r.top() + BODY),
                        pos2(r.right() - pad, r.bottom()),
                    )
                } else {
                    Rect::from_min_max(
                        pos2(split + right_pad, r.top()),
                        pos2(r.right() - right_pad, r.bottom()),
                    )
                };
                view.activity(ui, activity);
            });

        ui.painter().hline(card.x_range(), footer, view.border);
        if !stacked {
            ui.painter().vline(split, card.y_range(), view.border);
        }
        let left_end = if stacked { split - 220. } else { split - pad };
        view.counts(
            ui,
            Rect::from_min_max(
                pos2(card.left() + pad, footer),
                pos2(left_end, card.bottom()),
            ),
            stacked,
        );
        let right_start = if stacked { left_end } else { split + right_pad };
        view.controls(
            ui,
            Rect::from_min_max(
                pos2(right_start, footer),
                pos2(card.right() - right_pad, card.bottom()),
            ),
        );
    }
}

fn green(ui: &Ui) -> Color32 {
    color(ui, 0x00845d, 0x68e4b7)
}

/// One line of text. Long values are shortened but stay readable to screen
/// readers and on hover.
fn text(ui: &mut Ui, r: Rect, value: &str, font: FontId, tone: Color32, align: Align) {
    let layout = match align {
        Align::Max => Layout::right_to_left(Align::Center),
        _ => Layout::left_to_right(Align::Center),
    };
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(layout));
    ui.add(
        egui::Label::new(RichText::new(value).font(font).color(tone))
            .truncate()
            .selectable(false),
    );
}

/// A row of the given height centered on `y`.
fn line(r: Rect, y: f32, height: f32) -> Rect {
    Rect::from_min_max(
        pos2(r.left(), r.top() + y - height / 2.),
        pos2(r.right(), r.top() + y + height / 2.),
    )
}

fn bar(ui: &Ui, r: Rect, fraction: f32, fill: Color32) {
    let radius = r.height() / 2.;
    ui.painter()
        .rect_filled(r, radius, color(ui, 0xe7eef6, 0x24364e));
    let width = r.width() * fraction.clamp(0., 1.);
    if width > 0.5 {
        let filled = Rect::from_min_size(r.min, vec2(width.max(r.height()), r.height()));
        ui.painter().rect_filled(filled, radius, fill);
    }
}

fn fraction(part: u64, total: u64) -> f32 {
    if total == 0 {
        1.
    } else {
        (part as f64 / total as f64) as f32
    }
}

fn check(ui: &Ui, center: Pos2, tone: Color32) {
    let paint = ui.painter();
    paint.circle_filled(center, 7., tone);
    paint.add(Shape::line(
        [(-3.2, 0.2), (-0.9, 2.5), (3.4, -2.2)]
            .map(|(x, y)| center + vec2(x, y))
            .to_vec(),
        Stroke::new(1.7, ui.visuals().window_fill),
    ));
}

fn current_dot(ui: &Ui, center: Pos2, tone: Color32) {
    ui.painter().circle_filled(center, 7., tone);
    ui.painter()
        .circle_filled(center, 2.7, ui.visuals().window_fill);
}

fn rate(value: f64, unit: &str) -> String {
    if value >= 10. || value.fract() == 0. {
        format!("{} {unit}/s", format_count(value.round() as u64))
    } else {
        format!("{value:.1} {unit}/s")
    }
}

struct View<'a> {
    job: &'a TransferJob,
    snap: &'a TransferSnapshot,
    compact: bool,
    border: Stroke,
}

impl View<'_> {
    /// Every entry succeeded or was skipped, and the run is saved.
    fn clean(&self) -> bool {
        self.snap.completed && self.snap.error_count == 0
    }

    fn tone(&self, ui: &Ui) -> Color32 {
        if self.clean() {
            green(ui)
        } else if self.snap.paused {
            ui.visuals().warn_fg_color
        } else {
            accent(ui)
        }
    }

    fn stage(&self, stage: TransferStage) -> Option<&StageProgress> {
        self.snap.stages.iter().find(|s| s.stage == stage)
    }

    fn progress(&self, ui: &mut Ui, r: Rect) {
        let snap = self.snap;
        let tone = self.tone(ui);
        let size = if self.compact { 19. } else { 22. };
        let head = line(r, 37., 32.);
        text(
            ui,
            head,
            &format!("{}%", snap.percent),
            theme::bold(size + 4.),
            tone,
            Align::Max,
        );
        let title = if self.clean() {
            format!("{} synchronized", self.job.profile_name)
        } else {
            format!("Synchronizing {}", self.job.profile_name)
        };
        let title_area = head.with_max_x(head.right() - 74.);
        text(
            ui,
            title_area,
            &title,
            theme::bold(size),
            ink(ui),
            Align::Min,
        );
        self.stages(ui, line(r, 67., 20.));
        let overall = if snap.completed {
            1.
        } else {
            fraction(snap.entries_processed, snap.items_total).min(0.99)
        };
        bar(ui, line(r, 93., 8.), overall, tone);
        let counts = line(r, 116., 20.);
        text(
            ui,
            counts.with_max_x(counts.center().x),
            &format!(
                "{} of {} entries",
                format_count(snap.entries_processed),
                format_count(snap.items_total)
            ),
            theme::bold(13.5),
            ink(ui),
            Align::Min,
        );
        if self.stage(TransferStage::Copying).is_some() {
            let copied = if snap.stage == TransferStage::Copying {
                format!(
                    "{} of {} copied",
                    review::bytes(snap.bytes_completed),
                    review::bytes(snap.bytes_total)
                )
            } else {
                format!("{} copied", review::bytes(snap.bytes_completed))
            };
            text(
                ui,
                counts.with_min_x(counts.center().x),
                &copied,
                FontId::proportional(13.5),
                muted(ui),
                Align::Max,
            );
        }
        if snap.stage == TransferStage::Finalizing {
            self.summary(ui, r);
            return;
        }
        self.metrics(ui, line(r, 170., 44.));
        self.chart(
            ui,
            Rect::from_min_max(
                pos2(r.left(), r.top() + 205.),
                pos2(r.right(), r.top() + 356.),
            ),
        );
        ui.painter().hline(r.x_range(), r.top() + 368., self.border);
        let work = Rect::from_min_max(pos2(r.left(), r.top() + 369.), r.max);
        if snap.stage == TransferStage::Deleting {
            self.deletion(ui, work);
        } else {
            self.copies(ui, work);
        }
    }

    fn stages(&self, ui: &mut Ui, r: Rect) {
        let mut x = r.left();
        for (index, stage) in self.snap.stages.iter().enumerate() {
            if index > 0 {
                let link = if self.compact { 27. } else { 26. };
                ui.painter().hline(x..=x + link, r.center().y, self.border);
                x += link + 11.;
            }
            let center = pos2(x + 7., r.center().y);
            let (tone, font, state) = match stage.status {
                StageStatus::Finished => (green(ui), theme::bold(13.5), "finished"),
                StageStatus::Current => {
                    let state = if self.snap.paused {
                        "paused"
                    } else {
                        "in progress"
                    };
                    (self.tone(ui), theme::bold(13.5), state)
                }
                StageStatus::Pending => (muted(ui), FontId::proportional(13.5), "pending"),
                StageStatus::Stopped => (muted(ui), FontId::proportional(13.5), "stopped"),
            };
            match stage.status {
                StageStatus::Finished => check(ui, center, tone),
                StageStatus::Current if self.snap.paused => {
                    ui.painter().circle_filled(center, 7., tone);
                    for dx in [-2., 2.] {
                        ui.painter().vline(
                            center.x + dx,
                            center.y - 2.8..=center.y + 2.8,
                            Stroke::new(1.7, ui.visuals().window_fill),
                        );
                    }
                }
                StageStatus::Current => current_dot(ui, center, tone),
                StageStatus::Pending | StageStatus::Stopped => {
                    ui.painter()
                        .circle_stroke(center, 6.3, Stroke::new(1.4, tone));
                }
            }
            let name = match stage.stage {
                TransferStage::Copying => "Copying",
                TransferStage::Deleting => "Deleting",
                TransferStage::Finalizing => "Finalizing",
            };
            let end = ui
                .painter()
                .text(
                    pos2(x + 20., center.y),
                    Align2::LEFT_CENTER,
                    name,
                    font,
                    tone,
                )
                .right();
            let area = Rect::from_min_max(pos2(x, r.top()), pos2(end, r.bottom()));
            ui.allocate_rect(area, Sense::hover()).widget_info(|| {
                WidgetInfo::labeled(egui::Role::Label, true, format!("{name}, {state}"))
            });
            x = end + 8.;
        }
    }

    fn metrics(&self, ui: &mut Ui, r: Rect) {
        let snap = self.snap;
        let paused = snap.paused;
        let hold = |value: String| if paused { "Paused".to_owned() } else { value };
        let eta = if paused {
            "On hold".into()
        } else if self.job.token.is_cancelled() {
            "—".into()
        } else {
            snap.stage_eta_seconds.map_or_else(
                || "Estimating".into(),
                |s| format!("~{}", format_duration(s)),
            )
        };
        let first_tone = self.tone(ui);
        let [first, second, third] = if snap.stage == TransferStage::Deleting {
            let totals = &snap.totals;
            let permanent = snap
                .current
                .as_ref()
                .is_some_and(|c| c.kind == OperationKind::DeletingPermanently);
            let label = match (totals.recycled, totals.permanently_deleted) {
                (1.., 1..) => "Removed",
                (0, 1..) => "Deleted",
                (0, 0) if permanent => "Deleted",
                _ => "Recycled",
            };
            [
                ("Deletion rate", hold(rate(snap.entries_per_sec, "entries"))),
                (
                    label,
                    format_count(totals.recycled + totals.permanently_deleted),
                ),
                ("Deletion ETA", eta),
            ]
        } else {
            [
                (
                    "Transfer speed",
                    hold(format!("{}/s", review::bytes(snap.current_bytes_per_sec))),
                ),
                ("File rate", hold(rate(snap.files_per_sec, "files"))),
                ("Copy ETA", eta),
            ]
        };
        let elapsed = format_duration(snap.elapsed_active_ms / 1000);
        let starts: [f32; 4] = if self.compact {
            [0., 0.272, 0.475, 0.728]
        } else {
            [0., 0.229, 0.483, 0.739]
        };
        for (index, (label, value)) in [first, second, third, ("Elapsed time", elapsed)]
            .into_iter()
            .enumerate()
        {
            let gap = if self.compact { 9. } else { 18. };
            let mut x = r.left() + starts[index] * r.width();
            if index > 0 {
                ui.painter().vline(x, r.y_range(), self.border);
                x += gap;
            }
            let end = starts
                .get(index + 1)
                .map_or(r.right(), |s| r.left() + s * r.width() - 4.);
            let column = Rect::from_min_max(pos2(x, r.top()), pos2(end, r.bottom()));
            text(
                ui,
                line(column, 6., 16.),
                label,
                FontId::proportional(12.5),
                muted(ui),
                Align::Min,
            );
            let mut size = if self.compact { 15. } else { 19. };
            // Binary units run long, so shrink a little before cutting anything.
            while size > 12. && fit(ui, &value, &theme::bold(size), column.width()) != value {
                size -= 1.;
            }
            text(
                ui,
                line(column, 31., 26.),
                &value,
                theme::bold(size),
                if index == 0 { first_tone } else { ink(ui) },
                Align::Min,
            );
        }
    }

    fn chart(&self, ui: &mut Ui, r: Rect) {
        let snap = self.snap;
        let deleting = snap.stage == TransferStage::Deleting;
        let samples = if deleting {
            &snap.entry_samples_60s
        } else {
            &snap.samples_60s
        };
        // The newest second is still filling up and would always look like a dip.
        let samples = match samples.split_last() {
            Some((_, done)) if done.len() > 1 => done,
            _ => samples,
        };
        let peak = samples.iter().copied().max().unwrap_or(0);
        let (unit, suffix) = if deleting {
            (1, "")
        } else if peak >= 3 * 1024 * 1024 {
            (1024 * 1024, "")
        } else {
            (1024, "K")
        };
        let step = nice_step(peak.div_ceil(unit).div_ceil(3).max(1));
        let top = (step * 3 * unit) as f32;
        let axis = if self.compact { 31. } else { 37. };
        let plot = Rect::from_min_max(
            pos2(r.left() + axis, r.top() + 8.),
            pos2(r.right() - 5., r.bottom() - 23.),
        );
        let paint = ui.painter();
        let grid = Stroke::new(1., color(ui, 0xd7e5f4, 0x304057));
        let font = FontId::proportional(12.);
        for i in 0..=3 {
            let y = plot.bottom() - plot.height() * i as f32 / 3.;
            paint.hline(plot.x_range(), y, grid);
            paint.text(
                pos2(plot.left() - 11., y),
                Align2::RIGHT_CENTER,
                format!("{}{}", step * i, if i == 0 { "" } else { suffix }),
                font.clone(),
                muted(ui),
            );
        }
        let gap = plot.width() / (samples.len().max(2) - 1) as f32;
        let points: Vec<_> = samples
            .iter()
            .enumerate()
            .map(|(i, &n)| {
                pos2(
                    plot.left() + i as f32 * gap,
                    plot.bottom() - plot.height() * (n as f32 / top).clamp(0., 1.),
                )
            })
            .collect();
        let fill = color(ui, 0xe2eefe, 0x1c3558);
        let mut mesh = egui::Mesh::default();
        for (i, p) in points.iter().enumerate() {
            mesh.colored_vertex(pos2(p.x, plot.bottom()), fill);
            mesh.colored_vertex(*p, fill);
            if i > 0 {
                let n = i as u32 * 2;
                mesh.add_triangle(n - 2, n - 1, n);
                mesh.add_triangle(n - 1, n, n + 1);
            }
        }
        paint.add(Shape::mesh(mesh));
        if let Some(&last) = points.last() {
            paint.add(Shape::line(points, Stroke::new(2., accent(ui))));
            paint.circle_filled(last, 5., ui.visuals().window_fill);
            paint.circle_filled(last, 3.2, accent(ui));
        }
        let ticks: &[(&str, f32)] = if self.compact {
            &[("60s ago", 0.), ("30s", 0.5), ("Now", 1.)]
        } else {
            &[
                ("60s ago", 0.),
                ("45s", 0.25),
                ("30s", 0.5),
                ("15s", 0.75),
                ("Now", 1.),
            ]
        };
        for &(label, at) in ticks {
            let align = match at {
                0. => Align2::LEFT_BOTTOM,
                1. => Align2::RIGHT_BOTTOM,
                _ => Align2::CENTER_BOTTOM,
            };
            paint.text(
                pos2(plot.left() + plot.width() * at, r.bottom()),
                align,
                label,
                font.clone(),
                muted(ui),
            );
        }
        let latest = samples.last().copied().unwrap_or(0);
        let summary = if deleting {
            format!("Deletion rate chart, latest {latest} entries per second")
        } else {
            format!(
                "Transfer speed chart, latest {} per second",
                review::bytes(latest)
            )
        };
        ui.allocate_rect(r, Sense::hover())
            .widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &summary));
    }

    fn copies(&self, ui: &mut Ui, r: Rect) {
        let snap = self.snap;
        if snap.active_files.is_empty() {
            let Some(current) = &snap.current else {
                return;
            };
            let message = match (current.kind, current.files) {
                (OperationKind::Verifying, _) => "Verifying copied file".into(),
                (OperationKind::Saving, Some(1)) => "Saving 1 file to the drive".into(),
                (OperationKind::Saving, Some(n)) => {
                    format!("Saving {} files to the drive", format_count(n))
                }
                _ => return,
            };
            text(
                ui,
                line(r, 20., 20.),
                &message,
                theme::bold(13.5),
                ink(ui),
                Align::Min,
            );
            if let Some(path) = &current.path {
                text(
                    ui,
                    line(r, 44., 20.),
                    path,
                    FontId::proportional(13.),
                    muted(ui),
                    Align::Min,
                );
            }
            return;
        }
        let mut list = child(ui, r);
        ScrollArea::vertical()
            .id_salt("active_files")
            .auto_shrink([false, false])
            .show(&mut list, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                for file in &snap.active_files {
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover());
                    let label = line(row, 16., 20.);
                    let done = if file.total_bytes == 0 {
                        0.
                    } else {
                        fraction(file.bytes_copied, file.total_bytes)
                    };
                    text(
                        ui,
                        label,
                        &format!("{}%", (done * 100.).round() as u32),
                        theme::bold(13.5),
                        accent(ui),
                        Align::Max,
                    );
                    if let Some(speed) = file.bytes_per_second {
                        text(
                            ui,
                            label
                                .with_max_x(label.right() - 58.)
                                .with_min_x(label.right() - 160.),
                            &format!("{}/s", review::bytes(speed)),
                            FontId::proportional(13.5),
                            muted(ui),
                            Align::Max,
                        );
                    }
                    text(
                        ui,
                        label.with_max_x(label.right() - 166.),
                        &file.key.relative_path.as_path().display().to_string(),
                        theme::bold(13.5),
                        ink(ui),
                        Align::Min,
                    );
                    bar(ui, line(row, 32., 4.), done, color(ui, 0x4a8be8, 0x89baff));
                }
            });
    }

    fn deletion(&self, ui: &mut Ui, r: Rect) {
        let paused = self.snap.paused;
        let (done, total) = self
            .stage(TransferStage::Deleting)
            .map_or((0, 0), |s| (s.entries_processed, s.entries_total));
        Icon::Delete.draw(ui, pos2(r.left() + 9., r.top() + 27.), muted(ui));
        let head = line(r, 21., 20.);
        text(
            ui,
            head.with_min_x(head.right() - 170.),
            &format!("{} of {} entries", format_count(done), format_count(total)),
            theme::bold(13.5),
            accent(ui),
            Align::Max,
        );
        let current = self.snap.current.as_ref();
        let (action, tone) = match current.map(|c| c.kind) {
            _ if paused => ("Paused".into(), ui.visuals().warn_fg_color),
            Some(OperationKind::DeletingPermanently) => ("Deleting permanently".into(), ink(ui)),
            Some(_) => (format!("Moving to {BIN}"), ink(ui)),
            None => ("Preparing deletions".into(), ink(ui)),
        };
        text(
            ui,
            head.with_min_x(r.left() + 29.)
                .with_max_x(head.right() - 176.),
            &action,
            theme::bold(13.5),
            tone,
            Align::Min,
        );
        if let Some(path) = current.and_then(|c| c.path.as_deref()) {
            let mut area = line(r, 45., 20.).with_min_x(r.left() + 29.);
            if paused {
                text(
                    ui,
                    area.with_max_x(area.left() + 56.),
                    "Next up",
                    FontId::proportional(13.5),
                    muted(ui),
                    Align::Min,
                );
                area.min.x += 60.;
            }
            text(
                ui,
                area,
                path,
                FontId::proportional(13.5),
                muted(ui),
                Align::Min,
            );
        }
        bar(ui, line(r, 69., 5.), fraction(done, total), accent(ui));
    }

    fn summary(&self, ui: &mut Ui, r: Rect) {
        let snap = self.snap;
        let head = line(r, 169., 24.);
        text(
            ui,
            head.with_max_x(head.center().x),
            "Sync summary",
            theme::bold(17.),
            ink(ui),
            Align::Min,
        );
        text(
            ui,
            head.with_min_x(head.center().x),
            &format!(
                "Elapsed time   {}",
                format_duration(snap.elapsed_active_ms / 1000)
            ),
            FontId::proportional(13.5),
            muted(ui),
            Align::Max,
        );
        let t = &snap.totals;
        let moved = format!("Moved to {BIN}");
        let rows: Vec<_> = [
            ("Files created", t.files_created),
            ("Files updated", t.files_updated),
            ("Folders created", t.folders_created),
            (moved.as_str(), t.recycled),
            ("Permanently deleted", t.permanently_deleted),
            ("Skipped", snap.skipped_items),
            ("Errors", snap.error_count),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect();
        let height = (144. / rows.len().max(1) as f32).min(48.);
        ui.painter().hline(r.x_range(), r.top() + 194., self.border);
        if rows.is_empty() {
            text(
                ui,
                line(r, 218., 24.),
                "No files were changed.",
                FontId::proportional(15.),
                muted(ui),
                Align::Min,
            );
        }
        for (index, (label, count)) in rows.into_iter().enumerate() {
            let y = 194. + height * (index as f32 + 0.5);
            let row = line(r, y, 24.);
            let icon = pos2(r.left() + 8., row.center().y);
            match label {
                "Errors" => Icon::Error.draw(ui, icon, ink(ui)),
                "Skipped" => Icon::Dash.draw(ui, icon, muted(ui)),
                _ => check(ui, icon, green(ui)),
            }
            text(
                ui,
                row.with_min_x(r.left() + 29.).with_max_x(row.right() - 90.),
                label,
                FontId::proportional(15.),
                ink(ui),
                Align::Min,
            );
            text(
                ui,
                row.with_min_x(row.right() - 88.),
                &format_count(count),
                theme::bold(15.),
                ink(ui),
                Align::Max,
            );
            ui.painter()
                .hline(r.x_range(), r.top() + y + height / 2., self.border);
        }

        let panel = Rect::from_min_max(
            pos2(r.left(), r.top() + 362.),
            pos2(r.right(), r.top() + 436.),
        );
        let clean = self.clean();
        ui.painter().rect_filled(
            panel,
            6,
            if clean {
                color(ui, 0xecf7f3, 0x173a35)
            } else {
                tint(ui)
            },
        );
        let (title, detail) = if snap.completed {
            (
                if clean {
                    "Sync complete"
                } else {
                    "Finished with errors"
                },
                "The sync report is ready.",
            )
        } else {
            let updating = snap
                .current
                .as_ref()
                .is_some_and(|c| c.kind == OperationKind::UpdatingBaseline);
            (
                if updating {
                    "Updating two-way baseline…"
                } else {
                    "Saving sync history…"
                },
                if snap.remaining_items == 0 {
                    "All file operations are complete. Keep CleanSync open."
                } else {
                    "File operations have stopped. Keep CleanSync open."
                },
            )
        };
        let tone = self.tone(ui);
        let marker = pos2(panel.left() + 22., panel.top() + 24.);
        if clean {
            check(ui, marker, tone);
        } else {
            current_dot(ui, marker, tone);
        }
        let inner = panel
            .with_min_x(panel.left() + 40.)
            .with_max_x(panel.right() - 12.);
        text(
            ui,
            line(inner, 24., 22.),
            title,
            theme::bold(15.),
            tone,
            Align::Min,
        );
        text(
            ui,
            line(inner, 49., 20.),
            detail,
            FontId::proportional(13.5),
            ink(ui),
            Align::Min,
        );
    }

    fn activity(&self, ui: &mut Ui, r: Rect) {
        let (action_x, file_x) = if self.compact {
            (68., 142.)
        } else {
            (78., 165.)
        };
        text(
            ui,
            line(r, 36., 28.),
            "Recent activity",
            theme::bold(if self.compact { 17. } else { 18. }),
            ink(ui),
            Align::Min,
        );
        for (x, label) in [(0., "TIME"), (action_x, "ACTION"), (file_x, "FILE")] {
            ui.painter().text(
                pos2(r.left() + x, r.top() + 74.),
                Align2::LEFT_CENTER,
                label,
                theme::bold(11.),
                muted(ui),
            );
        }
        ui.painter().hline(r.x_range(), r.top() + 90., self.border);
        let area = Rect::from_min_max(
            pos2(r.left(), r.top() + 91.),
            pos2(r.right(), r.bottom() - 6.),
        );
        let mut list = child(ui, area);
        ScrollArea::vertical()
            .id_salt("recent_activity")
            .auto_shrink([false, false])
            .show_rows(
                &mut list,
                ROW,
                self.snap.recent_activity.len(),
                |ui, rows| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    for index in rows {
                        self.activity_row(
                            ui,
                            index,
                            &self.snap.recent_activity[index],
                            action_x,
                            file_x,
                        );
                    }
                },
            );
    }

    fn activity_row(
        &self,
        ui: &mut Ui,
        index: usize,
        item: &ActivityItem,
        action_x: f32,
        file_x: f32,
    ) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let red = ui.visuals().error_fg_color;
        let (action, tone) = match item.action.as_str() {
            // An item lost despite asking for the bin is gone as well as an error.
            "Permanently deleted" => ("Deleted", red),
            _ if item.error.is_some() => ("Failed", red),
            "Created" => ("Created", green(ui)),
            "Updated" => ("Updated", accent(ui)),
            "Skipped" => ("Skipped", muted(ui)),
            other => (other, red),
        };
        let spoken = if action == "Failed" {
            action
        } else {
            &item.action
        };
        let full = item.full_path.as_deref().unwrap_or(&item.path);
        let details = match &item.error {
            Some(error) => format!("{full}\n{error}"),
            None => full.to_owned(),
        };
        let cell = Rect::from_min_max(
            pos2(r.left() + file_x - 4., r.top() + 4.),
            pos2(r.right(), r.bottom() - 4.),
        );
        let response = ui
            .push_id(("activity_file", index), |ui| {
                ui.allocate_rect(cell, Sense::focusable_noninteractive())
            })
            .inner;
        response.widget_info(|| {
            WidgetInfo::labeled(
                egui::Role::Label,
                true,
                format!("{spoken} · {}", details.replace('\n', " · ")),
            )
        });
        let focused = response.has_focus();
        if focused || response.hovered() {
            ui.painter().rect_filled(cell, 4., tint(ui));
        }
        if focused {
            ui.painter()
                .rect_stroke(cell, 4., Stroke::new(1.5, accent(ui)), StrokeKind::Inside);
        }
        let font = FontId::proportional(13.);
        let name = item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path);
        let name = fit(ui, name, &font, cell.width() - 6.);
        let time = cleansync_api::format_local_hms(
            item.recorded_at_unix_s
                .unwrap_or_else(cleansync_api::plan_store::now_unix_s),
        );
        for (x, value, font, tone) in [
            (0., time.as_str(), font.clone(), muted(ui)),
            (action_x, action, theme::bold(13.), tone),
            (file_x, name.as_str(), font, ink(ui)),
        ] {
            ui.painter().text(
                pos2(r.left() + x, r.center().y),
                Align2::LEFT_CENTER,
                value,
                font,
                tone,
            );
        }
        ui.painter()
            .hline(r.x_range(), r.bottom() - 0.5, self.border);
        tip(&response, &details);
    }

    fn counts(&self, ui: &mut Ui, r: Rect, stacked: bool) {
        let snap = self.snap;
        let remaining = match snap.remaining_items {
            0 => "All entries processed".into(),
            1 => "1 entry remaining".into(),
            n => format!("{} entries remaining", format_count(n)),
        };
        let font = FontId::proportional(13.);
        let (first, second, align) = if stacked {
            (line(r, 24., 18.), line(r, 44., 18.), Align::Min)
        } else {
            let middle = r.right() - 180.;
            (r.with_max_x(middle), r.with_min_x(middle), Align::Max)
        };
        text(ui, first, &remaining, font.clone(), muted(ui), Align::Min);
        let layout = match align {
            Align::Max => Layout::right_to_left(Align::Center),
            _ => Layout::left_to_right(Align::Center),
        };
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(second).layout(layout));
        ui.spacing_mut().item_spacing.x = 16.;
        let mut parts = [
            (
                format!("{} skipped", format_count(snap.skipped_items)),
                false,
            ),
            (
                format!(
                    "{} error{}",
                    format_count(snap.error_count),
                    if snap.error_count == 1 { "" } else { "s" }
                ),
                snap.error_count > 0,
            ),
        ];
        if align == Align::Max {
            parts.reverse();
        }
        for (value, alarm) in parts {
            let tone = if alarm {
                ui.visuals().error_fg_color
            } else {
                muted(&ui)
            };
            ui.label(RichText::new(value).font(font.clone()).color(tone));
        }
    }

    fn controls(&self, ui: &mut Ui, r: Rect) {
        let token = &self.job.token;
        let status = if self.snap.completed {
            Some("Opening report…")
        } else if self.snap.stage == TransferStage::Finalizing {
            Some("Finalizing sync…")
        } else if token.is_cancelled() {
            Some("Cancelling…")
        } else {
            None
        };
        if let Some(status) = status {
            text(
                ui,
                r,
                status,
                FontId::proportional(13.5),
                muted(ui),
                Align::Max,
            );
            return;
        }
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(Layout::right_to_left(Align::Center)),
        );
        ui.spacing_mut().item_spacing.x = 10.;
        let requested = token.is_paused();
        let (icon, label) = match (requested, self.snap.paused) {
            (true, true) => (Icon::Play, "Resume"),
            (true, false) => (Icon::Pause, "Pausing…"),
            _ => (Icon::Pause, "Pause"),
        };
        let button = Button::new((
            icon.atom(),
            RichText::new(label)
                .font(theme::bold(13.5))
                .color(Color32::WHITE),
        ))
        .fill(Color32::from_rgb(34, 91, 211))
        .stroke(Stroke::NONE)
        .min_size(vec2(97., 36.));
        let response = ui
            .scope(|ui| {
                // The icon takes its color from the widget style.
                let widgets = &mut ui.visuals_mut().widgets;
                for w in [
                    &mut widgets.inactive,
                    &mut widgets.hovered,
                    &mut widgets.active,
                ] {
                    w.fg_stroke.color = Color32::WHITE;
                }
                ui.add(button)
            })
            .inner;
        focus_ring(&ui, &response);
        if response.clicked() {
            token.set_paused(!requested);
        }
        let cancel = Button::new(RichText::new("Cancel").font(theme::bold(13.5)))
            .fill(color(&ui, 0xeff3fa, 0x24364e))
            .stroke(Stroke::NONE)
            .min_size(vec2(86., 36.));
        let response = ui.add(cancel);
        focus_ring(&ui, &response);
        if response.clicked() {
            token.cancel();
        }
    }
}

/// These buttons have no outline, so show keyboard focus explicitly.
fn focus_ring(ui: &Ui, response: &egui::Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.),
            6.,
            Stroke::new(1.5, accent(ui)),
            StrokeKind::Outside,
        );
    }
}

/// The smallest tidy axis step that is at least `min_step`.
fn nice_step(min_step: u64) -> u64 {
    let mut scale = 1;
    loop {
        for step in [10, 15, 20, 25, 30, 40, 50, 60, 80] {
            let step = step * scale;
            if step % 10 == 0 && step / 10 >= min_step {
                return step / 10;
            }
        }
        scale *= 10;
    }
}
