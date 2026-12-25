//! Transfer monitor, frames 09, 31 and 35–40.
use super::{scanning::setup, *};
use cleansync_api::{
    ActiveTransfer, ActivityItem, CancellationToken, CurrentOperation, EntryKey, FolderPair,
    JobState, OperationKind, OutcomeTotals, RelativePath, Side, StageStatus, TransferSnapshot,
    TransferStage, TransferTracker,
};
use std::sync::Mutex;

const LONG: &str =
    "congo/exampleSite/content/docs/homepage-layout/very/deep/folder/文書/index.zh-Hans.md";

fn copying(active: &[&str]) -> TransferSnapshot {
    let pair_id = FolderPair::new("a", "b").id;
    let mut snap = TransferTracker::new("job".into(), 1_950, 1_050, 10 << 30, 0).snapshot(0);
    snap.stages[0].entries_processed = 1_284;
    snap.entries_processed = 1_284;
    snap.items_completed = 1_284;
    snap.remaining_items = 1_716;
    snap.percent = 43;
    snap.bytes_completed = 6_871_947_674;
    snap.elapsed_active_ms = 64_000;
    snap.current_bytes_per_sec = 100 << 20;
    snap.files_per_sec = 20.;
    snap.stage_eta_seconds = Some(36);
    snap.samples_60s = (0..60)
        .map(|i| (100 + 30 * ((i * 7) % 5) - 60) << 20)
        .collect();
    snap.active_files = active
        .iter()
        .map(|path| ActiveTransfer {
            key: EntryKey {
                pair_id,
                relative_path: RelativePath::try_from((*path).to_owned()).unwrap(),
            },
            target: Side::Right,
            bytes_copied: 40,
            total_bytes: 100,
            bytes_per_second: Some(72 << 20),
        })
        .collect();
    let row = |path: &str, action: &str, error: Option<&str>| ActivityItem {
        elapsed_ms: 1,
        recorded_at_unix_s: Some(1_700_000_000),
        path: path.into(),
        full_path: Some(format!("E:/Backup/{path}")),
        pair_id: Some(pair_id),
        side: Some(Side::Right),
        action: action.into(),
        error: error.map(Into::into),
    };
    snap.recent_activity = vec![
        row("site/index.html", "Updated", None),
        row("site/icons.svg", "Created", None),
        row("site/locked.db", "Failed", Some("File in use")),
        row(LONG, "Skipped", None),
        row("old/preview.jpg", "Recycled", None),
        row("old/draft.css", "Permanently deleted", None),
    ];
    snap
}

fn current(kind: OperationKind, path: Option<&str>) -> Option<CurrentOperation> {
    Some(CurrentOperation {
        kind,
        path: path.map(Into::into),
        full_path: None,
        pair_id: None,
        side: None,
        files: None,
    })
}

fn deleting(kind: OperationKind) -> TransferSnapshot {
    let mut snap = copying(&[]);
    snap.stage = TransferStage::Deleting;
    snap.stages[0].entries_processed = 1_950;
    snap.stages[0].status = StageStatus::Finished;
    snap.stages[1].entries_processed = 714;
    snap.stages[1].status = StageStatus::Current;
    snap.entries_processed = 2_664;
    snap.remaining_items = 336;
    snap.percent = 89;
    snap.bytes_completed = snap.bytes_total;
    snap.entries_per_sec = 10.;
    snap.files_per_sec = 0.;
    snap.stage_eta_seconds = Some(34);
    snap.elapsed_active_ms = 171_000;
    snap.entry_samples_60s = (0..60).map(|i| 6 + (i * 5) % 7).collect();
    snap.totals = OutcomeTotals {
        files_created: 1_530,
        files_updated: 420,
        ..Default::default()
    };
    if kind == OperationKind::Recycling {
        snap.totals.recycled = 714;
    } else {
        snap.totals.permanently_deleted = 714;
    }
    snap.current = current(kind, Some("legacy/images/banner.png"));
    snap
}

fn finalizing() -> TransferSnapshot {
    let mut snap = deleting(OperationKind::Recycling);
    snap.stage = TransferStage::Finalizing;
    snap.totals.recycled = 1_050;
    snap.stages[1].entries_processed = 1_050;
    snap.stages[1].status = StageStatus::Finished;
    snap.stages[2].status = StageStatus::Current;
    snap.entries_processed = 3_000;
    snap.remaining_items = 0;
    snap.percent = 99;
    snap.elapsed_active_ms = 206_000;
    snap.current = current(OperationKind::SavingHistory, None);
    snap
}

