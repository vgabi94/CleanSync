use eframe::egui::{
    Align2, Atom, Button, ComboBox, Margin, Response, Role, Shape, Stroke, TextEdit,
    ThemePreference, Ui, Vec2, WidgetInfo, vec2,
};

use crate::theme::CONTROL_HEIGHT;

#[derive(Clone, Copy)]
pub enum Icon {
    Folder,
    Appearance,
    Book,
    Back,
}

impl Icon {
    /// Each icon is drawn in logical points and inherits its button's state.
    pub fn atom(self) -> Atom<'static> {
        Atom::paint(Vec2::splat(16.0), move |ui, args| {
            let paint = ui.painter();
            let stroke = Stroke::new(1.5, args.fallback_text_color);
            let point = |x, y| args.rect.min + vec2(x, y);
            let line = |points: &[(f32, f32)]| {
                paint.add(Shape::line(
                    points.iter().map(|&(x, y)| point(x, y)).collect(),
                    stroke,
                ));
            };
            match self {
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
        })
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

/// The caller owns the value. Cancelling the native dialog leaves it untouched.
pub fn folder_field(ui: &mut Ui, label: &str, path: &mut String) -> Response {
    let gap = ui.spacing().item_spacing.x;
    let width = (ui.available_width() - gap - CONTROL_HEIGHT).max(0.);
    let mut edit = ui.add_sized(
        [width, CONTROL_HEIGHT],
        TextEdit::singleline(path)
            .hint_text("Choose a folder")
            .margin(Margin::symmetric(8, 3))
            .align(Align2::LEFT_CENTER)
            .desired_width(width),
    );
    let browse = icon_button(ui, Icon::Folder, &format!("Browse for {label}"));
    if browse.clicked()
        && let Some(folder) = rfd::FileDialog::new().set_title(label).pick_folder()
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
