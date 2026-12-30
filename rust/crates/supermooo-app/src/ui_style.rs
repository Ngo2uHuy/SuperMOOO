use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Pos2, Rect, RichText, Stroke, TextStyle, vec2,
};
use std::sync::Arc;

const NAV_BG: Color32 = Color32::from_rgb(14, 23, 38);

struct Palette {
    canvas: Color32,
    surface: Color32,
    control: Color32,
    hover: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    selected: Color32,
    warning: Color32,
    error: Color32,
}

impl Palette {
    fn for_theme(theme: egui::Theme) -> Self {
        let rgb = Color32::from_rgb;
        match theme {
            egui::Theme::Light => Self {
                canvas: rgb(242, 245, 250),
                surface: Color32::WHITE,
                control: rgb(235, 240, 247),
                hover: rgb(224, 233, 247),
                border: rgb(193, 207, 227),
                text: rgb(17, 27, 45),
                muted: rgb(70, 87, 116),
                accent: rgb(35, 86, 211),
                selected: rgb(211, 226, 255),
                warning: rgb(139, 75, 5),
                error: rgb(175, 49, 63),
            },
            egui::Theme::Dark => Self {
                canvas: rgb(9, 15, 27),
                surface: rgb(18, 29, 49),
                control: rgb(28, 43, 68),
                hover: rgb(43, 61, 91),
                border: rgb(63, 83, 116),
                text: rgb(245, 248, 255),
                muted: rgb(173, 188, 214),
                accent: rgb(142, 180, 255),
                selected: rgb(42, 67, 112),
                warning: rgb(246, 190, 112),
                error: rgb(255, 151, 159),
            },
        }
    }
}

pub(super) fn setup(context: &egui::Context) {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let palette = Palette::for_theme(theme);
        context.style_mut_of(theme, |style| {
            for (text, size) in [
                (TextStyle::Body, 16.0),
                (TextStyle::Button, 15.0),
                (TextStyle::Heading, 22.0),
                (TextStyle::Small, 14.0),
            ] {
                let font = if text == TextStyle::Heading {
                    semibold(size)
                } else {
                    FontId::proportional(size)
                };
                style.text_styles.insert(text, font);
            }
            style.spacing.item_spacing = vec2(14.0, 10.0);
            style.spacing.button_padding = vec2(14.0, 8.0);
            style.spacing.interact_size.y = 36.0;
            style.spacing.window_margin = egui::Margin::same(22);
            style.spacing.scroll.bar_width = 9.0;
            let visuals = &mut style.visuals;
            visuals.panel_fill = palette.canvas;
            visuals.window_fill = palette.surface;
            visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
            visuals.window_corner_radius = 12.into();
            visuals.menu_corner_radius = 8.into();
            visuals.extreme_bg_color = palette.control;
            visuals.text_edit_bg_color = Some(palette.surface);
            visuals.faint_bg_color = palette.control;
            visuals.weak_text_color = Some(palette.muted);
            visuals.hyperlink_color = palette.accent;
            visuals.warn_fg_color = palette.warning;
            visuals.error_fg_color = palette.error;
            visuals.selection.bg_fill = palette.selected;
            visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent);
            for (widget, fill) in [
                (&mut visuals.widgets.noninteractive, palette.surface),
                (&mut visuals.widgets.inactive, palette.control),
                (&mut visuals.widgets.hovered, palette.hover),
                (&mut visuals.widgets.active, palette.selected),
                (&mut visuals.widgets.open, palette.hover),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.0_f32, palette.border);
                widget.fg_stroke.color = palette.text;
                widget.corner_radius = 6.into();
            }
            visuals.widgets.active.bg_stroke.color = palette.accent;
            visuals.widgets.hovered.bg_stroke.color = palette.muted.gamma_multiply(0.6);
            visuals.widgets.hovered.expansion = 0.0;
            visuals.widgets.active.expansion = 0.0;
        });
    }
}

pub(super) fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from("Semibold")))
}

pub(super) fn title(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(semibold(size))
}

