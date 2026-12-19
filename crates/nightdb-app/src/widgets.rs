//! Small painted widgets and vector icons (drawn with the painter so they never depend on font glyphs).
use crate::fonts::semibold;
use crate::theme::{Palette, Radius, Space, TextSize};
use nightdb_core::model::{DbKind, TypeClass};
use egui::{
    Color32, CursorIcon, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Ui, pos2, vec2,
};

#[derive(Clone, Copy)]
pub enum Icon {
    Plus,
    Close,
    Refresh,
    Search,
    Database,
    Table,
    View,
    ViewOff,
    Sql,
    Columns,
    Filter,
    Copy,
    Check,
    Discard,
    Sun,
    Moon,
    ThemeSystem,
    Theme,
    Settings,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    ChevronsLeft,
    ChevronsRight,
    Minus,
    Terminal,
    Link,
    Play,
    Key,
    ArrowUp,
    ArrowDown,
    Stop,
    Trash,
    Download,
    Folder,
    History,
    Save,
    Function,
    Trigger,
    Info,
    StarFilled,
    Sort,
    More,
    ExpandAll,
    CollapseAll,
    DockSide,
    DockBelow,
    Maximize,
    Format,
}

/// Paint a crisp 16x16 vector icon centered in `rect`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = Stroke::new(1.4, color);
    let thin = Stroke::new(1.2, color);
    let at = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), s));
    };
    let arc = |cx: f32, cy: f32, radius: f32, from: f32, to: f32| {
        let points: Vec<Pos2> = (0..=24)
            .map(|i| {
                let a = (from + (to - from) * i as f32 / 24.0).to_radians();
                at(cx + radius * a.cos(), cy + radius * a.sin())
            })
            .collect();
        painter.add(Shape::line(points, s));
    };

    match icon {
        Icon::Plus => {
            line(&[(-4.5, 0.0), (4.5, 0.0)]);
            line(&[(0.0, -4.5), (0.0, 4.5)]);
        }
        Icon::Close => {
            line(&[(-3.8, -3.8), (3.8, 3.8)]);
            line(&[(3.8, -3.8), (-3.8, 3.8)]);
        }
        Icon::Refresh => {
            arc(0.0, 0.0, 4.8, -30.0, 270.0);
            line(&[(4.5, -5.8), (4.5, -2.0), (0.8, -2.0)]);
        }
        Icon::Search => {
            painter.circle_stroke(at(-1.2, -1.2), 3.8, s);
            line(&[(1.6, 1.6), (5.0, 5.0)]);
        }
        Icon::Database => {
            // Cylinder top & body
            painter.rect_stroke(
                Rect::from_min_max(at(-4.5, -4.5), at(4.5, 4.5)),
                2.5,
                thin,
                StrokeKind::Middle,
            );
            line(&[(-4.5, -1.2), (4.5, -1.2)]);
            line(&[(-4.5, 1.8), (4.5, 1.8)]);
        }
        Icon::Table => {
            painter.rect_stroke(
                Rect::from_min_max(at(-5.2, -4.2), at(5.2, 4.2)),
                1.5,
                thin,
                StrokeKind::Middle,
            );
            line(&[(-5.2, -1.2), (5.2, -1.2)]);
            line(&[(-1.0, -1.2), (-1.0, 4.2)]);
        }
        Icon::View => {
            arc(0.0, 2.0, 5.5, 215.0, 325.0);
            arc(0.0, -2.0, 5.5, 35.0, 145.0);
            painter.circle_filled(c, 1.8, color);
        }
        Icon::ViewOff => {
            arc(0.0, 2.0, 5.5, 215.0, 325.0);
            arc(0.0, -2.0, 5.5, 35.0, 145.0);
            painter.circle_filled(c, 1.8, color);
            line(&[(-4.5, 4.5), (4.5, -4.5)]);
        }
        Icon::Sql => {
            painter.add(Shape::closed_line(
                vec![at(-5.5, -4.0), at(5.5, -4.0), at(5.5, 4.0), at(-5.5, 4.0)],
                thin,
            ));
            line(&[(-3.2, -1.5), (-1.0, 0.0), (-3.2, 1.5)]);
            line(&[(0.4, 1.6), (3.2, 1.6)]);
        }
        Icon::Columns => {
            painter.rect_stroke(
                Rect::from_min_max(at(-5.0, -4.2), at(5.0, 4.2)),
                1.5,
                thin,
                StrokeKind::Middle,
            );
            line(&[(-1.6, -4.2), (-1.6, 4.2)]);
            line(&[(1.7, -4.2), (1.7, 4.2)]);
        }
        Icon::Filter => {
            painter.add(Shape::closed_line(
                vec![
                    at(-5.0, -4.0),
                    at(5.0, -4.0),
                    at(1.2, 0.5),
                    at(1.2, 4.5),
                    at(-1.2, 3.5),
                    at(-1.2, 0.5),
                ],
                thin,
            ));
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(at(-2.2, -2.2), at(4.5, 4.5)),
                1.2,
                thin,
                StrokeKind::Middle,
            );
            line(&[(-4.5, 2.0), (-4.5, -4.5), (2.0, -4.5)]);
        }
        Icon::Check => {
            line(&[(-4.2, 0.4), (-1.2, 3.4), (4.5, -3.2)]);
        }
        Icon::Discard => {
            line(&[(-2.0, -5.0), (-4.8, -2.2), (-2.0, 0.6)]);
            line(&[(-4.8, -2.2), (1.5, -2.2)]);
            arc(1.5, 1.3, 3.5, -90.0, 90.0);
            line(&[(1.5, 4.8), (-2.0, 4.8)]);
        }
        Icon::Sun => {
            painter.circle_stroke(c, 2.8, s);
            for i in 0..8 {
                let a = (45.0 * i as f32).to_radians();
                line(&[
                    (4.8 * a.cos(), 4.8 * a.sin()),
                    (6.6 * a.cos(), 6.6 * a.sin()),
                ]);
            }
        }
        Icon::Moon => {
            arc(0.0, 0.0, 5.2, 20.0, 250.0);
            arc(3.4, -3.4, 4.8, 66.0, 204.0);
        }
        Icon::ThemeSystem => {
            let r = 5.5;
            painter.circle_stroke(c, r, s);
            let half: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = (90.0 + 180.0 * i as f32 / 16.0).to_radians();
                    at(r * a.cos(), r * a.sin())
                })
                .collect();
            painter.add(Shape::convex_polygon(half, color, Stroke::NONE));
        }
        Icon::Theme => {
            painter.circle_stroke(c, 6.0, s);
            painter.circle_filled(at(-2.2, -1.8), 1.3, color);
            painter.circle_filled(at(2.0, -2.0), 1.3, color);
            painter.circle_filled(at(-2.2, 2.0), 1.3, color);
            painter.circle_filled(at(2.2, 2.0), 1.3, color);
        }
        Icon::Settings => {
            painter.circle_stroke(c, 2.0, s);
            let mut points = Vec::with_capacity(32);
            for i in 0..8 {
                let base = (45.0 * i as f32).to_radians();
                for (offset, radius) in [(-11.0_f32, 4.2), (-8.0, 6.2), (8.0, 6.2), (11.0, 4.2)] {
                    let a = base + offset.to_radians();
                    points.push(at(radius * a.cos(), radius * a.sin()));
                }
            }
            painter.add(Shape::closed_line(points, s));
        }
        Icon::ChevronLeft => line(&[(2.0, -4.0), (-2.0, 0.0), (2.0, 4.0)]),
        Icon::ChevronRight => line(&[(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]),
        Icon::ChevronDown => line(&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]),
        Icon::ChevronUp => line(&[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]),
        Icon::ChevronsLeft => {
            line(&[(0.0, -3.5), (-3.5, 0.0), (0.0, 3.5)]);
            line(&[(3.5, -3.5), (0.0, 0.0), (3.5, 3.5)]);
        }
        Icon::ChevronsRight => {
            line(&[(-3.5, -3.5), (0.0, 0.0), (-3.5, 3.5)]);
            line(&[(0.0, -3.5), (3.5, 0.0), (0.0, 3.5)]);
        }
        Icon::Minus => {
            line(&[(-4.5, 0.0), (4.5, 0.0)]);
        }
        Icon::Terminal => {
            painter.add(Shape::closed_line(
                vec![at(-5.2, -3.8), at(5.2, -3.8), at(5.2, 3.8), at(-5.2, 3.8)],
                thin,
            ));
            line(&[(-3.0, -1.4), (-1.0, 0.0), (-3.0, 1.4)]);
            line(&[(0.2, 1.6), (3.0, 1.6)]);
        }
        Icon::Link => {
            arc(-1.8, 0.0, 2.8, 90.0, 270.0);
            arc(1.8, 0.0, 2.8, -90.0, 90.0);
            line(&[(-2.2, 0.0), (2.2, 0.0)]);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![at(-3.2, -4.4), at(4.4, 0.0), at(-3.2, 4.4)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::ArrowUp => {
            line(&[(0.0, 4.5), (0.0, -4.5)]);
            line(&[(-3.2, -1.3), (0.0, -4.5), (3.2, -1.3)]);
        }
        Icon::ArrowDown => {
            line(&[(0.0, -4.5), (0.0, 4.5)]);
            line(&[(-3.2, 1.3), (0.0, 4.5), (3.2, 1.3)]);
        }
        Icon::Stop => {
            painter.rect_filled(Rect::from_min_max(at(-3.5, -3.5), at(3.5, 3.5)), 1.0, color);
        }
        Icon::Trash => {
            line(&[(-4.8, -3.0), (4.8, -3.0)]);
            line(&[(-1.8, -3.0), (-1.8, -5.0), (1.8, -5.0), (1.8, -3.0)]);
            line(&[(-3.6, -3.0), (-3.0, 5.0), (3.0, 5.0), (3.6, -3.0)]);
        }
        Icon::Download => {
            line(&[(0.0, -5.0), (0.0, 2.0)]);
            line(&[(-3.0, -1.0), (0.0, 2.0), (3.0, -1.0)]);
            line(&[(-4.8, 2.5), (-4.8, 4.8), (4.8, 4.8), (4.8, 2.5)]);
        }
        Icon::Folder => {
            painter.add(Shape::closed_line(
                vec![at(-5.5, -4.0), at(-1.5, -4.0), at(0.0, -2.2), at(5.5, -2.2), at(5.5, 4.2), at(-5.5, 4.2)],
                thin,
            ));
        }
        Icon::History => {
            painter.circle_stroke(c, 5.2, thin);
            line(&[(0.0, -2.8), (0.0, 0.0), (2.4, 1.4)]);
        }
        Icon::Save => {
            painter.add(Shape::closed_line(
                vec![at(-4.8, -4.8), at(2.8, -4.8), at(4.8, -2.8), at(4.8, 4.8), at(-4.8, 4.8)],
                thin,
            ));
            line(&[(-2.4, -4.8), (-2.4, -1.8), (1.8, -1.8), (1.8, -4.8)]);
            line(&[(-2.4, 4.8), (-2.4, 1.6), (2.4, 1.6), (2.4, 4.8)]);
        }
        Icon::Function => {
            line(&[(3.5, -5.0), (1.5, -4.5), (0.5, -2.0), (-1.0, 4.0), (-2.5, 5.0), (-4.0, 4.5)]);
            line(&[(-2.5, -1.0), (2.8, -1.0)]);
        }
        Icon::Trigger => {
            painter.add(Shape::closed_line(
                vec![at(1.0, -5.5), at(-3.8, 1.0), at(-0.4, 1.0), at(-1.2, 5.5), at(3.8, -1.2), at(0.4, -1.2)],
                thin,
            ));
        }
        Icon::Info => {
            painter.circle_stroke(c, 5.4, thin);
            line(&[(0.0, -0.6), (0.0, 3.0)]);
            painter.circle_filled(at(0.0, -2.8), 1.0, color);
        }
        Icon::Key => {
            painter.circle_stroke(at(-2.5, 0.0), 2.3, thin);
            line(&[(-0.2, 0.0), (5.0, 0.0)]);
            line(&[(3.0, 0.0), (3.0, 2.4)]);
            line(&[(4.8, 0.0), (4.8, 2.0)]);
        }
        Icon::StarFilled => {
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let r = if i % 2 == 0 { 5.4 } else { 2.4 };
                let a = (-90.0 + i as f32 * 36.0).to_radians();
                pts.push(at(r * a.cos(), r * a.sin()));
            }
            painter.add(Shape::convex_polygon(pts.clone(), color, Stroke::NONE));
            painter.add(Shape::closed_line(pts, thin));
        }
        Icon::Sort => {
            line(&[(-2.8, 4.0), (-2.8, -4.0)]);
            line(&[(-4.8, -2.0), (-2.8, -4.2), (-0.8, -2.0)]);
            line(&[(2.8, -4.0), (2.8, 4.0)]);
            line(&[(0.8, 2.0), (2.8, 4.2), (4.8, 2.0)]);
        }
        Icon::More => {
            painter.circle_filled(at(-3.8, 0.0), 1.2, color);
            painter.circle_filled(at(0.0, 0.0), 1.2, color);
            painter.circle_filled(at(3.8, 0.0), 1.2, color);
        }
        Icon::ExpandAll => {
            // Double chevrons pointing out (up and down)
            line(&[(-3.5, -1.5), (0.0, -4.8), (3.5, -1.5)]);
            line(&[(-3.5, 1.5), (0.0, 4.8), (3.5, 1.5)]);
        }
        Icon::CollapseAll => {
            // Double chevrons pointing inward
            line(&[(-3.5, -4.5), (0.0, -1.2), (3.5, -4.5)]);
            line(&[(-3.5, 4.5), (0.0, 1.2), (3.5, 4.5)]);
        }
        Icon::DockSide => {
            // Side-by-side split panel icon (right column highlighted)
            let box_rect = Rect::from_center_size(c, vec2(12.0, 10.5));
            painter.rect_stroke(box_rect, 1.5, s, egui::StrokeKind::Inside);
            painter.line_segment([at(0.0, -5.0), at(0.0, 5.0)], thin);
            let right_half = Rect::from_min_max(at(1.2, -3.8), at(4.8, 3.8));
            painter.rect_filled(right_half, 0.8, color.gamma_multiply(0.45));
        }
        Icon::DockBelow => {
            // Stacked top/bottom panel icon (bottom row highlighted)
            let box_rect = Rect::from_center_size(c, vec2(12.0, 10.5));
            painter.rect_stroke(box_rect, 1.5, s, egui::StrokeKind::Inside);
            painter.line_segment([at(-5.8, 0.0), at(5.8, 0.0)], thin);
            let bottom_half = Rect::from_min_max(at(-4.5, 1.2), at(4.5, 3.8));
            painter.rect_filled(bottom_half, 0.8, color.gamma_multiply(0.45));
        }
        Icon::Maximize => {
            // Diagonal expand arrows (top-right and bottom-left)
            line(&[(1.0, -4.5), (4.5, -4.5), (4.5, -1.0)]);
            painter.line_segment([at(1.0, -1.0), at(4.5, -4.5)], s);
            line(&[(-1.0, 4.5), (-4.5, 4.5), (-4.5, 1.0)]);
            painter.line_segment([at(-1.0, 1.0), at(-4.5, 4.5)], s);
        }
        Icon::Format => {
            // Indented code lines (beautify / format)
            painter.line_segment([at(-5.0, -4.0), at(5.0, -4.0)], s);
            painter.line_segment([at(-2.5, -1.3), at(5.0, -1.3)], s);
            painter.line_segment([at(-2.5, 1.3), at(3.5, 1.3)], s);
            painter.line_segment([at(-5.0, 4.0), at(4.0, 4.0)], s);
        }
    }
}

