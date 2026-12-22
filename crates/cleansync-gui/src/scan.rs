//! Background scan lifetime and indexes for the virtualized desktop table.
use super::*;
use cleansync_api::{
    CancellationToken, EntryKind, ErrorCode, Exclusion, FolderPair, Profile, RunRequest, ScanEntry,
    ScanOutcome, ScanProgress, ScanReport, SyncError,
};
use sample::{Tab, Totals};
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
                comparison: Default::default(),
                filters: self.filters.clone(),
                safety: Default::default(),
                performance: Default::default(),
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

pub(super) struct Job {
    token: CancellationToken,
    worker: Option<JoinHandle<Result<ScanView, SyncError>>>,
    progress: Arc<Mutex<ScanProgress>>,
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
        if self.preview.included() == 0 || self.dialog.is_some() {
            return;
        }
        let Ok(state) = &self.state else { return };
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
        let base = state.root.clone();
        let options = state.settings.filter_options(None);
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
                let result = request
                    .scan(&base, &options, &token, |p| {
                        *progress.lock().unwrap() = p;
                        ctx.request_repaint();
                    })
                    .and_then(|report| ScanView::new(report, &token));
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
            return;
        }
        match result {
            Err(error) => {
                self.preview.reset_exclusions();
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
                    self.dialog = Some(Dialog::Message("Incomplete scan".into(), message));
                }
                self.preview.tab = Tab::All;
                self.preview.scan = Some(view);
                self.preview.ready = true;
            }
        }
    }
}

impl Job {
    pub fn body(&self, ui: &mut Ui, preview: &Preview) {
        let progress = *self.progress.lock().unwrap();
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
                .animate(!self.token.is_paused() && !self.token.is_cancelled()),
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

// Build indexes on the worker. Only visible rows need display strings.
#[derive(Clone, Copy)]
pub(super) enum Index {
    Group(usize, usize),
    Entry(usize, usize),
    Root(usize),
}

pub(super) struct ScanView {
    pub report: ScanReport,
    pub totals: Totals,
    all: Vec<Index>,
    ignored: Vec<Index>,
}

pub(super) fn exclusion(row: &ScanEntry) -> Option<&Exclusion> {
    [&row.left, &row.right].into_iter().find_map(|s| match s {
        ScanOutcome::Excluded { exclusion } => Some(exclusion),
        _ => None,
    })
}

impl ScanView {
    fn new(report: ScanReport, token: &CancellationToken) -> Result<Self, SyncError> {
        let mut all = Vec::new();
        let mut ignored = Vec::new();
        let mut totals = Totals::default();
        for (i, pair) in report.pairs().iter().enumerate() {
            let grouped = report.pairs().len() > 1;
            let (a, b) = (all.len(), ignored.len());
            if grouped {
                all.push(Index::Group(i, 0));
                ignored.push(Index::Group(i, 0));
            }
            let before = totals;
            if pair.root_exclusion.is_some() {
                ignored.push(Index::Root(i));
                totals.ignored += 1;
            }
            for (j, entry) in pair.entries.iter().enumerate() {
                token.check()?;
                if exclusion(entry).is_some() {
                    totals.ignored += 1;
                    ignored.push(Index::Entry(i, j));
                } else {
                    if [&entry.left, &entry.right].iter().any(|side| {
                        matches!(side,
                        ScanOutcome::Present{state} if state.kind==EntryKind::File)
                    }) {
                        totals.observed += 1;
                    }
                    all.push(Index::Entry(i, j));
                }
            }
            if grouped {
                all[a] = Index::Group(i, totals.observed - before.observed);
                if ignored.len() == b + 1 {
                    ignored.pop();
                } else {
                    ignored[b] = Index::Group(i, totals.ignored - before.ignored);
                }
            }
        }
        Ok(Self {
            report,
            totals,
            all,
            ignored,
        })
    }

    pub fn rows(&self, tab: Tab) -> &[Index] {
        match tab {
            Tab::All => &self.all,
            Tab::Ignored => &self.ignored,
            _ => &[],
        }
    }

    pub fn errors(&self) -> Option<String> {
        let mut errors = self.report.pairs().iter().flat_map(|p| &p.errors);
        let first = errors.next()?;
        let mut lines = vec![first.message.to_owned()];
        lines.extend(errors.by_ref().take(9).map(|e| e.message.clone()));
        let remaining = errors.count();
        if remaining > 0 {
            lines.push(format!("And {remaining} more errors."));
        }
        Some(format!(
            "Some paths could not be scanned. Synchronization is blocked.\n\n{}",
            lines.join("\n")
        ))
    }
}

pub(super) struct Explanation {
    pub path: String,
    pub rule: String,
    pub origin: String,
    pub source: String,
    pub destination: String,
}

impl Explanation {
    pub fn new(pair: &FolderPair, path: String, reason: &Exclusion) -> Self {
        let (rule, origin) = match reason {
            Exclusion::Rule {
                pattern,
                source,
                line,
            } => {
                let origin = match source.to_str() {
                    Some("filters.exclude") => format!("Extra exclusions · line {line}"),
                    Some("filters.include") => format!("Include patterns · line {line}"),
                    _ => format!("{}:{line}", source.display()),
                };
                (pattern.clone(), origin)
            }
            Exclusion::GitMetadata => (".git".into(), "Git metadata protection".into()),
            Exclusion::Link => ("Link or junction".into(), "Link protection".into()),
            Exclusion::NotIncluded => ("No matching include".into(), "Include patterns".into()),
        };
        Self {
            path,
            rule,
            origin,
            source: pair.left.display().to_string(),
            destination: pair.right.display().to_string(),
        }
    }

    pub fn show(&self, ui: &mut Ui) {
        ui.strong(&self.path);
        for (name, value) in [
            ("Matching pattern", &self.rule),
            ("Rule source", &self.origin),
            ("Source", &self.source),
            ("Destination", &self.destination),
        ] {
            ui.separator();
            ui.weak(name);
            ui.label(value);
        }
        ui.separator();
        ui.colored_label(accent(ui), "Protected on both sides");
    }
}
