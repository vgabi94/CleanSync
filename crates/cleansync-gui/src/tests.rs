use super::*;
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Role, Theme};
use sample::PROFILES;
mod monitor;
#[path = "tests/review.rs"]
mod reviewing;
mod scanning;

fn render_ui(ctx: &Context, input: RawInput, draw: impl FnMut(&mut Ui)) -> egui::FullOutput {
    let mut output = ctx.run_ui(input, draw);
    // Headless layout tests have no texture uploader.
    output.textures_delta.clear();
    output
}

fn input(scale: f32, theme: Theme) -> RawInput {
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(380., 360.))),
        system_theme: Some(theme),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&input.viewport_id)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    input
}

#[test]
fn embedded_faces_cover_international_paths_and_notices() {
    let ctx = Context::default();
    theme::install(&ctx);
    let _ = render_ui(&ctx, Default::default(), |ui| {
        ui.fonts_mut(|fonts| {
            for id in [egui::FontId::proportional(15.), theme::bold(18.)] {
                assert!(fonts.has_glyphs(&id, "București/Київ/Αθήνα/文書/東京/報告.txt"));
            }
        });
    });
    assert!(theme::LICENSES[0].1.contains("SIL OPEN FONT LICENSE"));
    assert!(theme::LICENSES[1].1.contains("Apache License"));
}

#[test]
fn folder_fields_fit_and_browse_buttons_are_named() {
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.enable_accesskit();
    let mut preview = Preview::fixture();
    preview.pairs.truncate(1);
    for scale in [1., 1.5, 2.] {
        for theme in [Theme::Light, Theme::Dark] {
            let frame = render_ui(&ctx, input(scale, theme), |ui| {
                assert_eq!(ui.visuals().dark_mode, theme == Theme::Dark);
                let width = ui.available_width();
                workspace::pair_list(
                    ui,
                    ui.max_rect(),
                    &mut preview.pairs,
                    true,
                    controls::pick_folder,
                );
                assert!(ui.min_rect().width() <= width + 1.);
            });
            assert_eq!(frame.pixels_per_point, scale);
            let tree = frame.platform_output.accesskit_update.unwrap();
            let nodes = tree.nodes.iter().map(|(_, node)| node);
            for name in ["Browse for Source", "Browse for Destination"] {
                let button = nodes
                    .clone()
                    .find(|node| node.role() == Role::Button && node.label() == Some(name))
                    .unwrap();
                let bounds = button.bounds().unwrap();
                assert!((bounds.width() - 28.).abs() < 1., "{bounds:?}");
            }
            let fields: Vec<_> = nodes
                .filter(|node| node.role() == Role::TextInput)
                .map(|node| node.bounds().unwrap())
                .collect();
            assert_eq!(fields.len(), 2);
            assert_eq!(fields[0].x0, fields[1].x0);
            assert_eq!(fields[0].x1, fields[1].x1);
            assert!((fields[0].height() - 28.).abs() < 1.);
        }
    }
}

#[test]
fn vector_button_responds_to_pointer_and_keyboard() {
    let ctx = Context::default();
    theme::install(&ctx);
    let render = |events, focus| {
        let mut clicked = false;
        let mut pos = Pos2::ZERO;
        let _ = render_ui(
            &ctx,
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                let response = controls::icon_button(ui, Icon::Book, "Font licenses");
                if focus {
                    response.request_focus();
                }
                clicked = response.clicked();
                pos = response.rect.center();
            },
        );
        (pos, clicked)
    };
    let (pos, _) = render(vec![], false);
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    render(vec![Event::PointerMoved(pos), pointer(true)], false);
    assert!(render(vec![pointer(false)], true).1);
    let key = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert!(render(vec![Event::PointerGone, key], false).1);
}

#[test]
fn icon_has_transparent_edges_and_all_windows_sizes() {
    let icon = app_icon();
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba[3], 0);
    assert_eq!(icon.rgba[(128 * 256 + 128) * 4 + 3], 255);
    let ico = include_bytes!("../../../assets/icon/cleansync.ico");
    assert_eq!(ico[..6], [0, 0, 1, 0, 8, 0]);
    for (i, size) in [16, 24, 32, 48, 64, 96, 128, 0].into_iter().enumerate() {
        let offset = 6 + 16 * i;
        assert_eq!(ico[offset..offset + 2], [size, size]);
    }
}