pub trait Pointer {
    fn pointer(self) -> Self;
}

impl Pointer for Response {
    fn pointer(self) -> Self {
        self.on_hover_cursor(CursorIcon::PointingHand)
    }
}

/// Square frameless icon button.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    icon_button_tinted(ui, icon, tooltip, None)
}

pub fn icon_button_tinted(
    ui: &mut Ui,
    icon: Icon,
    tooltip: &str,
    tint: Option<Color32>,
) -> Response {
    let sz = 24.0;
    let (rect, response) = ui.allocate_exact_size(vec2(sz, sz), Sense::click());
    let p = Palette::of(ui);
    let enabled = ui.is_enabled();
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, Radius::MD, p.hover);
        ui.painter()
            .rect_stroke(rect, Radius::MD, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    let color = if !enabled {
        p.text_dim.gamma_multiply(0.45)
    } else {
        tint.unwrap_or(p.text_dim)
    };
    paint_icon(ui.painter(), rect, icon, color);
    if !tooltip.is_empty() {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip));
        response.clone().on_hover_text(tooltip);
    }
    if enabled {
        response.pointer()
    } else {
        response
    }
}

/// Frameless square icon button of custom `size`.
pub fn icon_button_sized(ui: &mut Ui, icon: Icon, tooltip: &str, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let p = Palette::of(ui);
    let enabled = ui.is_enabled();
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, Radius::MD, p.hover);
        ui.painter()
            .rect_stroke(rect, Radius::MD, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
    let color = if !enabled {
        p.text_dim.gamma_multiply(0.45)
    } else {
        p.text_dim
    };
    paint_icon(ui.painter(), rect, icon, color);
    if !tooltip.is_empty() {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip));
        response.clone().on_hover_text(tooltip);
    }
    if enabled {
        response.pointer()
    } else {
        response
    }
}