fn completed() -> TransferSnapshot {
    let mut snap = finalizing();
    snap.completed = true;
    snap.percent = 100;
    snap.current = None;
    snap.stages[2].status = StageStatus::Finished;
    snap
}

fn show(app: &mut Desktop, snap: TransferSnapshot) -> CancellationToken {
    let token = CancellationToken::default();
    app.dialog = Some(Dialog::Transferring(transfer::TransferJob {
        profile_name: "Project backup".into(),
        plan_id: "plan".into(),
        token: token.clone(),
        worker: None,
        snapshot: Arc::new(Mutex::new(snap)),
    }));
    token
}

struct Screen(Vec<(String, egui::accesskit::Rect)>);

impl Screen {
    fn draw(ctx: &Context, app: &mut Desktop, size: (f32, f32), events: Vec<Event>) -> Self {
        let _ = window(ctx, app, size.0, size.1, 1., vec![]);
        let out = window(ctx, app, size.0, size.1, 1., events);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        Self(
            nodes
                .iter()
                .filter_map(|(_, n)| {
                    let name = n.label().or(n.value())?;
                    Some((name.to_owned(), n.bounds()?))
                })
                .collect(),
        )
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n == name)
    }

    fn at(&self, name: &str) -> egui::accesskit::Rect {
        self.0
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .1
    }

    fn expect(&self, present: &[&str], absent: &[&str]) {
        for name in present {
            assert!(self.has(name), "missing {name}");
        }
        for name in absent {
            assert!(!self.has(name), "unexpected {name}");
        }
    }
}

const WIDE: (f32, f32) = (1120., 660.);
const COMPACT: (f32, f32) = (760., 560.);

#[test]
fn each_stage_shows_its_own_progress() {
    let (ctx, mut app, _tmp) = setup();
    for size in [WIDE, COMPACT, (520., 440.)] {
        for theme in [Theme::Light, Theme::Dark] {
            ctx.set_theme(theme);
            show(&mut app, copying(&["assets/intro.mp4"]));
            Screen::draw(&ctx, &mut app, size, vec![]).expect(
                &[
                    "Synchronizing Project backup",
                    "43%",
                    "Copying, in progress",
                    "Deleting, pending",
                    "Finalizing, pending",
                    "1,284 of 3,000 entries",
                    "6.4 GiB of 10.0 GiB copied",
                    "100.0 MiB/s",
                    "20 files/s",
                    "~36 sec",
                    "1 min 04 sec",
                    "assets/intro.mp4",
                    "72.0 MiB/s",
                    "40%",
                    "1,716 entries remaining",
                    "Pause",
                    "Cancel",
                ],
                &["Resume", "Sync summary"],
            );

            show(&mut app, deleting(OperationKind::Recycling));
            let bin = if cfg!(target_os = "windows") {
                "Moving to Recycle Bin"
            } else {
                "Moving to Trash"
            };
            Screen::draw(&ctx, &mut app, size, vec![]).expect(
                &[
                    "89%",
                    "Copying, finished",
                    "Deleting, in progress",
                    "10.0 GiB copied",
                    "10 entries/s",
                    "Recycled",
                    "714",
                    "~34 sec",
                    bin,
                    "legacy/images/banner.png",
                    "714 of 1,050 entries",
                    "336 entries remaining",
                ],
                &["Transfer speed", "Deleting permanently"],
            );

            show(&mut app, deleting(OperationKind::DeletingPermanently));
            Screen::draw(&ctx, &mut app, size, vec![])
                .expect(&["Deleting permanently", "Deleted"], &["Recycled", bin]);

            show(&mut app, finalizing());
            Screen::draw(&ctx, &mut app, size, vec![]).expect(
                &[
                    "99%",
                    "Finalizing, in progress",
                    "Sync summary",
                    "Files created",
                    "1,530",
                    "420",
                    "1,050",
                    "Saving sync history…",
                    "All file operations are complete. Keep CleanSync open.",
                    "All entries processed",
                    "Finalizing sync…",
                ],
                &["Pause", "Cancel", "Deletion ETA", "Permanently deleted"],
            );

            show(&mut app, completed());
            Screen::draw(&ctx, &mut app, size, vec![]).expect(
                &[
                    "Project backup synchronized",
                    "100%",
                    "Finalizing, finished",
                    "Sync complete",
                    "Opening report…",
                ],
                &["Pause", "Cancel"],
            );
        }
    }
}

