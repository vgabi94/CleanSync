//! Background scan lifetime and indexes for the virtualized desktop table.
use super::*;
use cleansync_api::{
    BypassScope, CancellationToken, CompareProgress, ErrorCode, Exclusion, FileBypass, FolderPair,
    Profile, RunRequest, ScanEntry, ScanOutcome, ScanProgress, Side, SyncError, SyncMode,
    canonical_rule_source,
};
use review::ScanView;
use sample::Tab;
use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

impl Preview {
    fn request(&self, name: String) -> RunRequest {
        RunRequest {
            profile: Profile {
                name,
                folders: self
                    .pairs
                    .iter()
                    .map(|p| FolderPair {
                        id: p.id,
                        left: p.source.clone().into(),
                        right: p.destination.clone().into(),
                    })
                    .collect(),
                mode: self.mode,
                comparison: self.comparison,
                filters: self.filters.clone(),
                safety: self.safety.clone(),
                performance: Default::default(),
                custom_rules: (self.mode == cleansync_api::SyncMode::Custom)
                    .then_some(self.custom_rules),
            },
            excluded_pairs: self
                .pairs
                .iter()
                .filter(|p| p.excluded)
                .map(|p| p.id)
                .collect(),
        }
    }
}

#[derive(Default)]
struct Progress {
    scan: ScanProgress,
    compare: Option<CompareProgress>,
}

pub(super) struct Job {
    token: CancellationToken,
    worker: Option<JoinHandle<Result<ScanView, SyncError>>>,
    progress: Arc<Mutex<Progress>>,
    started: Instant,
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.token.cancel();
        }
    }
}

impl Desktop {
    pub(super) fn start_scan(&mut self, ctx: &egui::Context, token: CancellationToken) {
        self.start_scan_internal(ctx, token, false);
    }

    pub(super) fn start_scan_with_bypasses(
        &mut self,
        ctx: &egui::Context,
        token: CancellationToken,
    ) {
        self.start_scan_internal(ctx, token, true);
    }

    fn start_scan_internal(
        &mut self,
        ctx: &egui::Context,
        token: CancellationToken,
        keep_temp_bypasses: bool,
    ) {
        if self.preview.included() == 0 || self.dialog.is_some() {
            return;
        }
        let Ok(state) = &self.state else { return };
        if !keep_temp_bypasses {
            self.preview.clear_temp_bypasses();
        }
        for (i, pair) in self.preview.pairs.iter().enumerate() {
            if !pair.excluded
                && (pair.source.trim().is_empty() || pair.destination.trim().is_empty())
            {
                self.dialog = Some(Dialog::Message(
                    "Choose folders".into(),
                    format!(
                        "Choose a source and destination for pair {} or exclude it for this run.",
                        i + 1
                    ),
                ));
                return;
            }
        }
        let request = self
            .preview
            .request(self.profiles[self.selected].name.clone());
        let numbers = self
            .preview
            .pairs
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (!p.excluded).then_some(i + 1))
            .collect();
        let base = state.root.clone();
        let mut options = state.settings.filter_options(None);
        options.bypasses = self.preview.temp_bypasses.clone();
        self.preview.invalidate();
        self.table.reset_scroll();
        let mut job = Job {
            token,
            progress: Default::default(),
            worker: None,
            started: Instant::now(),
        };
        let token = job.token.clone();
        let progress = job.progress.clone();
        let ctx = ctx.clone();
        let worker = thread::Builder::new()
            .name("desktop-scan".into())
            .spawn(move || {
                let baselines = if request.profile.mode == cleansync_api::SyncMode::TwoWay {
                    cleansync_api::BaselineStore::open(&base)
                        .and_then(|s| s.load_for_profile(&request.profile))
                        .unwrap_or_default()
                } else {
                    std::collections::HashMap::new()
                };
                let result = request
                    .scan(&base, &options, &token, |p| {
                        progress.lock().unwrap().scan = p;
                        ctx.request_repaint();
                    })
                    .and_then(|report| {
                        report.compare(Default::default(), &token, |p| {
                            progress.lock().unwrap().compare = Some(p);
                            ctx.request_repaint();
                        })
                    })
                    .and_then(|report| ScanView::new(report, numbers, baselines, &token));
                ctx.request_repaint();
                result
            });
        self.dialog = Some(match worker {
            Ok(worker) => {
                job.worker = Some(worker);
                Dialog::Scanning(job)
            }
            Err(error) => Dialog::Message("Cannot start scan".into(), error.to_string()),
        });
    }

    pub(super) fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Scanning(job)) = &mut self.dialog else {
            return;
        };
        if !job.worker.as_ref().unwrap().is_finished() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let result = job.worker.take().unwrap().join().unwrap_or_else(|_| {
            Err(SyncError::new(
                ErrorCode::Unexpected,
                "The scan worker stopped unexpectedly.",
            ))
        });
        let cancelled = job.token.is_cancelled();
        self.dialog = None;
        if cancelled {
            self.preview.reset_exclusions();
            self.preview.clear_temp_bypasses();
            return;
        }
        match result {
            Err(error) => {
                self.preview.reset_exclusions();
                self.preview.clear_temp_bypasses();
                let mut message = error.message;
                if let Some(at) = error.location
                    && let Some(index) = self.preview.pairs.iter().position(|p| p.id == at.pair_id)
                {
                    message = format!("Pair {} · {message}", index + 1);
                }
                self.dialog = Some(Dialog::Message("Scan failed".into(), message));
            }
            Ok(view) => {
                if let Some(message) = view.errors() {
                    self.dialog = Some(Dialog::Message(
                        "Incomplete comparison".into(),
                        message.into(),
                    ));
                }
                self.preview.tab = Tab::Changes;
                self.preview.scan = Some(view);
                self.preview.ready = true;
            }
        }
    }
}