/// Compact bordered square icon button with a crisply centered vector icon.
pub fn icon_button_bordered(ui: &mut Ui, icon: Icon, tooltip: &str, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let p = Palette::of(ui);
    let enabled = ui.is_enabled();
    let (fill, stroke) = if !enabled {
        (
            p.control.gamma_multiply(0.55),
            Stroke::new(1.0, p.border.gamma_multiply(0.6)),
        )
    } else if response.hovered() {
        (p.hover, Stroke::new(1.0, p.accent.gamma_multiply(0.55)))
    } else {
        (p.control, Stroke::new(1.0, p.border))
    };
    ui.painter()
        .rect(rect, Radius::SM, fill, stroke, StrokeKind::Inside);
    let color = if !enabled {
        p.text_dim.gamma_multiply(0.45)
    } else if response.hovered() {
        p.text
    } else {
        p.text_dim
    };
    paint_icon(ui.painter(), rect, icon, color);
    if !tooltip.is_empty() {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip));
        response.clone().on_hover_text(tooltip);
    }
    if enabled {
        response.pointer()
    } else {
        response
    }
}

/// Button with a leading vector icon.
pub fn icon_text_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    active: bool,
    tint: Option<Color32>,
) -> Response {
    let p = Palette::of(ui);
    let color = tint.unwrap_or(if active { p.accent } else { p.text });
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(TextSize::SM), color);
    let pad_x = 8.0;
    let icon_w = 15.0;
    let w = pad_x * 2.0 + icon_w + galley.size().x;
    let h = 24.0;
    let (rect, response) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let enabled = ui.is_enabled();

    let (fill, stroke) = if active {
        (p.selected, Stroke::new(1.0, p.accent.gamma_multiply(0.6)))
    } else if enabled && response.hovered() {
        (p.hover, Stroke::new(1.0, p.border))
    } else {
        (p.control, Stroke::new(1.0, p.border))
    };
    ui.painter()
        .rect(rect, Radius::MD, fill, stroke, StrokeKind::Inside);

    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + pad_x + 6.0, rect.center().y),
        vec2(14.0, 14.0),
    );
    let icon_color = if !enabled {
        p.text_dim.gamma_multiply(0.45)
    } else if active {
        p.accent
    } else {
        tint.unwrap_or(p.text_dim)
    };
    paint_icon(ui.painter(), icon_rect, icon, icon_color);

    let text_color = if !enabled {
        p.text_dim.gamma_multiply(0.45)
    } else {
        color
    };
    let text_pos = pos2(
        rect.left() + pad_x + icon_w,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, text_color);

    if enabled {
        response.pointer()
    } else {
        response
    }
}

