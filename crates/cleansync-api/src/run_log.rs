//! A readable log of every file a synchronization run touched.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

use crate::{
    Action, EntryKey, IssueSeverity, JobState, Plan, RunOutcome, RunRecord, Side, SyncMode,
    format_local_datetime,
};

fn log_path(data_dir: &Path, job_id: &str) -> PathBuf {
    let dir = data_dir.join("logs").join("runs");
    dir.join(format!("{job_id}.log"))
}

/// The log of a finished run, when one was kept.
pub fn run_log_path(data_dir: &Path, job_id: &str) -> Option<PathBuf> {
    crate::history::validate_job_id(job_id).ok()?;
    Some(log_path(data_dir, job_id)).filter(|p| p.is_file())
}

/// Write the log from confirmed results. `stopped` holds the error of a run
/// that ended before its results could be collected.
pub(crate) fn write_run_log(
    data_dir: &Path,
    plan: &Plan,
    record: &RunRecord,
    stopped: Option<&str>,
) -> io::Result<()> {
    let path = log_path(data_dir, &record.job_id);
    let dir = path.parent().expect("log directory");
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    let mut out = BufWriter::new(file.as_file_mut());
    write_log(&mut out, plan, record, stopped)?;
    out.flush()?;
    drop(out);
    file.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// Folders can be typed with either slash on Windows. Show one kind.
fn path_text(path: &Path) -> String {
    let text = one_line(&path.display().to_string());
    if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text
    }
}

/// Keep each entry on its own line. Unix file names can contain line breaks.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fn write_log(
    out: &mut impl Write,
    plan: &Plan,
    record: &RunRecord,
    stopped: Option<&str>,
) -> io::Result<()> {
    let actions: HashMap<&EntryKey, Action> = plan
        .items
        .iter()
        .map(|i| (&i.expected.key, i.action))
        .collect();
    let target = |key: &EntryKey| match actions.get(key) {
        Some(
            Action::Create { target } | Action::Update { target } | Action::Delete { target, .. },
        ) => Some(*target),
        _ => None,
    };
    let path = |key: &EntryKey, side: Option<Side>| {
        let full = record.resolve_path(key, side.or_else(|| target(key)));
        path_text(
            full.as_deref()
                .map_or(key.relative_path.as_path(), Path::new),
        )
    };

    writeln!(out, "CleanSync synchronization log")?;
    writeln!(out)?;
    writeln!(out, "Profile:   {}", one_line(&record.profile_name))?;
    let mode = match record.mode {
        SyncMode::Update => "Update",
        SyncMode::Mirror => "Mirror",
        SyncMode::TwoWay => "Two-way",
        SyncMode::Custom => "Custom",
    };
    writeln!(out, "Mode:      {mode}")?;
    for pair in &record.pair_roots {
        writeln!(
            out,
            "Folders:   {} -> {}",
            path_text(&pair.left),
            path_text(&pair.right)
        )?;
    }
    let time = format_local_datetime(record.started_at_unix_s);
    writeln!(out, "Started:   {time}")?;
    if let Some(end) = record.completed_at_unix_s {
        writeln!(out, "Finished:  {}", format_local_datetime(end))?;
    }
    let result = match (record.state, record.outcome) {
        _ if stopped.is_some() => "Stopped by an error",
        (JobState::Cancelled, _) => "Cancelled",
        (_, RunOutcome::Error) => "Completed with errors",
        (_, RunOutcome::Warning) => "Completed with warnings",
        _ => "Completed",
    };
    writeln!(out, "Result:    {result}")?;
    writeln!(
        out,
        "Totals:    folders created {}, files created {}, files updated {}, recycled {}, permanently deleted {}",
        record.created_dirs.len(),
        record.created_files_count,
        record.updated_files_count,
        record.trashed.len(),
        record.permanently_deleted.len()
    )?;
    writeln!(out)?;

    if let Some(message) = stopped {
        writeln!(out, "{}", one_line(message))?;
        return writeln!(
            out,
            "The files handled before this error were not recorded."
        );
    }

    let mut line = |label: &str, text: &str| writeln!(out, "{label:<20} {text}");
    for key in &record.created_dirs {
        line("Created folder", &path(key, None))?;
    }
    for key in &record.copied_files {
        let label = match actions.get(key) {
            Some(Action::Update { .. }) => "Updated",
            _ => "Created",
        };
        line(label, &path(key, None))?;
    }
    for key in &record.trashed {
        line("Recycled", &path(key, None))?;
    }
    for key in &record.permanently_deleted {
        line("Permanently deleted", &path(key, None))?;
    }
    for key in &record.skipped {
        line("Skipped", &path(key, None))?;
    }
    for issue in record.effective_issues() {
        let label = match issue.severity {
            IssueSeverity::Error => "Error",
            IssueSeverity::Warning => "Warning",
        };
        let message = one_line(&issue.message);
        match issue.pair_id.zip(issue.relative_path) {
            Some((pair_id, relative_path)) => {
                let key = EntryKey {
                    pair_id,
                    relative_path,
                };
                line(label, &path(&key, issue.side))?;
                line("", &format!("{}: {message}", issue.operation))?;
            }
            None => line(label, &message)?,
        }
    }

    // A cancelled or partly failed run leaves planned work behind.
    let handled: HashSet<&EntryKey> = record
        .created_dirs
        .iter()
        .chain(&record.copied_files)
        .chain(&record.trashed)
        .chain(&record.permanently_deleted)
        .chain(&record.skipped)
        .chain(record.failed.iter().map(|(key, _)| key))
        .collect();
    for item in &plan.items {
        let label = match item.action {
            Action::Create { .. } => "Not created",
            Action::Update { .. } => "Not updated",
            Action::Delete { .. } => "Not deleted",
            _ => continue,
        };
        if !handled.contains(&item.expected.key) {
            line(label, &path(&item.expected.key, None))?;
        }
    }
    Ok(())
}