fn review_fixture(base: &std::path::Path) {
    use std::fs;
    for (name, left, right) in [
        ("src/main.rs", 12, 10),
        ("src/config.rs", 4, 0),
        ("src/scan.rs", 11, 9),
        ("src/ui/components/table.rs", 8, 0),
        ("tests/ignore.rs", 7, 0),
        ("Cargo.toml", 3, 1),
        ("legacy/cache.db", 0, 66),
        ("old-notes.txt", 0, 7),
        ("src/lib.rs", 6, 6),
        ("src/types.rs", 3, 3),
        ("src/api.rs", 17, 17),
        ("README.md", 2, 2),
        ("assets", -1, 6),
        ("docs", 9, -1),
        ("target.tmp", 1, 0),
        ("build.tmp", 1, 0),
        ("cache.tmp", 1, 0),
        ("log.tmp", 1, 0),
        ("Thumbs.db", 1, 0),
        ("desktop.ini", 1, 0),
    ] {
        for (root, kb) in [("Projects", left), ("Backup/Projects", right)] {
            if kb == 0 {
                continue;
            }
            let path = base.join(root).join(name);
            if kb < 0 {
                fs::create_dir_all(path).unwrap();
                continue;
            }
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let f = fs::File::create(path).unwrap();
            f.set_len(kb as u64 * 1024).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000))
                .unwrap();
        }
    }
}

fn indexed(ctx: &Context, app: &mut Desktop) {
    let view = app.preview.scan.as_mut().unwrap();
    let start = std::time::Instant::now();
    while view.busy() {
        view.poll(ctx).unwrap();
        assert!(start.elapsed().as_secs() < 10);
        std::thread::yield_now();
    }
}

fn desktop() -> (Context, Desktop) {
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.enable_accesskit();
    let tree = tempfile::tempdir().unwrap();
    let (state, _) = PortableState::open(tree.path().into()).unwrap();
    let mut app = Desktop::new(Ok(state));
    review_fixture(tree.path());
    app.profiles = PROFILES
        .iter()
        .map(|p| Session {
            id: None,
            name: p.name.into(),
            draft: None,
            history: Some(p),
            unsupported_custom: None,
        })
        .collect();
    app.preview = Preview::fixture();
    app.start_scan(&ctx, Default::default());
    scanning::finish(&ctx, &mut app);
    assert!(app.dialog.is_none());
    (ctx, app)
}

fn window(
    ctx: &Context,
    app: &mut Desktop,
    width: f32,
    height: f32,
    scale: f32,
    events: Vec<Event>,
) -> egui::FullOutput {
    let mut input = input(scale, Theme::Light);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height)));
    input.events = events;
    render_ui(ctx, input, |ui| app.content(ui))
}