/// Filled primary accent button.
pub fn primary_button(ui: &mut Ui, icon: Option<Icon>, text: &str) -> Response {
    let p = Palette::of(ui);
    let font = semibold(TextSize::SM);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, p.accent_text);
    let pad_x = 12.0;
    let icon_w = if icon.is_some() { 16.0 } else { 0.0 };
    let w = pad_x * 2.0 + icon_w + galley.size().x;
    let h = 26.0;
    let (rect, response) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let fill = if response.hovered() {
        p.accent
    } else {
        p.accent_fill
    };
    ui.painter().rect(
        rect,
        Radius::MD,
        fill,
        Stroke::new(1.0, p.accent.gamma_multiply(0.5)),
        StrokeKind::Inside,
    );
    if let Some(ic) = icon {
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + pad_x + 6.0, rect.center().y),
            vec2(14.0, 14.0),
        );
        paint_icon(ui.painter(), icon_rect, ic, p.accent_text);
    }
    let text_pos = pos2(
        rect.left() + pad_x + icon_w,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, p.accent_text);
    response.pointer()
}

/// Filled semantic button (success or danger).
pub fn filled_button(ui: &mut Ui, icon: Option<Icon>, text: &str, fill_color: Color32) -> Response {
    let p = Palette::of(ui);
    let font = semibold(TextSize::SM);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, p.accent_text);
    let pad_x = 10.0;
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    let w = pad_x * 2.0 + icon_w + galley.size().x;
    let h = 24.0;
    let (rect, response) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let fill = if response.hovered() {
        fill_color.gamma_multiply(1.12)
    } else {
        fill_color
    };
    ui.painter()
        .rect_filled(rect, Radius::MD, fill);
    if let Some(ic) = icon {
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + pad_x + 5.0, rect.center().y),
            vec2(13.0, 13.0),
        );
        paint_icon(ui.painter(), icon_rect, ic, p.accent_text);
    }
    let text_pos = pos2(
        rect.left() + pad_x + icon_w,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, p.accent_text);
    response.pointer()
}