pub(super) fn chrome(context: &egui::Context, margin: egui::Margin) -> egui::Frame {
    let style = context.style();
    egui::Frame::new()
        .fill(style.visuals.window_fill)
        .stroke(Stroke::new(
            1.0_f32,
            style.visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .inner_margin(margin)
}

pub(super) fn sidebar_frame(context: &egui::Context) -> egui::Frame {
    let style = context.style();
    egui::Frame::new()
        .fill(if style.visuals.dark_mode {
            NAV_BG
        } else {
            style.visuals.window_fill
        })
        .inner_margin(egui::Margin::same(14))
}

pub(super) fn brand(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let (mark, _) = ui.allocate_exact_size(vec2(40.0, 40.0), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(mark, 9, Color32::from_rgb(57, 98, 226));
        let center = mark.center();
        for (offset, height) in [
            (-9.0, 6.0),
            (-4.5, 12.0),
            (0.0, 18.0),
            (4.5, 12.0),
            (9.0, 6.0),
        ] {
            let bar = Rect::from_center_size(center + vec2(offset, 0.0), vec2(2.4, height));
            painter.rect_filled(bar, 1, Color32::WHITE);
        }
        ui.label(title("SuperMOOO", 24.0));
    });
}

pub(super) fn nav_button(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    symbol: Icon,
) -> egui::Response {
    let visuals = ui.visuals();
    let accent = visuals.hyperlink_color;
    let color = if selected {
        accent
    } else {
        visuals.text_color()
    };
    let font = if selected {
        semibold(15.0)
    } else {
        FontId::proportional(15.0)
    };
    let width = ui.available_width();
    let mut job =
        egui::text::LayoutJob::simple(label.to_owned(), font, color, (width - 44.0).max(0.0));
    job.wrap.max_rows = 2;
    let galley = ui.painter().layout_job(job);
    let row_height = (galley.size().y + 13.0).max(42.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, row_height), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, label)
    });
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    if selected || response.hovered() || response.has_focus() {
        let fill = if selected {
            visuals.selection.bg_fill
        } else {
            visuals.faint_bg_color
        };
        let stroke = if response.has_focus() {
            Stroke::new(1.0_f32, accent)
        } else {
            Stroke::NONE
        };
        painter.rect(rect, 7, fill, stroke, egui::StrokeKind::Inside);
    }
    let center = rect.left_center();
    if selected {
        let mark = Rect::from_center_size(center + vec2(2.0, 0.0), vec2(3.0, 18.0));
        painter.rect_filled(mark, 2, accent);
    }
    icon(
        &painter,
        center + vec2(17.0, 0.0),
        symbol,
        if selected {
            accent
        } else {
            visuals.weak_text_color()
        },
    );
    painter.galley(center + vec2(33.0, -galley.size().y / 2.0), galley, color);
    response
}

pub(super) fn quick_action(
    ui: &mut egui::Ui,
    label: &str,
    description: &str,
    symbol: Icon,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 88.0), egui::Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(description);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));

    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    let accent = visuals.hyperlink_color;
    let highlighted = response.hovered() || response.has_focus();
    let fill = if highlighted {
        visuals.selection.bg_fill
    } else {
        visuals.window_fill
    };
    let stroke = if highlighted {
        Stroke::new(1.0_f32, accent)
    } else {
        visuals.window_stroke
    };
    painter.rect(rect, 12, fill, stroke, egui::StrokeKind::Inside);

    let tile = Rect::from_center_size(rect.left_center() + vec2(30.0, 0.0), vec2(36.0, 36.0));
    painter.rect_filled(tile, 9, visuals.selection.bg_fill);
    icon(&painter, tile.center(), symbol, accent);
    let text_width = (rect.width() - 102.0).max(0.0);
    for (text, font, color, y) in [
        (label, semibold(16.0), visuals.text_color(), -20.0),
        (
            description,
            FontId::proportional(14.0),
            visuals.weak_text_color(),
            4.0,
        ),
    ] {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
        painter.galley(
            rect.left_center() + vec2(60.0, y),
            painter.layout_job(job),
            color,
        );
    }
    icon(
        &painter,
        rect.right_center() - vec2(20.0, 0.0),
        Icon::Arrow,
        accent,
    );
    response
}

