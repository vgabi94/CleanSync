use crate::theme::bold;
use eframe::egui::{
    Align, Align2, Color32, CursorIcon, FontId, Layout, Rect, Response, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

pub const MIN_WORK: f32 = 708.;
pub const SIDEBAR: f32 = 288.;
pub const PAD: f32 = 24.;
pub const BUTTON: f32 = 130.;

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(0.), h.max(0.)))
}
pub fn band(r: Rect, y: f32, h: f32) -> Rect {
    rect(r.left(), y, r.width(), h)
}
pub fn child(ui: &mut Ui, r: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    child
}
pub fn color(ui: &Ui, light: u32, dark: u32) -> Color32 {
    let [_, r, g, b] = if ui.visuals().dark_mode { dark } else { light }.to_be_bytes();
    Color32::from_rgb(r, g, b)
}
pub fn accent(ui: &Ui) -> Color32 {
    ui.visuals().hyperlink_color
}
pub fn muted(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}
pub fn ink(ui: &Ui) -> Color32 {
    ui.visuals().text_color()
}
pub fn tint(ui: &Ui) -> Color32 {
    color(ui, 0xecf3ff, 0x263e60)
}
pub fn rule(ui: &Ui, r: Rect) {
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        Stroke::new(1., color(ui, 0xe5edf6, 0x304057)),
    );
}

pub fn text(ui: &Ui, r: Rect, align: Align2, label: &str, font: FontId, color: Color32) {
    let anchor = align.pos_in_rect(&r);
    ui.painter()
        .with_clip_rect(r.intersect(ui.clip_rect()))
        .text(anchor, align, label, font, color);
}
pub fn title(ui: &Ui, r: Rect, label: &str, size: f32, color: Color32) {
    text(ui, r, Align2::LEFT_CENTER, label, bold(size), color);
}
pub fn tip(response: &Response, label: &str) {
    if response.has_focus() && !response.hovered() {
        response.show_tooltip_text(label);
    } else if response.hovered() {
        response.clone().on_hover_text(label);
    }
}

pub fn hit(ui: &mut Ui, r: Rect, role: Role, label: &str) -> Response {
    let resp = ui
        .allocate_rect(r, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let enabled = resp.enabled();
    resp.widget_info(|| WidgetInfo::labeled(role, enabled, label));
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(r, 4, Stroke::new(1.5, accent(ui)), StrokeKind::Inside);
    }
    resp
}

pub fn splitter(ui: &mut Ui, r: Rect, vertical: bool, id: &str) -> f32 {
    let response = ui
        .interact(r, ui.scope_id().with(id), Sense::drag())
        .on_hover_cursor(if vertical {
            CursorIcon::ResizeHorizontal
        } else {
            CursorIcon::ResizeVertical
        });
    if response.hovered() || response.dragged() {
        let stroke = Stroke::new(1., accent(ui));
        if vertical {
            ui.painter().vline(r.center().x, r.y_range(), stroke);
        } else {
            ui.painter().hline(r.x_range(), r.center().y, stroke);
        }
    }
    // A move and a press can arrive in one frame. Ignore travel before the press.
    let delta = if response.drag_started() {
        response.total_drag_delta().unwrap_or_default()
    } else {
        response.drag_delta()
    };
    if vertical { delta.x } else { delta.y }
}

pub fn fit(ui: &Ui, value: &str, font: &FontId, width: f32) -> String {
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if measure(value) <= width {
        return value.to_string();
    }
    let chars: Vec<_> = value.chars().collect();
    let candidate = |n: usize| {
        let start = n.div_ceil(3);
        chars[..start]
            .iter()
            .chain([&'…'])
            .chain(&chars[chars.len() - (n - start)..])
            .collect::<String>()
    };
    let mut kept = 0;
    let mut end = chars.len();
    while kept + 1 < end {
        let mid = (kept + end) / 2;
        if measure(&candidate(mid)) <= width {
            kept = mid;
        } else {
            end = mid;
        }
    }
    candidate(kept)
}