/// Small muted uppercase section label.
pub fn section_label(ui: &mut Ui, title: &str) {
    let p = Palette::of(ui);
    ui.label(
        egui::RichText::new(title)
            .font(semibold(TextSize::XS))
            .color(p.text_dim),
    );
}

fn tab_scroll_style() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        bar_width: 3.0,
        floating_width: 3.0,
        handle_min_length: 20.0,
        bar_inner_margin: 0.0,
        bar_outer_margin: 1.0,
        floating_allocated_width: 0.0,
        ..egui::style::ScrollStyle::floating()
    }
}

/// Rounded tab strip with `<` `>` buttons and a thin scrollbar (ported from RustGit).
pub fn tab_strip(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    tab_h: f32,
    add_tabs: impl FnOnce(&mut Ui),
) -> Rect {
    let p = Palette::of(ui);
    let ctx = ui.ctx().clone();
    let bar_radius = egui::CornerRadius::same(Radius::LG as u8);
    let button_w = 26.0;
    let scroll_step = 160.0;

    let (bar, _) = ui.allocate_exact_size(vec2(width, tab_h), Sense::hover());
    ui.painter().rect_filled(bar, bar_radius, p.panel_bg);

    let key = ui.make_persistent_id(id_salt);
    let content_key = key.with("content_w");
    let offset_x = ctx
        .data_mut(|d| d.get_temp::<egui::Id>(key))
        .and_then(|id| egui::scroll_area::State::load(&ctx, id))
        .map_or(0.0, |state| state.clamped_offset().x);
    let content_w: f32 = ctx.data_mut(|d| d.get_temp(content_key).unwrap_or(0.0));
    let viewport_w = (width - button_w * 2.0 - 2.0).max(40.0);

    let left = Rect::from_min_size(bar.min, vec2(button_w, tab_h));
    let right = Rect::from_min_size(
        pos2(bar.right() - button_w, bar.top()),
        vec2(button_w, tab_h),
    );
    let mut delta = 0.0;
    for (rect, direction, enabled) in [
        (left, -1.0, offset_x > 0.5),
        (right, 1.0, offset_x < (content_w - viewport_w).max(0.0) - 0.5),
    ] {
        let response = ui
            .interact(rect, key.with(("scroll", direction > 0.0)), Sense::click())
            .on_hover_cursor(if enabled {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Default
            })
            .on_hover_text(if direction < 0.0 {
                "Scroll tabs left"
            } else {
                "Scroll tabs right"
            });
        let hovered = enabled && response.hovered();
        if hovered {
            let corners = if direction < 0.0 {
                egui::CornerRadius {
                    nw: 8,
                    sw: 8,
                    ne: 0,
                    se: 0,
                }
            } else {
                egui::CornerRadius {
                    nw: 0,
                    sw: 0,
                    ne: 8,
                    se: 8,
                }
            };
            ui.painter().rect_filled(rect, corners, p.hover);
        }
        let color = if !enabled {
            p.text_dim.gamma_multiply(0.35)
        } else if hovered {
            p.text
        } else {
            p.text_dim
        };
        paint_chevron(ui.painter(), rect.center(), direction, color);
        let edge = if direction < 0.0 {
            rect.right()
        } else {
            rect.left()
        };
        ui.painter()
            .vline(edge, bar.y_range(), Stroke::new(1.0, p.border));
        if enabled && response.clicked() {
            delta = -direction * scroll_step;
        }
    }

    let middle = Rect::from_min_size(
        pos2(left.right() + 1.0, bar.top()),
        vec2(viewport_w, tab_h),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(middle)
            .layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    child.set_clip_rect(middle.intersect(ui.clip_rect()));
    child.spacing_mut().scroll = tab_scroll_style();
    let output = egui::ScrollArea::horizontal()
        .id_salt(id_salt)
        .show(&mut child, |ui| {
            if delta != 0.0 {
                ui.scroll_with_delta(vec2(delta, 0.0));
            }
            if ui.rect_contains_pointer(middle) {
                let dy = ui.input(|i| i.smooth_scroll_delta.y);
                if dy.abs() > 0.0 {
                    ui.scroll_with_delta(vec2(dy, 0.0));
                }
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                add_tabs(ui);
            });
        });
    ctx.data_mut(|d| {
        d.insert_temp(key, output.id);
        d.insert_temp(content_key, output.content_size.x);
    });

    ui.painter()
        .rect_stroke(bar, bar_radius, Stroke::new(1.0, p.border), StrokeKind::Inside);
    output.inner_rect
}

fn paint_chevron(painter: &Painter, c: Pos2, direction: f32, color: Color32) {
    let dx = 2.5 * direction;
    let dy = 3.5;
    let stroke = Stroke::new(1.4, color);
    painter.line_segment([pos2(c.x - dx, c.y - dy), pos2(c.x + dx, c.y)], stroke);
    painter.line_segment([pos2(c.x + dx, c.y), pos2(c.x - dx, c.y + dy)], stroke);
}

