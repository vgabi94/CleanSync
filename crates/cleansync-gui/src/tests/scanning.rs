use super::*;
use cleansync_api::{CancellationToken, SyncMode};
use std::{
    fs,
    time::{Duration, Instant},
};

struct SandboxedTrash(std::path::PathBuf);
impl cleansync_api::TrashAdapter for SandboxedTrash {
    fn move_to_trash(
        &self,
        path: &std::path::Path,
    ) -> Result<cleansync_api::TrashOutcome, cleansync_api::SyncError> {
        fs::create_dir_all(&self.0).unwrap();
        let n = fs::read_dir(&self.0).unwrap().count();
        let dst = self.0.join(format!(
            "{n}_{}",
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(path, dst).map_err(|e| {
            cleansync_api::SyncError::new(cleansync_api::ErrorCode::Unexpected, e.to_string())
        })?;
        Ok(cleansync_api::TrashOutcome::Recycled)
    }
}

pub(super) fn setup() -> (Context, Desktop, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = PortableState::open(dir.path().into()).unwrap();
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.enable_accesskit();
    let mut app = Desktop::new(Ok(state));
    app.picker = |name| Some(name.to_ascii_lowercase().into());
    app.trash = Arc::new(SandboxedTrash(dir.path().join(".test-trash")));
    (ctx, app, dir)
}

pub(super) fn finish_transfer(ctx: &Context, app: &mut Desktop) {
    let start = Instant::now();
    while matches!(app.dialog, Some(Dialog::Transferring(_))) {
        let _ = window(ctx, app, 1120., 660., 1., vec![]);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "transfer stalled"
        );
        std::thread::yield_now();
    }
}

pub(super) fn finish(ctx: &Context, app: &mut Desktop) {
    let start = Instant::now();
    while matches!(app.dialog, Some(Dialog::Scanning(_))) {
        app.poll_scan(ctx);
        assert!(start.elapsed() < Duration::from_secs(10), "scanner stalled");
        std::thread::yield_now();
    }
}

fn press(ctx: &Context, app: &mut Desktop, label: &str) {
    click(ctx, app, 1120., label, 0)
}

#[test]
fn edit_pairs_fit_on_one_row_and_say_whether_saving_keeps_them() {
    let (ctx, mut app, _dir) = setup();
    press(&ctx, &mut app, "Edit profile");
    press(&ctx, &mut app, "Add folder pair");
    for width in [1120., 520.] {
        let _ = window(&ctx, &mut app, width, 560., 1., vec![]);
        let out = window(&ctx, &mut app, width, 560., 1., vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        // The main view behind the dialog has path fields of the same name.
        let find = |label: &str, below: f64| {
            nodes.iter().find_map(|(_, n)| {
                let bounds = n.bounds().filter(|b| b.y0 >= below)?;
                (n.label() == Some(label)).then_some((bounds, n.is_disabled()))
            })
        };
        assert!(find("Pair 1 of 2", 0.).is_none());
        assert!(find("Move up pair 2", 0.).is_none());
        let close = find("Close dialog", 0.).unwrap().0;
        let mut above = close.y1;
        for pair in [1, 2] {
            // Only the dialog has a Remove button.
            let top = find(&format!("Remove pair {pair}"), above).unwrap().0.y0 - 1.;
            let row = [
                "Source for",
                "Browse for Source for",
                "Destination for",
                "Browse for Destination for",
                "Remove",
            ]
            .map(|name| find(&format!("{name} pair {pair}"), top).unwrap());
            for (left, right) in row.iter().zip(&row[1..]) {
                assert!(left.0.x1 <= right.0.x0, "{width}: {left:?} {right:?}");
                assert!((left.0.y0 - right.0.y0).abs() < 1.);
            }
            assert!(row[0].0.x1 - row[0].0.x0 > 100., "{width}: {row:?}");
            assert!((row[4].0.x1 - close.x1).abs() < 1.5, "{width}: {row:?}");
            assert!(!row[4].1);
            above = row[0].0.y1;
        }
    }
    let says = |app: &mut Desktop, start: &str| {
        let _ = window(&ctx, app, 1120., 560., 1., vec![]);
        let out = window(&ctx, app, 1120., 560., 1., vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        nodes.iter().any(|(_, n)| {
            n.value()
                .or(n.label())
                .is_some_and(|t| t.starts_with(start))
        })
    };
    assert!(says(&mut app, "Choose both folders in every pair,"));
    app.picker = |name| Some(name.into());
    for pair in [1, 2] {
        for side in ["Source", "Destination"] {
            press(
                &ctx,
                &mut app,
                &format!("Browse for {side} for pair {pair}"),
            );
        }
    }
    assert!(says(&mut app, "Save profile keeps these changes"));
}

#[test]
fn edit_pairs_browse_cancel_and_remove_preserve_ids() {
    let (ctx, mut app, _dir) = setup();
    let id = app.preview.pairs[0].id;
    press(&ctx, &mut app, "Browse for Source");
    assert_eq!(app.preview.pairs[0].source, "source");
    app.picker = |_| None;
    press(&ctx, &mut app, "Browse for Source");
    assert_eq!(app.preview.pairs[0].source, "source");
    app.picker = |name| Some(format!("new-{name}").into());
    press(&ctx, &mut app, "Edit profile");
    press(&ctx, &mut app, "Add folder pair");
    press(&ctx, &mut app, "Cancel");
    assert_eq!(app.preview.pairs.len(), 1);
    press(&ctx, &mut app, "Edit profile");
    press(&ctx, &mut app, "Add folder pair");
    press(&ctx, &mut app, "Browse for Destination for pair 2");
    press(&ctx, &mut app, "Save profile");
    assert_eq!(app.preview.pairs.len(), 2);
    assert_eq!(app.preview.pairs[0].id, id);
    assert_eq!(
        app.preview.pairs[1].destination,
        "new-Destination for pair 2"
    );
    let new_id = app.preview.pairs[1].id;
    assert_ne!(id, new_id);
    press(&ctx, &mut app, "Exclude pair 2 for this run");
    press(&ctx, &mut app, "Edit profile");
    press(&ctx, &mut app, "Remove pair 1");
    press(&ctx, &mut app, "Save profile");
    assert_eq!(app.preview.pairs.len(), 1);
    assert_eq!(app.preview.pairs[0].id, new_id);
    assert!(app.preview.pairs[0].excluded);
    press(&ctx, &mut app, "Compare");
    press(&ctx, &mut app, "Synchronize");
    assert!(app.dialog.is_none() && !app.preview.ready);
}

#[test]
fn filters_validate_multiline_input_and_cancel_without_changing_results() {
    let (ctx, mut app, _dir) = setup();
    press(&ctx, &mut app, "Filters");
    press(&ctx, &mut app, "Read nested rules");
    press(&ctx, &mut app, "Extra exclusions");
    let _ = window(
        &ctx,
        &mut app,
        1120.,
        560.,
        1.,
        vec![Event::Paste("*.tmp\n\n[broken".into())],
    );
    press(&ctx, &mut app, "Apply filters");
    assert!(matches!(app.dialog, Some(Dialog::Filters(_))));
    let out = window(&ctx, &mut app, 1120., 560., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(nodes.iter().any(|(_, n)| {
        n.value()
            .or(n.label())
            .is_some_and(|s| s.contains("Extra exclusions line 3"))
    }));
    press(&ctx, &mut app, "Cancel");
    assert!(app.preview.filters.read_nested_rules);
    assert!(app.preview.filters.exclude.is_empty());
    press(&ctx, &mut app, "Filters");
    press(&ctx, &mut app, "Extra exclusions");
    let _ = window(
        &ctx,
        &mut app,
        1120.,
        560.,
        1.,
        vec![Event::Paste("*.tmp\n\n!keep.tmp".into())],
    );
    press(&ctx, &mut app, "Read nested rules");
    press(&ctx, &mut app, "Apply filters");
    assert_eq!(app.preview.filters.exclude, ["*.tmp", "", "!keep.tmp"]);
    assert!(!app.preview.filters.read_nested_rules);
}

#[test]
fn compare_real_pairs_explain_ignored_paths_and_reset_selection() {
    let (ctx, mut app, tree) = setup();
    let root = tree.path();
    fs::create_dir_all(root.join("source/src")).unwrap();
    fs::write(root.join("source/src/東京.txt"), "ok").unwrap();
    fs::write(root.join("source/.gitignore"), "*.tmp\n").unwrap();
    fs::create_dir(root.join("destination")).unwrap();
    fs::write(root.join("destination/only.tmp"), "keep").unwrap();
    app.preview.mode = SyncMode::Mirror;
    press(&ctx, &mut app, "Browse for Source");
    press(&ctx, &mut app, "Browse for Destination");
    app.preview.pairs.push(sample::Pair::default());
    press(&ctx, &mut app, "Exclude pair 2 for this run");
    press(&ctx, &mut app, "Compare");
    finish(&ctx, &mut app);
    assert_eq!(app.preview.tab, sample::Tab::Changes);
    let view = app.preview.scan.as_ref().unwrap();
    assert_eq!(view.data.report.scan().pairs().len(), 1);
    assert_eq!(view.data.totals.observed, 2);
    assert_eq!(view.data.totals.ignored, 1);
    assert!(app.preview.pairs[1].excluded);
    click(&ctx, &mut app, 760., "Ignored 1", 0);
    click(&ctx, &mut app, 760., "Explain ignored path only.tmp", 0);
    let Some(Dialog::Ignored(info)) = &app.dialog else {
        panic!()
    };
    assert_eq!(info.rule, "*.tmp");
    assert!(info.origin.ends_with(".gitignore:1"));
    press(&ctx, &mut app, "Close");
    press(&ctx, &mut app, "Synchronize");
    assert!(matches!(app.dialog, Some(Dialog::ConfirmSync(_))));
    press(&ctx, &mut app, "Cancel");
    assert!(app.dialog.is_none());
    press(&ctx, &mut app, "Filters");
    press(&ctx, &mut app, "Respect .gitignore");
    press(&ctx, &mut app, "Cancel");
    assert!(app.preview.scan.is_some());
    press(&ctx, &mut app, "Filters");
    press(&ctx, &mut app, "Respect .gitignore");
    press(&ctx, &mut app, "Apply filters");
    assert!(app.preview.scan.is_none());
    press(&ctx, &mut app, "Compare");
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().ignored, 0);
    assert_eq!(app.preview.totals().observed, 3);
    press(&ctx, &mut app, "Exclude pair 1 for this run");
    assert!(!app.preview.ready && app.preview.scan.is_none());
    app.profiles.push(Session::new("Other".into()));
    app.select(1);
    app.select(0);
    assert_eq!(app.preview.included(), 2);
    assert_eq!(app.preview.filters.respect_gitignore, Some(false));
    assert_eq!(app.preview.pairs[0].source, "source");
    assert_eq!(
        fs::read(root.join("destination/only.tmp")).unwrap(),
        b"keep"
    );
}

#[test]
fn scan_errors_and_pair_counts_survive_resizing_and_invalidate_on_edit() {
    let (ctx, mut app, tree) = setup();
    let root = tree.path();
    fs::create_dir_all(root.join("source/bad")).unwrap();
    fs::write(root.join("source/bad/.gitignore"), "[z-a]").unwrap();
    fs::write(root.join("source/shared"), "one").unwrap();
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("other/shared"), "two").unwrap();
    app.preview.pairs = [("source", "target"), ("other", "second")]
        .map(|(from, to)| sample::Pair {
            source: from.into(),
            destination: to.into(),
            ..Default::default()
        })
        .into();
    press(&ctx, &mut app, "Compare");
    finish(&ctx, &mut app);
    assert!(
        matches!(&app.dialog,Some(Dialog::Message(title,body)) if title=="Incomplete comparison" && body.contains("line 1"))
    );
    press(&ctx, &mut app, "Done");
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let view = app.preview.scan.as_ref().unwrap();
    assert!(view.data.report.scan().require_complete().is_err());
    assert_eq!(view.data.totals.observed, 3);
    assert_eq!(view.data.totals.conflicts, 1);
    let groups: Vec<_> = view
        .rows(sample::Tab::All)
        .iter()
        .filter_map(|row| match row {
            review::Index::Group(i, count) => Some((*i, *count)),
            _ => None,
        })
        .collect();
    assert_eq!(groups, [(0, 2), (1, 1)]);
    press(&ctx, &mut app, "View errors");
    assert!(matches!(&app.dialog, Some(Dialog::Message(..))));
    press(&ctx, &mut app, "Done");
    press(&ctx, &mut app, "Source for pair 1");
    let _ = window(
        &ctx,
        &mut app,
        1120.,
        560.,
        1.,
        vec![Event::Text("!".into())],
    );
    assert!(app.preview.scan.is_none());
    assert!(!app.preview.ready);
}

#[test]
fn filter_actions_remain_visible_after_resizing_at_each_scale() {
    let (ctx, mut app, _tree) = setup();
    press(&ctx, &mut app, "Filters");
    for scale in [1., 1.5, 2.] {
        for (w, h) in [(1120., 660.), (520., 440.), (760., 560.)] {
            for _ in 0..3 {
                let _ = window(&ctx, &mut app, w, h, scale, vec![]);
            }
            let frame = window(&ctx, &mut app, w, h, scale, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            for label in [
                "Close dialog",
                "Apply filters",
                "Cancel",
                "Respect .gitignore",
                "Use .git/info/exclude",
            ] {
                let b = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .unwrap()
                    .1
                    .bounds()
                    .unwrap();
                assert!(
                    b.x0 >= 0. && b.y0 >= 0. && b.x1 <= w as f64 && b.y1 <= h as f64,
                    "{label} {w} {scale} {b:?}"
                );
            }
        }
    }
}

#[test]
fn paused_scan_can_resume_or_cancel_without_stale_results() {
    let (ctx, mut app, tree) = setup();
    fs::create_dir(tree.path().join("source")).unwrap();
    app.preview.pairs[0].source = "source".into();
    app.preview.pairs[0].destination = "destination".into();
    app.preview.pairs.push(sample::Pair {
        excluded: true,
        ..Default::default()
    });
    for resume in [true, false] {
        let token = CancellationToken::default();
        token.set_paused(true);
        app.start_scan(&ctx, token.clone());
        let _ = window(&ctx, &mut app, 520., 440., 1., vec![]);
        assert!(matches!(app.dialog, Some(Dialog::Scanning(_))));
        press(&ctx, &mut app, if resume { "Resume" } else { "Cancel" });
        finish(&ctx, &mut app);
        assert_eq!(app.preview.ready, resume);
        assert_eq!(app.preview.pairs[1].excluded, resume);
        assert_eq!(app.preview.scan.is_some(), resume);
    }
    assert!(!tree.path().join("destination").exists());
}