impl Job {
    pub fn body(&self, ui: &mut Ui, preview: &Preview) {
        let progress = self.progress.lock().unwrap();
        if let Some(p) = progress.compare {
            ui.label(if p.rows_completed == p.total_rows {
                "Preparing results…"
            } else {
                "Comparing files…"
            });
            ui.add(
                egui::ProgressBar::new(p.rows_completed as f32 / p.total_rows.max(1) as f32)
                    .desired_height(6.),
            );
            ui.label(format!(
                "{} of {} paths compared",
                p.rows_completed, p.total_rows
            ));
            ui.label(format!(
                "{} read · {} s elapsed",
                review::bytes(p.bytes_read),
                self.started.elapsed().as_secs()
            ));
            return;
        }
        let progress = progress.scan;
        let pairs = preview.included();
        let active = preview
            .pairs
            .iter()
            .filter(|p| !p.excluded)
            .enumerate()
            .find(|(_, p)| Some(p.id) == progress.pair_id);
        let finished = progress.pairs_finished;
        if let Some((i, pair)) = active {
            ui.add(egui::Label::new(&pair.source).truncate())
                .on_hover_text(&pair.source);
            ui.label(format!("Pair {} of {pairs} · {finished} completed", i + 1));
        } else {
            ui.label("Checking folders…");
            ui.label(format!(
                "{pairs} {} included",
                if pairs == 1 { "pair" } else { "pairs" }
            ));
        }
        ui.add(
            egui::ProgressBar::new(finished as f32 / pairs as f32)
                .desired_height(6.)
                .corner_radius(3.),
        );
        ui.add_space(6.);
        for (name, value) in [
            ("Entries scanned", progress.entries_seen.to_string()),
            ("Ignored roots", progress.pruned_directories.to_string()),
            ("Ignored files", progress.ignored_files.to_string()),
            ("Elapsed", format!("{} s", self.started.elapsed().as_secs())),
        ] {
            ui.horizontal(|ui| {
                ui.label(name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.strong(value)
                });
            });
            ui.separator();
        }
    }

    pub fn buttons(&self, ui: &mut Ui) {
        if self.token.is_cancelled() {
            ui.label("Cancelling…");
        } else {
            let paused = self.token.is_paused();
            if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
                self.token.set_paused(!paused);
            }
            if ui.button("Cancel").clicked() {
                self.cancel();
            }
        }
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }
}

pub(super) fn exclusion(row: &ScanEntry) -> Option<&Exclusion> {
    [&row.left, &row.right].into_iter().find_map(|s| match s {
        ScanOutcome::Excluded { exclusion } => Some(exclusion),
        _ => None,
    })
}

pub(super) struct Explanation {
    pub pair_label: String,
    pub path: String,
    pub is_dir: bool,
    pub rule: String,
    pub origin: String,
    pub bypass: Option<FileBypass>,
    pub save_in_profile: bool,
    pub profile_name: String,
    pub needs_profile_name: bool,
    pub error: Option<String>,
}

pub(super) fn pair_display_name(pair: &FolderPair, pair_number: usize) -> String {
    pair.left
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Pair {pair_number}"))
}

pub(super) fn eligible_file_bypass(
    pair: &FolderPair,
    entry: &ScanEntry,
    _is_dir: bool,
    mode: SyncMode,
    reason: &Exclusion,
) -> Option<FileBypass> {
    let Exclusion::Rule {
        pattern, source, ..
    } = reason
    else {
        return None;
    };
    if source == std::path::Path::new("filters.include") {
        return None;
    }
    let side = if matches!(mode, SyncMode::TwoWay | SyncMode::Custom)
        && source.starts_with(&pair.right)
        && !source.starts_with(&pair.left)
    {
        Side::Right
    } else {
        Side::Left
    };
    // A bypass requires the entry to exist on the rule's side (never authorize
    // Mirror deletion of a protected destination counterpart when source is missing).
    let present_on_rule_side = match side {
        Side::Left => matches!(entry.left, ScanOutcome::Excluded { .. }),
        Side::Right => matches!(entry.right, ScanOutcome::Excluded { .. }),
    };
    if !present_on_rule_side {
        return None;
    }
    let side_root = match side {
        Side::Left => &pair.left,
        Side::Right => &pair.right,
    };
    let rule_source = canonical_rule_source(side_root, source);
    let candidate = FileBypass {
        pair_id: pair.id,
        path: entry.key.relative_path.clone(),
        rule_source,
        side,
        pattern: pattern.clone(),
        scope: BypassScope::Path,
    };
    candidate.validate().ok()?;
    Some(candidate)
}