/// Draw a crisp small pushpin vector icon centered at `c`.
pub fn paint_pin_icon(painter: &Painter, c: Pos2, color: Color32) {
    painter.line_segment(
        [pos2(c.x - 1.5, c.y - 3.5), pos2(c.x + 2.5, c.y - 3.5)],
        Stroke::new(1.5, color),
    );
    painter.line_segment(
        [pos2(c.x + 0.5, c.y - 3.5), pos2(c.x + 0.5, c.y + 0.5)],
        Stroke::new(1.3, color),
    );
    painter.line_segment(
        [pos2(c.x - 2.5, c.y + 0.5), pos2(c.x + 3.5, c.y + 0.5)],
        Stroke::new(1.5, color),
    );
    painter.line_segment(
        [pos2(c.x + 0.5, c.y + 0.5), pos2(c.x + 0.5, c.y + 4.0)],
        Stroke::new(1.2, color),
    );
}

/// Draw a compact 3-line list icon (`≡`) centered at `c`.
pub fn paint_list_icon(painter: &Painter, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    for dy in [-3.0, 0.0, 3.0] {
        painter.line_segment(
            [pos2(c.x - 4.5, c.y + dy), pos2(c.x + 4.5, c.y + dy)],
            stroke,
        );
    }
}

/// VS Code-style split-editor icon: rounded frame with a vertical divider.
pub fn paint_split_icon(painter: &Painter, c: Pos2, color: Color32, split_active: bool) {
    let stroke = Stroke::new(1.25, color);
    let r = Rect::from_center_size(c, vec2(12.0, 10.0));
    if split_active {
        let right_half = Rect::from_min_max(pos2(c.x, r.top()), r.max);
        painter.rect_filled(
            right_half,
            egui::CornerRadius::same(1),
            color.gamma_multiply(0.28),
        );
    }
    painter.rect_stroke(
        r,
        egui::CornerRadius::same(2),
        stroke,
        egui::StrokeKind::Inside,
    );
    painter.line_segment([pos2(c.x, r.top() + 1.0), pos2(c.x, r.bottom() - 1.0)], stroke);
}

/// Operator menu of a column filter. Returns the new filter expression when one was chosen.
pub fn filter_menu(
    ui: &mut Ui,
    column: &str,
    class: TypeClass,
    value: &mut String,
) -> Option<String> {
    let p = Palette::of(ui);
    ui.set_width(250.0);
    ui.label(
        egui::RichText::new(format!("Filter “{column}”"))
            .font(semibold(TextSize::SM))
            .color(p.text_dim),
    );
    let input = clearable_text_edit(ui, value, Some(f32::INFINITY), |te| {
        te.hint_text(if class.is_temporal() {
            "e.g. 2026-05 or 2026-05-01"
        } else {
            "Value"
        })
    });
    let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.add_space(Space::XS);

    let raw = value.trim();
    let quoted = if raw.is_empty() || raw.contains([' ', ',', '"', '\'', '\\']) {
        format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        raw.to_string()
    };
    let numeric_or_date = class.is_numeric() || class.is_temporal();
    let operators: &[(&str, &str)] = if numeric_or_date {
        &[
            ("=", "Equals"),
            ("!=", "Does not equal"),
            (">", "Greater than"),
            (">=", "Greater or equal"),
            ("<", "Less than"),
            ("<=", "Less or equal"),
        ]
    } else {
        &[
            ("+", "Contains"),
            ("~", "Does not contain"),
            ("=", "Equals"),
            ("!=", "Does not equal"),
            ("^", "Begins with"),
            ("!^", "Does not begin with"),
            ("$", "Ends with"),
            ("!$", "Does not end with"),
        ]
    };
    let mut chosen = None;
    if enter && !raw.is_empty() {
        chosen = Some(format!("{}{quoted}", operators[0].0));
    }
    let mut item = |ui: &mut Ui, label: &str, hint: &str, expr: Option<String>| {
        let button = egui::Button::new(egui::RichText::new(label).size(TextSize::SM))
            .shortcut_text(egui::RichText::new(hint).monospace().color(p.text_dim))
            .frame_when_inactive(false)
            .min_size(vec2(ui.available_width(), 22.0));
        if ui.add_enabled(expr.is_some(), button).clicked() {
            chosen = expr;
        }
    };
    for (op, label) in operators {
        item(ui, label, op, (!raw.is_empty()).then(|| format!("{op}{quoted}")));
    }
    ui.separator();
    if class.is_temporal() {
        for keyword in ["TODAY", "YESTERDAY", "THIS WEEK", "LAST WEEK", "THIS MONTH", "LAST MONTH", "THIS YEAR"] {
            let label = keyword[..1].to_string() + &keyword[1..].to_lowercase();
            item(ui, &label, "", Some(keyword.to_string()));
        }
        ui.separator();
    }
    if class == TypeClass::Bool {
        item(ui, "Is true", "TRUE", Some("TRUE".into()));
        item(ui, "Is false", "FALSE", Some("FALSE".into()));
        ui.separator();
    }
    item(ui, "Is NULL", "NULL", Some("NULL".into()));
    item(ui, "Is not NULL", "NOT NULL", Some("NOT NULL".into()));
    item(ui, "Is empty or NULL", "EMPTY", Some("EMPTY".into()));
    item(ui, "Has a value", "NOT EMPTY", Some("NOT EMPTY".into()));
    item(ui, "Clear filter", "", Some(String::new()));
    chosen
}

/// Full-width hairline without vertical padding.
pub fn hline(ui: &mut Ui) {
    let p = Palette::of(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.border);
}

