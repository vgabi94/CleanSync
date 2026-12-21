use super::*;
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Role, Theme};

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
    let mut preview = PairPreview::default();
    for scale in [1., 1.5, 2.] {
        for theme in [Theme::Light, Theme::Dark] {
            let frame = render_ui(&ctx, input(scale, theme), |ui| {
                assert_eq!(ui.visuals().dark_mode, theme == Theme::Dark);
                let width = ui.available_width();
                preview.show(ui);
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
