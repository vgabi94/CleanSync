use eframe::egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Theme,
    ThemePreference, vec2,
};

const REGULAR: &str = "IBM Plex Sans";
const BOLD: &str = "IBM Plex Sans Bold";
const FALLBACK: &str = "Droid Sans Fallback";
pub const CONTROL_HEIGHT: f32 = 28.0;

pub const GPL_LICENSE: &str = include_str!("../../../LICENSE");
pub const COPYRIGHT: &str = "Copyright (C) 2026 Gabriel-Eugen Vaduva.";
pub const LICENSE_SUMMARY: &str = "GNU General Public License v3.0 or later";

pub const LICENSES: [(&str, &str); 2] = [
    (
        REGULAR,
        include_str!("../../../assets/fonts/IBM-Plex-OFL.txt"),
    ),
    (
        FALLBACK,
        include_str!("../../../assets/fonts/Droid-NOTICE.txt"),
    ),
];

pub fn platform_label() -> String {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "Windows x64".into(),
        ("windows", "aarch64") => "Windows ARM64".into(),
        ("linux", "x86_64") => "Linux x64".into(),
        ("linux", "aarch64") => "Linux ARM64".into(),
        ("macos", "aarch64") => "macOS Apple Silicon".into(),
        ("macos", "x86_64") => "macOS Intel".into(),
        (os, arch) => format!("{os} {arch}"),
    }
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    for (name, bytes) in [
        (
            REGULAR,
            include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf").as_slice(),
        ),
        (
            BOLD,
            include_bytes!("../../../assets/fonts/IBMPlexSans-Bold.ttf").as_slice(),
        ),
        (
            FALLBACK,
            include_bytes!("../../../assets/fonts/DroidSansFallbackFull.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
    }
    for (family, face) in [
        (FontFamily::Proportional, REGULAR),
        (FontFamily::Monospace, REGULAR),
        (bold(15.0).family, BOLD),
    ] {
        fonts
            .families
            .insert(family, vec![face.into(), FALLBACK.into()]);
    }
    fonts
}

pub fn install(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(ThemePreference::System);
    for theme in [Theme::Light, Theme::Dark] {
        let color = |light: u32, dark: u32| {
            let [_, r, g, b] = if theme == Theme::Light { light } else { dark }.to_be_bytes();
            Color32::from_rgb(r, g, b)
        };
        let text = color(0x203249, 0xe7eef8);
        let accent = color(0x165bd4, 0x89baff);
        let border = color(0xc9d5e4, 0x42546c);
        let surface = color(0xffffff, 0x19283b);
        let tint = color(0xeaf2ff, 0x253e60);
        ctx.style_mut_of(theme, |style| {
            style.text_styles.extend([
                (TextStyle::Small, FontId::proportional(13.0)),
                (TextStyle::Body, FontId::proportional(15.0)),
                (TextStyle::Button, FontId::proportional(14.0)),
                (TextStyle::Heading, bold(18.0)),
            ]);
            style.animation_time = 0.06;
            let spacing = &mut style.spacing;
            spacing.interact_size = vec2(CONTROL_HEIGHT, CONTROL_HEIGHT);
            spacing.item_spacing = vec2(8.0, 6.0);
            spacing.button_padding = vec2(10.0, 4.0);
            spacing.icon_width = 16.0;
            spacing.icon_width_inner = 9.0;
            let v = &mut style.visuals;
            v.panel_fill = color(0xf1f5fa, 0x101b2b);
            v.window_fill = surface;
            v.window_stroke = Stroke::new(1.0, border);
            v.extreme_bg_color = color(0xffffff, 0x101b2b);
            v.weak_text_color = Some(color(0x506782, 0xa9bad1));
            v.error_fg_color = color(0xbe263b, 0xff8a97);
            v.warn_fg_color = color(0x995200, 0xffbf6a);
            v.hyperlink_color = accent;
            v.selection.bg_fill = color(0xcde1ff, 0x314f78);
            v.selection.stroke = Stroke::new(1.5, accent);
            let w = &mut v.widgets;
            for (widget, fill, outline) in [
                (&mut w.noninteractive, surface, border),
                (&mut w.inactive, surface, border),
                (&mut w.hovered, tint, accent),
                (&mut w.active, v.selection.bg_fill, accent),
                (&mut w.open, tint, accent),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.0, outline);
                widget.fg_stroke = Stroke::new(1.5, text);
                widget.corner_radius = 5.into();
                widget.expansion = 0.0;
            }
        });
    }
}