/// Segmented control; returns the newly clicked value.
pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, current: T, items: &[(T, &str)]) -> Option<T> {
    let p = Palette::of(ui);
    let font = FontId::proportional(TextSize::SM);
    let galleys: Vec<_> = items
        .iter()
        .map(|(value, label)| {
            let font = if *value == current { semibold(TextSize::SM) } else { font.clone() };
            ui.painter().layout_no_wrap((*label).to_owned(), font, Color32::PLACEHOLDER)
        })
        .collect();
    let width: f32 = galleys.iter().map(|g| g.size().x + 20.0).sum::<f32>() + 4.0;
    let (bar, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
    ui.painter().rect(bar, Radius::MD, p.control, Stroke::new(1.0, p.border), StrokeKind::Inside);
    let mut x = bar.left() + 2.0;
    let mut clicked = None;
    for ((value, label), galley) in items.iter().zip(galleys) {
        let rect = Rect::from_min_size(pos2(x, bar.top() + 2.0), vec2(galley.size().x + 20.0, 22.0));
        x = rect.right();
        let response = ui.interact(rect, ui.scope_id().with(("segment", label)), Sense::click()).pointer();
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, *label)
        });
        let active = *value == current;
        if active {
            ui.painter().rect(rect, Radius::SM, p.bg, Stroke::new(1.0, p.border), StrokeKind::Inside);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, Radius::SM, p.hover);
        }
        let color = if active { p.text } else { p.text_dim };
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
        if response.clicked() {
            clicked = Some(*value);
        }
    }
    clicked
}

/// Signature brand colour for a database engine.
/// Default neutral monochrome colour for database engine icons.
pub const NEUTRAL_ENGINE_COLOR: Color32 = Color32::from_rgb(128, 138, 154);

/// Brand colour associated with a database engine (for explicit accents when desired).
#[allow(dead_code)]
pub fn engine_color(kind: DbKind) -> Color32 {
    match kind {
        DbKind::Sqlite => Color32::from_rgb(56, 139, 253),
        DbKind::Postgres => Color32::from_rgb(77, 124, 204),
        DbKind::Mysql => Color32::from_rgb(234, 138, 30),
        DbKind::Mssql => Color32::from_rgb(20, 148, 165),
        DbKind::Mongo => Color32::from_rgb(16, 170, 80),
    }
}

/// Paint a crisp, engine-specific vector icon centered in `rect` using a neutral monochrome colour.
pub fn paint_engine_icon(painter: &Painter, rect: Rect, kind: DbKind) {
    paint_engine_icon_with_color(painter, rect, kind, NEUTRAL_ENGINE_COLOR);
}

/// Paint a crisp, engine-specific vector icon centered in `rect` with an explicit colour.
pub fn paint_engine_icon_with_color(
    painter: &Painter,
    rect: Rect,
    kind: DbKind,
    color: Color32,
) {
    let c = rect.center();
    let scale = (rect.size().min_elem() / 16.0).clamp(0.65, 1.8);
    let at = |x: f32, y: f32| pos2(c.x + x * scale, c.y + y * scale);
    let s = Stroke::new((1.45 * scale).max(1.1), color);
    let thin = Stroke::new((1.15 * scale).max(0.95), color);
    let line = |pts: &[(f32, f32)], stroke: Stroke| {
        painter.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    };

    match kind {
        DbKind::Sqlite => {
            // Document/cylinder base with diagonal feather quill motif.
            let body = Rect::from_min_max(at(-4.5, -5.0), at(4.5, 5.0));
            painter.rect_filled(body, 2.0 * scale, color.gamma_multiply(0.14));
            painter.rect_stroke(body, 2.0 * scale, thin, StrokeKind::Middle);
            // Feather spine & barbs
            line(&[(-2.5, 3.0), (2.8, -3.2)], s);
            line(&[(-0.2, 0.2), (-2.2, -1.0)], thin);
            line(&[(1.2, -1.4), (-0.8, -2.5)], thin);
        }
        DbKind::Postgres => {
            // Stylized elephant head, ear & curved trunk.
            let head = Rect::from_min_max(at(-4.2, -4.5), at(3.8, 1.8));
            painter.rect_filled(head, 3.0 * scale, color.gamma_multiply(0.14));
            painter.rect_stroke(head, 3.0 * scale, thin, StrokeKind::Middle);
            // Ear on the left
            line(&[(-2.8, -3.2), (-5.2, -1.2), (-4.6, 1.8), (-2.5, 1.5)], thin);
            // Trunk curving down and right
            line(&[(1.4, 1.6), (1.4, 4.6), (3.4, 5.0), (4.2, 3.8)], s);
            // Eye dot
            painter.circle_filled(at(1.2, -1.8), 0.95 * scale, color);
        }
        DbKind::Mysql => {
            // Stylized leaping dolphin arc & dorsal fin.
            let arc_pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let t = i as f32 / 16.0;
                    let x = -5.0 + t * 9.8;
                    let y = 3.2 - (t * std::f32::consts::PI).sin() * 6.4;
                    at(x, y)
                })
                .collect();
            painter.add(Shape::line(arc_pts, s));
            // Belly curve
            let belly_pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let t = i as f32 / 12.0;
                    let x = -3.4 + t * 6.8;
                    let y = 3.6 - (t * std::f32::consts::PI).sin() * 3.0;
                    at(x, y)
                })
                .collect();
            painter.add(Shape::line(belly_pts, thin));
            // Dorsal fin
            line(&[(-0.6, -2.8), (-2.2, -5.2), (1.2, -2.6)], thin);
            // Tail fluke
            line(&[(4.5, 2.8), (5.6, 1.4)], thin);
            line(&[(4.5, 2.8), (5.4, 4.4)], thin);
        }
        DbKind::Mssql => {
            // Three-tier red server/database stack.
            for (idx, y) in [-3.8_f32, -0.5, 2.8].iter().enumerate() {
                let tier = Rect::from_min_max(at(-4.8, *y - 1.2), at(4.8, *y + 1.2));
                let alpha = if idx == 0 { 0.24 } else { 0.14 };
                painter.rect_filled(tier, 1.4 * scale, color.gamma_multiply(alpha));
                painter.rect_stroke(tier, 1.4 * scale, thin, StrokeKind::Middle);
                // Small activity LED on the left of each tier
                painter.circle_filled(at(-3.0, *y), 0.75 * scale, color);
            }
        }
        DbKind::Mongo => {
            // Stylized MongoDB leaf with central stem/midrib.
            let leaf = vec![
                at(0.0, -5.2),
                at(3.4, -1.6),
                at(3.2, 2.2),
                at(0.0, 4.4),
                at(-3.2, 2.2),
                at(-3.4, -1.6),
            ];
            painter.add(Shape::convex_polygon(
                leaf.clone(),
                color.gamma_multiply(0.18),
                thin,
            ));
            line(&[(0.0, -4.4), (0.0, 5.4)], thin);
        }
    }
}