#[test]
fn stages_without_work_and_failed_runs_are_not_dressed_up() {
    let (ctx, mut app, _tmp) = setup();
    // Deletions only: no Copying stage and no copied total.
    let mut snap = TransferTracker::new("job".into(), 0, 5, 0, 0).snapshot(0);
    show(&mut app, snap.clone());
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(
        &["Deleting, in progress", "Estimating", "0 of 5 entries"],
        &["Copying, in progress", "0 B copied"],
    );
    snap.stage_eta_seconds = Some(3_720);
    show(&mut app, snap);
    assert!(Screen::draw(&ctx, &mut app, WIDE, vec![]).has("~1 h 02 min"));

    // Cancelled part way: entries are left and nothing claims otherwise.
    let mut snap = finalizing();
    snap.stages[1].entries_processed = 714;
    snap.stages[1].status = StageStatus::Stopped;
    snap.remaining_items = 336;
    snap.percent = 89;
    show(&mut app, snap.clone());
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(
        &[
            "Deleting, stopped",
            "336 entries remaining",
            "File operations have stopped. Keep CleanSync open.",
        ],
        &["All entries processed", "Sync complete"],
    );
    snap.current = current(OperationKind::UpdatingBaseline, None);
    show(&mut app, snap);
    assert!(Screen::draw(&ctx, &mut app, WIDE, vec![]).has("Updating two-way baseline…"));

    let mut snap = completed();
    snap.error_count = 1;
    show(&mut app, snap);
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(
        &["Finished with errors", "1 error", "Errors"],
        &["Sync complete", "Project backup synchronized"],
    );

    // Saving and verification stay visible while no file is being written.
    let mut snap = copying(&[]);
    snap.current = current(OperationKind::Saving, None);
    snap.current.as_mut().unwrap().files = Some(128);
    show(&mut app, snap.clone());
    assert!(Screen::draw(&ctx, &mut app, WIDE, vec![]).has("Saving 128 files to the drive"));
    snap.current = current(OperationKind::Verifying, Some("a.bin"));
    show(&mut app, snap);
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(&["Verifying copied file", "a.bin"], &[]);

    // No actions: no monitor on the way to the report.
    show(
        &mut app,
        TransferTracker::new("job".into(), 0, 0, 0, 0).snapshot(0),
    );
    Screen::draw(&ctx, &mut app, WIDE, vec![])
        .expect(&["Nothing to synchronize."], &["Recent activity", "Pause"]);
}

#[test]
fn pausing_waits_for_a_safe_point_and_cancel_stays_available() {
    let (ctx, mut app, _tmp) = setup();
    let token = show(&mut app, copying(&["a.bin"]));
    click(&ctx, &mut app, 1120., "Pause", 0);
    assert!(token.is_paused());
    // Requested but not confirmed by the workers yet.
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(
        &["Pausing…", "Copying, in progress", "100.0 MiB/s", "Cancel"],
        &["Resume", "Paused"],
    );

    let mut snap = deleting(OperationKind::Recycling);
    snap.paused = true;
    snap.entries_per_sec = 0.;
    snap.stage_eta_seconds = None;
    let token = show(&mut app, snap);
    token.set_paused(true);
    for size in [WIDE, COMPACT] {
        Screen::draw(&ctx, &mut app, size, vec![]).expect(
            &[
                "Resume",
                "Cancel",
                "Paused",
                "On hold",
                "Next up",
                "legacy/images/banner.png",
                "Deleting, paused",
                "2 min 51 sec",
            ],
            &["Pause", "Estimating"],
        );
    }
    click(&ctx, &mut app, 1120., "Resume", 0);
    assert!(!token.is_paused());
    click(&ctx, &mut app, 1120., "Cancel", 0);
    assert!(token.is_cancelled());
    Screen::draw(&ctx, &mut app, WIDE, vec![]).expect(&["Cancelling…"], &["Cancel", "Pause"]);
}

#[test]
fn escape_cancels_only_while_that_is_still_possible() {
    let escape = || {
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    };
    let (ctx, mut app, _tmp) = setup();
    let token = show(&mut app, finalizing());
    Screen::draw(&ctx, &mut app, WIDE, escape());
    assert!(!token.is_cancelled());
    assert!(app.dialog.is_some());
    let token = show(&mut app, copying(&[]));
    Screen::draw(&ctx, &mut app, WIDE, escape());
    assert!(token.is_cancelled());
}

