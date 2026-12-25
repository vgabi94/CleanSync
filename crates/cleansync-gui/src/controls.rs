use eframe::egui::{
    Align2, Atom, Button, ComboBox, Margin, Response, Role, Shape, Stroke, TextEdit,
    ThemePreference, Ui, Vec2, WidgetInfo, vec2,
};

use crate::theme::CONTROL_HEIGHT;
use eframe::egui::{Color32, Pos2, Rect, StrokeKind};

#[derive(Clone, Copy)]
pub enum Icon {
    Folder,
    Appearance,
    Book,
    Back,
    Menu,
    Close,
    Plus,
    Settings,
    Info,
    History,
    Compare,
    Sync,
    FilePlus,
    Right,
    TwoWay,
    Sliders,
    ExpandAll,
    CollapseAll,
    Filter,
    File,
    Up,
    Expanded,
    Collapsed,
    Edit,
    Delete,
    Equal,
    Warning,
    Success,
    Error,
    Dash,
    Pause,
    Play,
}

impl Icon {
    /// Each icon is drawn in logical points and inherits its button's state.
    pub fn atom(self) -> Atom<'static> {
        Atom::paint(Vec2::splat(16.0), move |ui, args| {
            self.draw(ui, args.rect.center(), args.fallback_text_color);
        })
    }

    pub fn draw(self, ui: &Ui, center: Pos2, color: Color32) {
        let paint = ui.painter();
        let stroke = Stroke::new(1.5, color);
        let point = |x, y| center + vec2(x - 8., y - 8.);
        let line = |points: &[(f32, f32)]| {
            paint.add(Shape::line(
                points.iter().map(|&(x, y)| point(x, y)).collect(),
                stroke,
            ));
        };
        match self {
            Self::Up => line(&[(2., 11.), (8., 5.), (14., 11.)]),
            Self::Menu => {
                for y in [3., 8., 13.] {
                    line(&[(0., y), (16., y)])
                }
            }
            Self::Close => {
                line(&[(2., 2.), (14., 14.)]);
                line(&[(2., 14.), (14., 2.)]);
            }
            Self::Plus => {
                line(&[(2., 8.), (14., 8.)]);
                line(&[(8., 2.), (8., 14.)]);
            }
            Self::Settings => {
                let teeth = (0..=32)
                    .map(|i| {
                        let r = if (i + 1) % 4 < 2 { 8.5 } else { 6.1 };
                        let a = (i as f32 + 0.5) * std::f32::consts::TAU / 32.;
                        center + Vec2::angled(a) * r
                    })
                    .collect();
                paint.add(Shape::line(teeth, stroke));
                paint.circle_stroke(center, 2.5, stroke);
            }
            Self::Info => {
                paint.circle_stroke(center, 7., stroke);
                paint.circle_filled(point(8., 5.), 1., color);
                line(&[(8., 7.), (8., 12.)]);
            }
            Self::History => {
                paint.circle_stroke(center, 7., stroke);
                line(&[(8., 4.), (8., 8.5), (11., 10.)]);
            }
            Self::Compare => {
                paint.circle_stroke(point(6., 6.), 5.5, stroke);
                line(&[(10., 10.), (16., 16.)]);
            }
            Self::Sync => {
                for start in [-2.8, 0.34] {
                    paint.add(Shape::line(
                        (0..=14)
                            .map(|i| center + Vec2::angled(start + i as f32 * 0.16) * 7.5)
                            .collect(),
                        stroke,
                    ));
                }
                line(&[(15., 0.), (15., 5.), (10., 5.)]);
                line(&[(1., 16.), (1., 11.), (6., 11.)]);
            }
            Self::FilePlus => {
                line(&[
                    (2., 1.),
                    (10., 1.),
                    (14., 5.),
                    (14., 15.),
                    (2., 15.),
                    (2., 1.),
                ]);
                line(&[(10., 1.), (10., 5.), (14., 5.)]);
                line(&[(5., 10.), (11., 10.)]);
                line(&[(8., 7.), (8., 13.)]);
            }
            Self::Right => {
                line(&[(1., 8.), (15., 8.)]);
                line(&[(10., 3.), (15., 8.), (10., 13.)]);
            }
            Self::TwoWay => {
                line(&[(2., 5.), (14., 5.)]);
                line(&[(10.5, 2.), (14., 5.), (10.5, 8.)]);
                line(&[(14., 11.), (2., 11.)]);
                line(&[(5.5, 8.), (2., 11.), (5.5, 14.)]);
            }
            Self::Sliders => {
                line(&[(1., 4.), (4., 4.)]);
                line(&[(9., 4.), (15., 4.)]);
                paint.circle_stroke(point(6.5, 4.), 2., stroke);
                line(&[(1., 12.), (7., 12.)]);
                line(&[(12., 12.), (15., 12.)]);
                paint.circle_stroke(point(9.5, 12.), 2., stroke);
            }
            Self::ExpandAll => {
                line(&[(4., 6.5), (8., 2.5), (12., 6.5)]);
                line(&[(4., 9.5), (8., 13.5), (12., 9.5)]);
            }
            Self::CollapseAll => {
                line(&[(4., 2.5), (8., 6.5), (12., 2.5)]);
                line(&[(4., 13.5), (8., 9.5), (12., 13.5)]);
            }
            Self::Filter => line(&[
                (0., 1.),
                (16., 1.),
                (10., 8.),
                (10., 13.),
                (6., 15.),
                (6., 8.),
                (0., 1.),
            ]),
            Self::File => {
                line(&[
                    (2., 1.),
                    (10., 1.),
                    (14., 5.),
                    (14., 15.),
                    (2., 15.),
                    (2., 1.),
                ]);
                line(&[(10., 1.), (10., 5.), (14., 5.)]);
            }
            Self::Expanded => line(&[(4., 6.), (8., 10.), (12., 6.)]),
            Self::Collapsed => line(&[(6., 4.), (10., 8.), (6., 12.)]),
            Self::Edit => {
                line(&[
                    (1., 15.),
                    (2., 11.),
                    (12., 1.),
                    (15., 4.),
                    (5., 14.),
                    (1., 15.),
                    (15., 15.),
                ]);
                line(&[(9., 4.), (12., 7.)]);
            }
            Self::Delete => {
                line(&[(1., 4.), (15., 4.)]);
                line(&[(5., 4.), (5., 1.), (11., 1.), (11., 4.)]);
                paint.rect_stroke(
                    Rect::from_min_max(point(3., 4.), point(13., 15.)),
                    1,
                    stroke,
                    StrokeKind::Middle,
                );
                for x in [6., 10.] {
                    line(&[(x, 6.), (x, 13.)]);
                }
            }
            Self::Dash => line(&[(3., 8.), (13., 8.)]),
            Self::Pause => {
                line(&[(5., 2.), (5., 14.)]);
                line(&[(11., 2.), (11., 14.)]);
            }
            Self::Play => line(&[(4., 2.), (13., 8.), (4., 14.), (4., 2.)]),
            Self::Equal => {
                line(&[(2., 6.), (14., 6.)]);
                line(&[(2., 10.), (14., 10.)]);
            }
            Self::Warning => {
                paint.add(Shape::convex_polygon(
                    vec![point(8., 0.), point(17., 16.), point(-1., 16.)],
                    Color32::from_rgb(248, 171, 24),
                    Stroke::NONE,
                ));
                paint.line_segment(
                    [point(8., 6.), point(8., 10.)],
                    Stroke::new(1.6, Color32::BLACK),
                );
                paint.circle_filled(point(8., 13.), 0.95, Color32::BLACK);
            }
            Self::Success | Self::Error => {
                let ok = matches!(self, Self::Success);
                paint.circle_filled(
                    center,
                    9.,
                    if ok {
                        Color32::from_rgb(0, 132, 90)
                    } else {
                        Color32::from_rgb(218, 33, 60)
                    },
                );
                let white = Stroke::new(1.8, Color32::WHITE);
                if ok {
                    paint.add(Shape::line(
                        vec![point(3.5, 8.), point(7., 11.), point(12.5, 5.)],
                        white,
                    ));
                } else {
                    paint.line_segment([point(5., 5.), point(11., 11.)], white);
                    paint.line_segment([point(5., 11.), point(11., 5.)], white);
                }
            }
            Self::Folder => {
                line(&[
                    (1., 13.),
                    (1., 3.),
                    (6., 3.),
                    (8., 5.),
                    (13., 5.),
                    (13., 7.),
                ]);
                line(&[(1., 13.), (3., 7.), (15., 7.), (13., 13.), (1., 13.)]);
            }
            Self::Appearance => {
                paint.circle_stroke(point(8., 8.), 6.5, stroke);
                let half = (0..=16)
                    .map(|i| {
                        let angle = std::f32::consts::PI * i as f32 / 16.;
                        point(8. + 6.5 * angle.sin(), 8. + 6.5 * angle.cos())
                    })
                    .collect();
                paint.add(Shape::convex_polygon(half, stroke.color, Stroke::NONE));
            }
            Self::Book => {
                line(&[
                    (1., 3.),
                    (5., 3.),
                    (8., 4.5),
                    (11., 3.),
                    (15., 3.),
                    (15., 12.),
                    (11., 12.),
                    (8., 13.5),
                    (5., 12.),
                    (1., 12.),
                    (1., 3.),
                ]);
                line(&[(8., 4.5), (8., 13.5)]);
            }
            Self::Back => {
                line(&[(7., 2.5), (1.5, 8.), (7., 13.5)]);
                line(&[(1.5, 8.), (15., 8.)]);
            }
        }
    }
}

pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding = Vec2::splat(5.);
            ui.add_sized(Vec2::splat(CONTROL_HEIGHT), Button::new(icon.atom()))
        })
        .inner;
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    if response.has_focus() && !response.hovered() {
        response.show_tooltip_text(label);
    }
    response.on_hover_text(label)
}

pub fn appearance(ui: &mut Ui) -> Response {
    let mut selected = ui.ctx().options(|opts| opts.theme_preference);
    let response = ComboBox::from_id_salt("appearance")
        .selected_text((Icon::Appearance.atom(), format!("{selected:?}")))
        .width(116.)
        .show_ui(ui, |ui| {
            for theme in [
                ThemePreference::System,
                ThemePreference::Light,
                ThemePreference::Dark,
            ] {
                if ui
                    .selectable_value(&mut selected, theme, format!("{theme:?}"))
                    .changed()
                {
                    ui.ctx().set_theme(theme);
                }
            }
        })
        .response;
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label("Appearance"));
    response.on_hover_text("Appearance")
}

pub type Picker = fn(&str) -> Option<std::path::PathBuf>;

pub fn pick_folder(label: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().set_title(label).pick_folder()
}

/// Open a file with the program the system uses for it.
pub fn open_file(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is null-terminated and outlives the call. The other
        // pointers may be null.
        let code = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        } as usize;
        // Values up to 32 are error codes.
        if code > 32 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut child = std::process::Command::new(opener).arg(path).spawn()?;
        // Collect the exit status so no finished process is left behind.
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// The caller owns the value. Cancelling the native dialog leaves it untouched.
pub fn folder_field(ui: &mut Ui, label: &str, path: &mut String, picker: Picker) -> Response {
    let gap = ui.spacing().item_spacing.x;
    let width = (ui.available_width() - gap - CONTROL_HEIGHT).max(0.);
    // Keep the real value in the editor and accessibility tree, even when
    // painting a shortened path between edits.
    let id = ui.next_auto_id().with("folder path");
    let font = eframe::egui::FontId::proportional(14.);
    let display = (!path.is_empty() && !ui.memory(|m| m.has_focus(id)))
        .then(|| crate::layout::fit(ui, path, &font, width - 16.))
        .filter(|shown| shown != path);
    let color = ui.visuals().text_color();
    let mut edit = ui.add_sized(
        [width, CONTROL_HEIGHT],
        TextEdit::singleline(path)
            .id(id)
            .font(font.clone())
            .text_color(if display.is_some() {
                Color32::TRANSPARENT
            } else {
                color
            })
            .hint_text("Choose a folder")
            .margin(Margin::symmetric(8, 3))
            .align(Align2::LEFT_CENTER)
            .desired_width(width),
    );
    if let Some(shown) = display {
        crate::layout::text(
            ui,
            edit.rect.shrink2(vec2(8., 0.)),
            Align2::LEFT_CENTER,
            &shown,
            font,
            color,
        );
    }
    let browse = icon_button(ui, Icon::Folder, &format!("Browse for {label}"));
    if browse.clicked()
        && let Some(folder) = picker(label)
    {
        match folder.into_os_string().into_string() {
            Ok(value) => {
                *path = value;
                edit.mark_changed();
            }
            Err(_) => {
                rfd::MessageDialog::new()
                    .set_title("Unsupported folder name")
                    .set_description("CleanSync requires a UTF-8 folder path.")
                    .set_level(rfd::MessageLevel::Error)
                    .show();
            }
        }
    }
    edit
}