/// Neutral monochrome engine mark used for connections without an environment/accent colour.
pub fn engine_badge(ui: &Ui, rect: Rect, kind: DbKind) {
    engine_badge_with_color(ui, rect, kind, None);
}

/// Engine mark tinted by `color` (e.g. Prod = red, Staging = amber, Test = green), or neutral when `None`.
pub fn engine_badge_with_color(ui: &Ui, rect: Rect, kind: DbKind, color: Option<Color32>) {
    let p = Palette::of(ui);
    let (fill, stroke, icon_color) = match color {
        Some(c) => (
            c.gamma_multiply(0.14),
            c.gamma_multiply(0.36),
            c,
        ),
        None => (
            p.text_dim.gamma_multiply(0.08),
            p.border,
            p.text_dim,
        ),
    };
    ui.painter().rect_filled(rect, Radius::SM, fill);
    ui.painter().rect_stroke(
        rect,
        Radius::SM,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    let icon_size = (rect.size().min_elem() - 2.0).clamp(10.0, 18.0);
    let icon_rect = Rect::from_center_size(rect.center(), vec2(icon_size, icon_size));
    paint_engine_icon_with_color(ui.painter(), icon_rect, kind, icon_color);
}

/// Single-line `TextEdit` with an inline clear (`×`) button on the right whenever `text` is non-empty.
pub fn clearable_text_edit(
    ui: &mut Ui,
    text: &mut String,
    desired_width: Option<f32>,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> Response {
    let p = Palette::of(ui);
    let clear_w = 18.0;
    let has_text = !text.is_empty() && ui.is_enabled();
    let total_w = match desired_width {
        Some(w) if w.is_infinite() => ui.available_width().max(40.0),
        Some(w) => w,
        None => ui.spacing().text_edit_width,
    };
    let inner_margin = egui::Margin::symmetric(6, 4);
    let content_w = (total_w - inner_margin.sum().x).max(16.0);
    let edit_w = if has_text {
        (content_w - clear_w).max(16.0)
    } else {
        content_w
    };

    let mut cleared = false;
    let mut edit_resp: Option<Response> = None;

    let frame_resp = egui::Frame::new()
        .fill(p.bg)
        .corner_radius(Radius::MD)
        .inner_margin(inner_margin)
        .show(ui, |ui| {
            ui.set_min_width(content_w);
            ui.set_max_width(content_w);
            ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.min(20.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let edit = configure(
                    egui::TextEdit::singleline(text)
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO)
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(edit_w),
                );
                let resp = ui.add(edit);
                if has_text {
                    let (clear_rect, clear_resp) = ui.allocate_exact_size(
                        vec2(clear_w, resp.rect.height().max(16.0)),
                        Sense::click(),
                    );
                    let clear_resp = clear_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Clear");
                    let icon_rect =
                        Rect::from_center_size(clear_rect.center(), vec2(14.0, 14.0));
                    if clear_resp.hovered() {
                        ui.painter().rect_filled(icon_rect, Radius::SM, p.hover);
                    }
                    paint_icon(
                        ui.painter(),
                        icon_rect,
                        Icon::Close,
                        if clear_resp.hovered() {
                            p.text
                        } else {
                            p.text_dim
                        },
                    );
                    if clear_resp.clicked() {
                        cleared = true;
                    }
                }
                edit_resp = Some(resp);
            });
        });

    let mut resp = edit_resp.expect("TextEdit always rendered");
    let frame_rect = frame_resp.response.rect;
    let stroke = if resp.has_focus() {
        Stroke::new(1.0, p.accent)
    } else if frame_resp.response.hovered() || resp.hovered() {
        Stroke::new(1.0, p.accent.gamma_multiply(0.55))
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter()
        .rect_stroke(frame_rect, Radius::MD, stroke, StrokeKind::Inside);

    if frame_resp.response.clicked() {
        resp.request_focus();
    }
    if cleared {
        text.clear();
        resp.mark_changed();
        resp.request_focus();
    }
    resp.rect = frame_rect;
    resp
}

/// Single-line filter/search input with inline clear (`×`) button and a strong orange border when active.
pub fn filter_text_edit(
    ui: &mut Ui,
    text: &mut String,
    desired_width: Option<f32>,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> Response {
    let resp = clearable_text_edit(ui, text, desired_width, configure);
    if !text.trim().is_empty() {
        ui.painter().rect_stroke(
            resp.rect,
            Radius::MD,
            Stroke::new(1.5, crate::theme::FILTER_ACTIVE),
            StrokeKind::Inside,
        );
    }
    resp
}