impl Explanation {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pair: &FolderPair,
        pair_number: usize,
        path: String,
        is_dir: bool,
        reason: &Exclusion,
        bypass: Option<FileBypass>,
        profile_name: String,
        needs_profile_name: bool,
    ) -> Self {
        let (rule, origin) = match reason {
            Exclusion::Rule {
                pattern,
                source,
                line,
            } => {
                let origin = match source.to_str() {
                    Some("filters.exclude") => format!("Extra exclusions · line {line}"),
                    Some("filters.include") => format!("Include patterns · line {line}"),
                    _ => {
                        let rel_left = canonical_rule_source(&pair.left, source);
                        let rel = if rel_left != source.to_string_lossy().replace('\\', "/") {
                            rel_left
                        } else {
                            canonical_rule_source(&pair.right, source)
                        };
                        format!("{rel}:{line}")
                    }
                };
                (pattern.clone(), origin)
            }
            Exclusion::GitMetadata => (".git".into(), "Git metadata protection".into()),
            Exclusion::Link => ("Link or junction".into(), "Link protection".into()),
            Exclusion::NotIncluded => ("No matching include".into(), "Include patterns".into()),
        };
        Self {
            pair_label: pair_display_name(pair, pair_number),
            path,
            is_dir,
            rule,
            origin,
            bypass,
            save_in_profile: false,
            profile_name,
            needs_profile_name,
            error: None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let shown_path = if self.is_dir && !self.path.ends_with('/') {
            format!("{}/", self.path)
        } else {
            self.path.clone()
        };
        ui.strong(&shown_path);
        ui.add_space(4.);
        if let Some(bypass) = &mut self.bypass {
            for (name, value) in [
                ("Folder pair", self.pair_label.as_str()),
                ("Matching pattern", self.rule.as_str()),
                ("Rule file", self.origin.as_str()),
            ] {
                ui.horizontal(|ui| {
                    ui.weak(name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(value).truncate())
                            .on_hover_text(value);
                    });
                });
                ui.separator();
            }
            let leaf_name = self.path.rsplit('/').next().unwrap_or(&self.path);
            let path_label = if self.is_dir {
                format!("This folder and its contents ({shown_path})")
            } else {
                format!("This file only ({leaf_name})")
            };
            let path_hint = if self.is_dir {
                "Other ignore rules inside this folder still apply."
            } else {
                "Other matching files stay ignored."
            };
            ui.add_space(2.);
            ui.strong("Bypass scope");
            ui.radio_value(&mut bypass.scope, BypassScope::Path, path_label)
                .on_hover_text(path_hint);
            ui.radio_value(
                &mut bypass.scope,
                BypassScope::Rule,
                format!("All paths matching {} in this pair", self.rule),
            )
            .on_hover_text(format!(
                "Skips {} from {} for every matching file and folder in {}.",
                self.rule, self.origin, self.pair_label
            ));
            ui.weak(match bypass.scope {
                BypassScope::Path => path_hint,
                BypassScope::Rule => {
                    "Skips this rule for every matching file and folder in this pair."
                }
            });
            ui.add_space(4.);
            if ui
                .checkbox(
                    &mut self.save_in_profile,
                    "Save bypass in this profile's filters",
                )
                .changed()
            {
                self.error = None;
            }
            if self.save_in_profile && self.needs_profile_name {
                ui.add_space(4.);
                ui.weak("Name this profile to save the bypass:");
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.profile_name)
                        .hint_text("Profile name")
                        .desired_width(f32::INFINITY),
                );
                ui.ctx()
                    .accesskit_node_builder(edit.id, |n| n.set_label("Profile name for bypass"));
                if edit.changed() {
                    self.error = None;
                }
            }
            if let Some(err) = &self.error {
                ui.add_space(4.);
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
        } else {
            for (name, value) in [
                ("Matching pattern", self.rule.as_str()),
                ("Rule file", self.origin.as_str()),
                ("Destination", "Protected"),
            ] {
                ui.horizontal(|ui| {
                    ui.weak(name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(value).truncate())
                            .on_hover_text(value);
                    });
                });
                ui.separator();
            }
            ui.add_space(4.);
            ui.weak("This protection cannot be bypassed.");
        }
    }
}
