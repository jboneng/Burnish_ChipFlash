//! Small vector icons drawn with lines, so no icon font is needed.

use eframe::egui::{self, pos2, vec2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Vec2};

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    New,
    Open,
    Save,
    Detect,
    Read,
    Write,
    Erase,
    Blank,
    Verify,
    Unlock,
    Status,
    Stop,
    Search,
    Dot,
    Warning,
}

/// Draw `icon` inside `r` (about 16x16 points).
pub fn paint(p: &Painter, icon: Icon, r: Rect, color: Color32) {
    let s = Stroke::new(1.6, color);
    let at = |x: f32, y: f32| pos2(r.left() + x * r.width() / 16.0, r.top() + y * r.height() / 16.0);
    let line = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s);
    };
    match icon {
        Icon::New => {
            line(&[(3.0, 1.5), (10.0, 1.5), (13.5, 5.0), (13.5, 14.5), (3.0, 14.5), (3.0, 1.5)]);
            line(&[(10.0, 1.5), (10.0, 5.0), (13.5, 5.0)]);
        }
        Icon::Open => {
            line(&[(1.5, 13.5), (1.5, 3.0), (6.0, 3.0), (7.5, 4.5), (13.0, 4.5), (13.0, 7.0)]);
            line(&[(1.5, 13.5), (4.0, 7.0), (15.0, 7.0), (12.5, 13.5), (1.5, 13.5)]);
        }
        Icon::Save => {
            line(&[(2.0, 2.0), (12.0, 2.0), (14.0, 4.0), (14.0, 14.0), (2.0, 14.0), (2.0, 2.0)]);
            line(&[(5.0, 2.0), (5.0, 6.0), (11.0, 6.0), (11.0, 2.0)]);
            line(&[(4.5, 14.0), (4.5, 9.5), (11.5, 9.5), (11.5, 14.0)]);
        }
        Icon::Detect => {
            // chip with a signal
            line(&[(4.0, 4.0), (12.0, 4.0), (12.0, 12.0), (4.0, 12.0), (4.0, 4.0)]);
            for y in [6.0, 8.0, 10.0] {
                line(&[(1.5, y), (4.0, y)]);
                line(&[(12.0, y), (14.5, y)]);
            }
            p.circle_filled(at(6.0, 6.0), 1.0, color);
        }
        Icon::Read => {
            line(&[(8.0, 1.5), (8.0, 10.0)]);
            line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)]);
            line(&[(2.0, 11.0), (2.0, 14.5), (14.0, 14.5), (14.0, 11.0)]);
        }
        Icon::Write => {
            line(&[(8.0, 11.0), (8.0, 1.5)]);
            line(&[(4.5, 5.0), (8.0, 1.5), (11.5, 5.0)]);
            line(&[(2.0, 11.0), (2.0, 14.5), (14.0, 14.5), (14.0, 11.0)]);
        }
        Icon::Erase => {
            line(&[(2.0, 4.0), (14.0, 4.0)]);
            line(&[(6.0, 4.0), (6.0, 2.0), (10.0, 2.0), (10.0, 4.0)]);
            line(&[(3.5, 4.0), (4.5, 14.5), (11.5, 14.5), (12.5, 4.0)]);
            line(&[(6.5, 7.0), (6.5, 12.0)]);
            line(&[(9.5, 7.0), (9.5, 12.0)]);
        }
        Icon::Blank => {
            p.rect_stroke(Rect::from_min_max(at(2.5, 2.5), at(13.5, 13.5)), 2.0, s, StrokeKind::Middle);
        }
        Icon::Verify => {
            line(&[(2.0, 8.5), (6.0, 12.5), (14.0, 3.5)]);
        }
        Icon::Unlock => {
            p.rect_stroke(Rect::from_min_max(at(2.5, 7.0), at(13.5, 14.5)), 1.5, s, StrokeKind::Middle);
            line(&[(5.0, 7.0), (5.0, 4.5), (6.0, 2.5), (8.0, 1.5), (10.0, 2.5), (11.0, 4.0)]);
            p.circle_filled(at(8.0, 10.5), 1.2, color);
        }
        Icon::Status => {
            for (i, y) in [3.5f32, 8.0, 12.5].iter().enumerate() {
                line(&[(1.5, *y), (14.5, *y)]);
                let x = [10.0, 5.0, 8.5][i];
                p.circle_filled(at(x, *y), 2.2, color);
            }
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_min_max(at(3.5, 3.5), at(12.5, 12.5)), 2.0, color);
        }
        Icon::Search => {
            p.circle_stroke(at(6.5, 6.5), r.width() * 4.5 / 16.0, s);
            line(&[(10.0, 10.0), (14.5, 14.5)]);
        }
        Icon::Dot => {
            p.circle_filled(r.center(), r.width() * 0.28, color);
        }
        Icon::Warning => {
            line(&[(8.0, 1.5), (15.0, 14.5), (1.0, 14.5), (8.0, 1.5)]);
            line(&[(8.0, 6.0), (8.0, 10.0)]);
            p.circle_filled(at(8.0, 12.3), 0.9, color);
        }
    }
}

/// A button with an icon and a label.
pub fn button(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, height: f32) -> Response {
    button_colored(ui, icon, text, enabled, height, None)
}

/// Like [`button`], but at least `width` wide with the content centred.
pub fn button_wide(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, height: f32, width: f32) -> Response {
    draw_button(ui, icon, text, enabled, height, None, width)
}

pub fn button_colored(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, height: f32, fill: Option<Color32>) -> Response {
    draw_button(ui, icon, text, enabled, height, fill, 0.0)
}

fn draw_button(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool, height: f32, fill: Option<Color32>, min_width: f32) -> Response {
    let font = FontId::proportional(14.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let icon_size = 16.0;
    let pad = 11.0;
    let gap = if text.is_empty() { 0.0 } else { 7.0 };
    let content = icon_size + gap + galley.size().x;
    let size = vec2((pad * 2.0 + content).max(min_width), height);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let vis = if enabled { *ui.style().interact(&resp) } else { ui.visuals().widgets.noninteractive };
        let bg = fill.unwrap_or(if enabled { vis.weak_bg_fill } else { ui.visuals().widgets.inactive.weak_bg_fill.gamma_multiply(0.5) });
        let bg = if enabled && fill.is_some() && resp.hovered() { bg.gamma_multiply(1.15) } else { bg };
        ui.painter().rect(rect, 6.0, bg, vis.bg_stroke, StrokeKind::Inside);
        let color = if !enabled {
            ui.visuals().weak_text_color().gamma_multiply(0.6)
        } else if fill.is_some() {
            Color32::WHITE
        } else {
            vis.text_color()
        };
        let left = rect.center().x - content / 2.0;
        let ir = Rect::from_min_size(pos2(left, rect.center().y - icon_size / 2.0), Vec2::splat(icon_size));
        paint(ui.painter(), icon, ir, color);
        let tp = Pos2::new(ir.right() + gap, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(tp, galley, color);
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// An icon followed by text, inline.
pub fn label(ui: &mut egui::Ui, icon: Icon, color: Color32, text: impl Into<egui::RichText>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        paint(ui.painter(), icon, r, color);
        ui.label(text.into());
    });
}