pub(super) fn workflow_banner(ui: &mut egui::Ui) -> bool {
    let width = ui.available_width();
    let margin = 24;
    let banner = egui::Frame::new()
        .fill(Color32::from_rgb(24, 49, 100))
        .corner_radius(16)
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_min_width(width - f32::from(margin) * 2.0);
            ui.vertical(|ui| {
                if width >= 690.0 {
                    ui.set_max_width(width * 0.58);
                }
                ui.label(title("Tự động A→Z", 29.0).color(Color32::WHITE));
                ui.label(
                    RichText::new(
                        "Xử lý hàng loạt video, phụ đề và giọng đọc trong một quy trình.",
                    )
                    .color(Color32::from_rgb(223, 234, 255)),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::Button::new(title("Mở Tự động A→Z", 15.0).color(NAV_BG))
                        .fill(Color32::from_rgb(224, 235, 255))
                        .stroke(Stroke::NONE),
                )
                .clicked()
            })
            .inner
        });

    if width >= 690.0 {
        let rect = banner.response.rect;
        let center = rect.right_center() - vec2(rect.width() * 0.17, 0.0);
        let painter = ui.painter_at(rect.shrink(8.0));
        for offset in [-50.0, 50.0] {
            painter.circle_stroke(
                center + vec2(offset, 0.0),
                54.0,
                Stroke::new(1.0_f32, Color32::from_rgb(68, 99, 163)),
            );
        }
        for (index, height) in [20.0, 36.0, 56.0, 84.0, 48.0, 68.0, 32.0, 18.0]
            .into_iter()
            .enumerate()
        {
            let bar = Rect::from_center_size(
                center + vec2((index as f32 - 3.5) * 16.0, 0.0),
                vec2(6.0, height),
            );
            painter.rect_filled(bar, 3, Color32::from_rgb(151, 187, 255));
        }
    }
    banner.inner
}

pub(super) fn sidebar_style(ui: &mut egui::Ui) {
    let spacing = ui.spacing_mut();
    spacing.item_spacing.y = 4.0;
    ui.visuals_mut().collapsing_header_frame = false;
}

pub(super) fn card(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(Stroke::new(
            1.0_f32,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(14)
        .inner_margin(20)
}

pub(super) fn primary(label: &str) -> egui::Button<'_> {
    egui::Button::new(title(label, 15.0).color(Color32::WHITE))
        .fill(Color32::from_rgb(42, 80, 206))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(79, 115, 231)))
        .min_size(vec2(0.0, 40.0))
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Overview,
    Video,
    Text,
    Mic,
    Layers,
    Download,
    Publish,
    Settings,
    Arrow,
    Spark,
}