#[test]
fn desktop_reflows_without_changing_the_comparison() {
    let (ctx, mut app) = desktop();
    app.profiles[0].name = "A very long project name ".repeat(5);
    app.preview.pairs[0].source = "D:/東京/文書/".repeat(12);
    let initial = app.preview.totals();
    for scale in [1., 1.5, 2.] {
        for (w, h) in [
            (760., 560.),
            (900., 540.),
            (980., 560.),
            (996., 540.),
            (1120., 660.),
            (1440., 900.),
        ] {
            let frame = window(&ctx, &mut app, w, h, scale, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            let labels = |label: &str| {
                nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .map(|(_, n)| n.bounds().unwrap())
            };
            assert_eq!(labels("Open profiles").is_some(), w < 996.);
            assert_eq!(labels("About").is_some(), w >= 996.);
            for label in ["Compare", "Synchronize"] {
                let b = labels(label).unwrap();
                assert!(
                    (b.width() - 130.).abs() < 1. && b.x1 <= w as f64,
                    "{w} {label}: {b:?}"
                );
            }
            let left = labels("Source for pair 1").unwrap();
            let right = labels("Destination for pair 1").unwrap();
            assert!((left.width() - right.width()).abs() < 1.);
            assert!(left.x1 < right.x0 && right.x1 < w as f64);
            assert!(!app.table.visible.is_empty());
            assert_eq!(app.preview.totals(), initial);
        }
    }
    app.collapsed = true;
    assert!(!app.sidebar_visible(1440.));
    app.collapsed = false;
    app.sidebar_width = 350.;
    assert!(!app.sidebar_visible(1057.));
    assert!(app.sidebar_visible(1058.));
}

#[test]
fn drawer_has_the_same_profiles_and_independent_log_buttons() {
    let (ctx, mut app) = desktop();
    for width in [1120., 760.] {
        app.drawer = width < 996.;
        let _ = window(&ctx, &mut app, width, 560., 1., vec![]);
        let nodes = window(&ctx, &mut app, width, 560., 1., vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        for profile in PROFILES {
            let find = |prefix: &str| {
                nodes
                    .iter()
                    .any(|(_, node)| node.label().is_some_and(|s| s.starts_with(prefix)))
            };
            assert!(
                find(&format!("{}, last sync {}", profile.name, profile.age)),
                "{} {width}",
                profile.name
            );
            assert_eq!(
                find(&format!("{} ·", profile.name)),
                profile.log != sample::Outcome::Never
            );
        }
        for item in ["History", "Settings", "About"] {
            assert!(nodes.iter().any(|(_, node)| node.label() == Some(item)));
        }
    }
}

#[test]
fn virtual_table_reaches_last_page_with_bounded_widgets() {
    let (ctx, mut app) = desktop();
    app.preview.large = true;
    assert!(
        app.preview
            .scan
            .as_ref()
            .unwrap()
            .rows(sample::Tab::Changes)
            .len()
            < 20
    );
    assert_eq!(app.preview.row_count(), sample::MILLION);
    for (width, h) in [(1120., 26.), (760., 25.)] {
        for start in [0, 500_000, 999_999] {
            let events = if start == 500_000 {
                app.table.jump = Some(start as f32 * h);
                vec![]
            } else {
                vec![Event::Key {
                    key: if start == 0 { Key::Home } else { Key::End },
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            };
            let out = window(&ctx, &mut app, width, 560., 1., events);
            assert!(
                app.table.visible.contains(&start),
                "{:?} {start}",
                app.table.visible
            );
            assert!(app.table.visible.len() <= 16);
            assert!(out.platform_output.accesskit_update.unwrap().nodes.len() < 300);
        }
    }
}

#[test]
fn tabs_and_folder_expansion_preserve_counts() {
    let (ctx, mut app) = desktop();
    let totals = app.preview.totals();
    assert_eq!(totals.bytes, 45 * 1024);
    for ((tab, _), count) in sample::TABS.into_iter().zip([8, 14, 2, 6]) {
        app.preview.tab = tab;
        assert_eq!(app.preview.totals().count(tab), count);
        assert_eq!(app.preview.totals(), totals);
    }
    app.preview.tab = sample::Tab::Changes;
    let expanded = app.preview.row_count();
    click(&ctx, &mut app, 1120., "Collapse src", 0);
    indexed(&ctx, &mut app);
    assert!(app.preview.row_count() < expanded);
    assert_eq!(app.preview.totals(), totals);
    click(&ctx, &mut app, 1120., "Expand src", 1);
    indexed(&ctx, &mut app);
    assert_eq!(app.preview.row_count(), expanded);
}

fn click(ctx: &Context, app: &mut Desktop, width: f32, label: &str, index: usize) {
    // Let modal areas settle before using the accessibility bounds.
    let render = |app: &mut Desktop, events| window(ctx, app, width, 560., 1., events);
    let _ = render(app, vec![]);
    let nodes = render(app, vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let bounds = nodes
        .iter()
        .filter(|(_, n)| n.label() == Some(label))
        .nth(index)
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    let pos = egui::pos2(
        (bounds.x0 + bounds.x1) as f32 * 0.5,
        (bounds.y0 + bounds.y1) as f32 * 0.5,
    );
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = render(app, vec![Event::PointerMoved(pos), pointer(true)]);
    let _ = render(app, vec![pointer(false)]);
}

#[test]
fn review_controls_share_tree_and_invalidate_stale_results() {
    let (ctx, mut app) = desktop();
    let totals = app.preview.totals();
    for (tab, label) in sample::TABS.into_iter().cycle().skip(1).take(4) {
        click(
            &ctx,
            &mut app,
            1120.,
            &format!("{label} {}", totals.count(tab)),
            0,
        );
        assert_eq!(app.preview.tab, tab);
        assert_eq!(app.preview.totals(), totals);
    }
    click(&ctx, &mut app, 1120., "Collapse src", 1);
    indexed(&ctx, &mut app);
    assert_eq!(
        app.preview
            .scan
            .as_ref()
            .unwrap()
            .query
            .folds
            .exceptions
            .len(),
        1
    );
    click(&ctx, &mut app, 1120., "Expand src", 0);
    indexed(&ctx, &mut app);
    assert!(
        app.preview
            .scan
            .as_ref()
            .unwrap()
            .query
            .folds
            .exceptions
            .is_empty()
    );
    click(&ctx, &mut app, 1120., "Exclude pair 1 for this run", 0);
    assert_eq!(app.preview.included(), 0);
    assert!(!app.preview.ready);
    click(&ctx, &mut app, 1120., "Compare", 0);
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    assert!(app.dialog.is_none() && !app.preview.ready);
    click(&ctx, &mut app, 1120., "Exclude pair 2 for this run", 0);
    assert_eq!(app.preview.included(), 1);
    assert!(!app.preview.ready && app.preview.pairs[0].excluded);
}

#[test]
fn drawer_log_and_settings_open_without_switching_profiles() {
    let (ctx, mut app) = desktop();
    click(&ctx, &mut app, 760., "Open profiles", 0);
    assert!(app.drawer);
    click(
        &ctx,
        &mut app,
        760.,
        "Photos · 4 days · Completed with errors",
        0,
    );
    assert_eq!(app.selected, 0);
    assert!(!app.drawer);
    assert!(matches!(app.dialog, Some(Dialog::Message(..))));
    click(&ctx, &mut app, 760., "Done", 0);
    assert!(app.dialog.is_none());
    click(&ctx, &mut app, 760., "Open profiles", 0);
    click(&ctx, &mut app, 760., "Settings", 0);
    assert!(matches!(app.dialog, Some(Dialog::Settings)));
    let before = app.preview.totals();
    click(&ctx, &mut app, 760., "Save", 0);
    assert_eq!(app.preview.totals(), before);
    click(&ctx, &mut app, 1120., "About", 0);
    assert!(matches!(app.dialog, Some(Dialog::About)));
}

#[test]
fn resize_preserves_tab_positions_and_editing_focus() {
    let (ctx, mut app) = desktop();
    app.preview.large = true;
    app.table.jump = Some(500_000. * 26.);
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    click(&ctx, &mut app, 1120., "All files 1000000", 0);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    assert!(app.table.visible.contains(&0));
    click(&ctx, &mut app, 760., "Changes 1000000", 0);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    assert!(
        app.table.visible.contains(&500_000),
        "{:?}",
        app.table.visible
    );

    app.preview.pairs[0].source = "D:/東京/文書/".repeat(12);
    click(&ctx, &mut app, 1120., "Source for pair 1", 0);
    let old = ctx.memory(|m| m.focused()).unwrap();
    let _ = window(
        &ctx,
        &mut app,
        520.,
        440.,
        1.,
        vec![Event::Text("!".into())],
    );
    assert_eq!(ctx.memory(|m| m.focused()), Some(old));
    let source = &app.preview.pairs[0].source;
    assert!(source.contains('!'));
    assert_eq!(source.replace('!', ""), "D:/東京/文書/".repeat(12));
}

#[test]
fn drag_handles_resize_independently() {
    let (ctx, mut app) = desktop();
    app.preview
        .pairs
        .extend([sample::Pair::default(), sample::Pair::default()]);
    let drag = |app: &mut Desktop, x, y, delta| {
        let start = egui::pos2(x, y);
        let end = start + delta;
        let pointer = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for events in [
            vec![],
            vec![Event::PointerMoved(start), pointer(start, true)],
            vec![Event::PointerMoved(end)],
            vec![pointer(end, false)],
        ] {
            let _ = window(&ctx, app, 1120., 660., 1., events);
        }
    };
    drag(&mut app, 704., 146., vec2(0., 34.));
    assert_eq!(app.pairs_height, 96.);
    drag(&mut app, 666., 273., vec2(-20., 0.));
    assert_eq!(app.table.split, -20.);
    drag(&mut app, 288., 300., vec2(30., 0.));
    assert_eq!(app.sidebar_width, 318.);
    assert_eq!(app.pairs_height, 96.);
    assert_eq!(app.table.split, -20.);
}