#[test]
fn footers_and_panes_stay_put_whatever_is_being_copied() {
    let (ctx, mut app, _tmp) = setup();
    let many: Vec<_> = (0..12).map(|i| format!("{i}/{LONG}")).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    for (size, card) in [
        (WIDE, (30., 1090.)),
        (COMPACT, (16., 744.)),
        ((520., 440.), (16., 504.)),
    ] {
        let mut seen = None;
        for active in [&[][..], &many[..1], &many[..2], &many[..]] {
            show(&mut app, copying(active));
            let screen = Screen::draw(&ctx, &mut app, size, vec![]);
            let spots = ["1,716 entries remaining", "0 errors", "Cancel", "Pause"].map(|name| {
                let b = screen.at(name);
                assert!(
                    b.x0 >= card.0 && b.x1 <= card.1 && b.y1 <= f64::from(size.1) - 16.,
                    "{name} outside at {size:?}: {b:?}"
                );
                (b.x0, b.y0)
            });
            // egui may snap a label by a fraction of a pixel between frames.
            for (was, now) in seen.get_or_insert(spots).iter().zip(spots) {
                let moved = (was.0 - now.0).abs().max((was.1 - now.1).abs());
                assert!(moved < 0.5, "{size:?}: {was:?} to {now:?}");
            }
            // Rows stack inside the left pane.
            let split = match size.0 {
                1120. => 690.,
                760. => 456.,
                _ => card.1,
            };
            for (i, path) in active.iter().take(2).enumerate() {
                let row = screen.at(path);
                assert!(row.x1 < split, "{row:?}");
                if i > 0 {
                    assert!(row.y0 >= screen.at(active[0]).y1);
                }
            }
        }
        let screen = Screen::draw(&ctx, &mut app, size, vec![]);
        let (counts, cancel) = (screen.at("0 errors"), screen.at("Cancel"));
        assert!(counts.x1 < cancel.x0, "{counts:?} {cancel:?}");
    }
}

#[test]
fn activity_is_reachable_by_keyboard_with_the_full_path() {
    let (ctx, mut app, _tmp) = setup();
    show(&mut app, copying(&[]));
    let tab = || {
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    };
    let screen = Screen::draw(&ctx, &mut app, COMPACT, vec![]);
    screen.expect(
        &[
            "Updated · E:/Backup/site/index.html",
            "Failed · E:/Backup/site/locked.db · File in use",
            "Recycled · E:/Backup/old/preview.jpg",
            "Permanently deleted · E:/Backup/old/draft.css",
        ],
        &[],
    );
    assert!(screen.has(&format!("Skipped · E:/Backup/{LONG}")));

    let mut focused = Vec::new();
    for _ in 0..12 {
        let _ = window(&ctx, &mut app, 760., 560., 1., tab());
        let update = window(&ctx, &mut app, 760., 560., 1., vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        if let Some((_, node)) = update.nodes.iter().find(|(id, _)| *id == update.focus)
            && let Some(name) = node.label().or(node.value())
        {
            focused.push(name.to_owned());
        }
    }
    for name in ["Updated · E:/Backup/site/index.html", "Cancel", "Pause"] {
        assert!(focused.iter().any(|f| f == name), "{name}: {focused:?}");
    }
}

#[test]
fn a_finished_worker_opens_the_report_without_delay() {
    let (ctx, mut app, tmp) = setup();
    let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(src.join("new.txt"), b"new").unwrap();
    std::fs::write(dst.join("old.txt"), b"old").unwrap();
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = cleansync_api::SyncMode::Mirror;
    app.start_scan(&ctx, Default::default());
    scanning::finish(&ctx, &mut app);
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    let modal = Screen::draw(&ctx, &mut app, (1120., 560.), vec![])
        .0
        .iter()
        .filter(|(name, _)| name == "Synchronize")
        .position(|(_, b)| b.y0 > 80.)
        .unwrap();
    click(&ctx, &mut app, 1120., "Synchronize", modal);
    scanning::finish_transfer(&ctx, &mut app);
    let Some(Dialog::Report(record)) = &app.dialog else {
        panic!("report did not open");
    };
    assert_eq!(record.state, JobState::Completed);
    assert_eq!((record.copied_files.len(), record.trashed.len()), (1, 1));
}