pub(super) fn icon(painter: &egui::Painter, center: Pos2, kind: Icon, color: Color32) {
    let stroke = Stroke::new(1.6_f32, color);
    match kind {
        Icon::Overview => {
            painter.rect_stroke(
                Rect::from_center_size(center, vec2(12.0, 12.0)),
                2,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [center + vec2(-3.0, -5.0), center + vec2(-3.0, 5.0)],
                stroke,
            );
            painter.line_segment([center + vec2(1.0, -5.0), center + vec2(1.0, 5.0)], stroke);
        }
        Icon::Video => {
            painter.rect_stroke(
                Rect::from_center_size(center + vec2(-1.5, 0.0), vec2(9.0, 10.0)),
                2,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([center + vec2(3.0, -3.0), center + vec2(7.0, -5.0)], stroke);
            painter.line_segment([center + vec2(3.0, 3.0), center + vec2(7.0, 5.0)], stroke);
        }
        Icon::Text => {
            painter.line_segment(
                [center + vec2(-6.0, -4.0), center + vec2(6.0, -4.0)],
                stroke,
            );
            painter.line_segment([center, center + vec2(0.0, 5.0)], stroke);
            painter.line_segment([center + vec2(-3.0, 5.0), center + vec2(3.0, 5.0)], stroke);
        }
        Icon::Mic => {
            painter.circle_stroke(center + vec2(0.0, -2.0), 4.0, stroke);
            painter.line_segment([center + vec2(-6.0, 0.0), center + vec2(-6.0, 1.5)], stroke);
            painter.line_segment([center + vec2(6.0, 0.0), center + vec2(6.0, 1.5)], stroke);
            painter.line_segment([center + vec2(-6.0, 1.5), center + vec2(6.0, 1.5)], stroke);
            painter.line_segment([center + vec2(0.0, 1.5), center + vec2(0.0, 5.0)], stroke);
        }
        Icon::Layers => {
            for y in [-4.0, 0.0, 4.0] {
                let row = center + vec2(0.0, y);
                painter.line(
                    vec![
                        row + vec2(-6.0, -2.0),
                        row + vec2(0.0, 1.0),
                        row + vec2(6.0, -2.0),
                    ],
                    stroke,
                );
            }
        }
        Icon::Download => {
            painter.line_segment([center + vec2(0.0, -6.0), center + vec2(0.0, 3.0)], stroke);
            painter.line(
                vec![
                    center + vec2(-4.0, -1.0),
                    center + vec2(0.0, 3.0),
                    center + vec2(4.0, -1.0),
                ],
                stroke,
            );
            painter.rect_stroke(
                Rect::from_center_size(center + vec2(0.0, 4.0), vec2(11.0, 5.0)),
                1,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Publish => {
            painter.line(
                vec![
                    center + vec2(-5.0, 0.0),
                    center + vec2(0.0, -5.0),
                    center + vec2(5.0, 0.0),
                ],
                stroke,
            );
            painter.line_segment([center + vec2(0.0, -5.0), center + vec2(0.0, 6.0)], stroke);
            painter.line_segment([center + vec2(-5.0, 6.0), center + vec2(5.0, 6.0)], stroke);
        }
        Icon::Settings => {
            painter.circle_stroke(center, 5.0, stroke);
            painter.circle_filled(center, 1.5, color);
            for (x, y) in [(-6.0, 0.0), (6.0, 0.0), (0.0, -6.0), (0.0, 6.0)] {
                painter.line_segment(
                    [center + vec2(x * 0.75, y * 0.75), center + vec2(x, y)],
                    stroke,
                );
            }
        }
        Icon::Arrow => {
            painter.line_segment([center + vec2(-4.0, 0.0), center + vec2(4.0, 0.0)], stroke);
            painter.line(
                vec![
                    center + vec2(1.0, -3.0),
                    center + vec2(4.0, 0.0),
                    center + vec2(1.0, 3.0),
                ],
                stroke,
            );
        }
        Icon::Spark => {
            painter.line_segment([center + vec2(0.0, -7.0), center + vec2(0.0, 7.0)], stroke);
            painter.line_segment([center + vec2(-7.0, 0.0), center + vec2(7.0, 0.0)], stroke);
            painter.line_segment(
                [center + vec2(-4.0, -4.0), center + vec2(4.0, 4.0)],
                Stroke::new(1.0_f32, color),
            );
            painter.line_segment(
                [center + vec2(4.0, -4.0), center + vec2(-4.0, 4.0)],
                Stroke::new(1.0_f32, color),
            );
        }
    }
}

pub(super) fn pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(title(text, 11.0).color(color));
        });
}

pub(super) fn metric(
    ui: &mut egui::Ui,
    label: &str,
    value: i64,
    symbol: Icon,
    color: Color32,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 92.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{label} {value}"),
        )
    });
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let visuals = ui.visuals();
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0_f32, visuals.hyperlink_color)
    } else {
        visuals.window_stroke
    };
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        12,
        visuals.window_fill,
        stroke,
        egui::StrokeKind::Inside,
    );

    let tile = Rect::from_min_size(rect.right_top() + vec2(-43.0, 14.0), vec2(28.0, 28.0));
    painter.rect_filled(tile, 7, color.gamma_multiply(0.15));
    icon(&painter, tile.center(), symbol, color);
    painter.text(
        rect.min + vec2(16.0, 12.0),
        Align2::LEFT_TOP,
        value,
        semibold(28.0),
        visuals.text_color(),
    );
    let color = visuals.weak_text_color();
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        FontId::proportional(14.0),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 30.0).max(0.0));
    painter.galley(rect.min + vec2(16.0, 56.0), painter.layout_job(job), color);
    response.on_hover_text(label)
}

pub(super) fn indicator(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.0, color);
}

pub(super) fn success(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(118, 217, 177)
    } else {
        Color32::from_rgb(0, 113, 80)
    }
}
