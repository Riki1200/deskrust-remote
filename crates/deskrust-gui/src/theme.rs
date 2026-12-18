//! Look and feel: Inter, a light and a dark palette that follow the
//! system, and the few components every page is made of (cards, buttons,
//! pills, banners, navigation items).

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Shadow, Stroke, TextStyle,
};
use std::sync::Arc;

/// SIL Open Font License 1.1, see `assets/fonts/Inter-OFL.txt`.
const INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");

/// The font family for titles and emphasis.
pub(crate) fn strong_family() -> FontFamily {
    FontFamily::Name("strong".into())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) bg: Color32,
    pub(crate) sidebar: Color32,
    pub(crate) card: Color32,
    pub(crate) raised: Color32,
    pub(crate) border: Color32,
    pub(crate) field: Color32,
    pub(crate) text: Color32,
    pub(crate) dim: Color32,
    pub(crate) accent: Color32,
    pub(crate) accent_hover: Color32,
    pub(crate) on_accent: Color32,
    pub(crate) success: Color32,
    pub(crate) warning: Color32,
    pub(crate) danger: Color32,
}

const DARK: Palette = Palette {
    bg: Color32::from_rgb(13, 16, 21),
    sidebar: Color32::from_rgb(17, 21, 28),
    card: Color32::from_rgb(23, 28, 37),
    raised: Color32::from_rgb(31, 37, 49),
    border: Color32::from_rgb(38, 45, 59),
    field: Color32::from_rgb(14, 18, 24),
    text: Color32::from_rgb(232, 236, 243),
    dim: Color32::from_rgb(139, 149, 167),
    accent: Color32::from_rgb(91, 140, 255),
    accent_hover: Color32::from_rgb(122, 162, 255),
    on_accent: Color32::WHITE,
    success: Color32::from_rgb(52, 211, 153),
    warning: Color32::from_rgb(251, 191, 36),
    danger: Color32::from_rgb(248, 113, 113),
};

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(245, 247, 251),
    sidebar: Color32::from_rgb(237, 241, 247),
    card: Color32::WHITE,
    raised: Color32::from_rgb(241, 244, 250),
    border: Color32::from_rgb(223, 229, 239),
    field: Color32::from_rgb(247, 249, 252),
    text: Color32::from_rgb(17, 24, 39),
    dim: Color32::from_rgb(100, 110, 128),
    accent: Color32::from_rgb(59, 111, 245),
    accent_hover: Color32::from_rgb(37, 92, 230),
    on_accent: Color32::WHITE,
    success: Color32::from_rgb(5, 150, 105),
    warning: Color32::from_rgb(202, 120, 6),
    danger: Color32::from_rgb(220, 38, 38),
};

pub(crate) fn palette(dark: bool) -> Palette {
    if dark { DARK } else { LIGHT }
}

pub(crate) fn pal(ui: &egui::Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

/// Fonts and both styles; the system picks light or dark.
pub(crate) fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        Arc::new(egui::FontData::from_static(INTER_REGULAR)),
    );
    fonts.font_data.insert(
        "Inter-SemiBold".into(),
        Arc::new(egui::FontData::from_static(INTER_SEMIBOLD)),
    );
    // Inter first; egui's fonts stay behind it for symbols and emoji.
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Inter".into());
    let mut strong = vec!["Inter-SemiBold".to_owned()];
    strong.extend(fallback);
    fonts.families.insert(strong_family(), strong);
    ctx.set_fonts(fonts);

    for (theme, dark) in [(egui::Theme::Dark, true), (egui::Theme::Light, false)] {
        ctx.style_mut_of(theme, |style| apply(style, palette(dark), dark));
    }
    ctx.set_theme(egui::ThemePreference::System);
}

fn apply(style: &mut egui::Style, p: Palette, dark: bool) {
    style.text_styles = [
        (TextStyle::Heading, FontId::new(24.0, strong_family())),
        (TextStyle::Body, FontId::proportional(15.0)),
        (TextStyle::Button, FontId::proportional(14.5)),
        (TextStyle::Small, FontId::proportional(12.5)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(10.0, 10.0);
    s.button_padding = egui::vec2(14.0, 7.0);
    s.interact_size = egui::vec2(40.0, 32.0);
    s.window_margin = Margin::same(20);
    s.menu_margin = Margin::same(8);
    s.indent = 18.0;
    s.text_edit_width = 260.0;
    s.combo_width = 180.0;

    let v = &mut style.visuals;
    *v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.raised;
    v.code_bg_color = p.field;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 120 } else { 40 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 30 }),
    };
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.5_f32, p.accent);
    v.text_cursor.stroke = Stroke::new(2.0_f32, p.accent);

    // Small radius: checkboxes and fields; buttons set their own.
    let radius = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    w.noninteractive.corner_radius = radius;
    for (state, fill, stroke) in [
        (&mut w.inactive, p.raised, p.border),
        (&mut w.hovered, p.raised, p.accent.gamma_multiply(0.7)),
        (&mut w.active, p.raised, p.accent),
        (&mut w.open, p.raised, p.accent),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0_f32, stroke);
        state.fg_stroke = Stroke::new(1.5_f32, p.text);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
}

/// A rounded panel with a soft shadow.
pub(crate) fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(20))
        .shadow(Shadow {
            offset: [0, 4],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(if ui.visuals().dark_mode { 60 } else { 14 }),
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A card title: semibold, with a dim subtitle under it when given.
pub(crate) fn card_title(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    ui.label(RichText::new(title).family(strong_family()).size(16.5));
    if let Some(s) = subtitle {
        ui.add_space(-6.0);
        ui.label(RichText::new(s).color(pal(ui).dim).size(13.5));
    }
    ui.add_space(4.0);
}

/// A small, upper-case label above a group of fields.
pub(crate) fn overline(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.5)
            .color(pal(ui).dim)
            .family(strong_family()),
    );
}

fn filled_button(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    fill_hover: Color32,
    fg: Color32,
    enabled: bool,
) -> egui::Response {
    let button = egui::Button::new(
        RichText::new(text)
            .family(strong_family())
            .size(15.0)
            .color(fg),
    )
    .fill(fill)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(12))
    .min_size(egui::vec2(132.0, 42.0));
    let r = ui.add_enabled(enabled, button);
    if r.hovered() && enabled {
        ui.painter().rect_filled(
            r.rect,
            CornerRadius::same(12),
            fill_hover.gamma_multiply(0.25),
        );
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The main action of a page.
pub(crate) fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let p = pal(ui);
    filled_button(ui, text, p.accent, p.accent_hover, p.on_accent, enabled)
}

/// A destructive or stopping action.
pub(crate) fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = pal(ui);
    filled_button(
        ui,
        text,
        p.danger.gamma_multiply(0.16),
        p.danger,
        p.danger,
        true,
    )
}

/// A quiet action.
pub(crate) fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = pal(ui);
    ui.add(
        egui::Button::new(RichText::new(text).size(14.5))
            .fill(p.raised)
            .stroke(Stroke::new(1.0_f32, p.border))
            .corner_radius(CornerRadius::same(12))
            .min_size(egui::vec2(0.0, 42.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small icon button, e.g. "copy".
pub(crate) fn icon_button(ui: &mut egui::Ui, icon: &str, hint: &str) -> egui::Response {
    let p = pal(ui);
    ui.add(
        egui::Button::new(RichText::new(icon).size(14.0).color(p.dim))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(egui::vec2(28.0, 28.0)),
    )
    .on_hover_text(hint)
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A rounded label with a coloured dot.
pub(crate) fn pill(ui: &mut egui::Ui, color: Color32, text: &str) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                dot(ui, color, 4.0);
                ui.label(RichText::new(text).size(12.5).color(color));
            });
        });
}

/// A chip for a name (connected computers).
pub(crate) fn chip(ui: &mut egui::Ui, icon: &str, text: &str) {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.raised)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("{icon}  {text}")).size(13.5));
        });
}

pub(crate) fn dot(ui: &mut egui::Ui, color: Color32, radius: f32) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(radius * 2.0, radius * 2.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Error,
    Warning,
}

/// A coloured message across the page. Returns true when dismissed.
pub(crate) fn banner(ui: &mut egui::Ui, tone: Tone, text: &str, dismiss: &str) -> bool {
    let p = pal(ui);
    let (color, icon) = match tone {
        Tone::Error => (p.danger, "⚠"),
        Tone::Warning => (p.warning, "ℹ"),
    };
    let mut closed = false;
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            closed = sides(
                ui,
                |ui| {
                    ui.label(RichText::new(icon).color(color).size(16.0));
                    ui.add(egui::Label::new(RichText::new(text).color(p.text)).wrap());
                },
                |ui| icon_button(ui, "×", dismiss).clicked(),
            )
            .1;
        });
    closed
}

/// A big selectable card (mode choice). Returns the click response.
pub(crate) fn choice_card(
    ui: &mut egui::Ui,
    selected: bool,
    enabled: bool,
    icon: &str,
    title: &str,
    subtitle: &str,
) -> egui::Response {
    let p = pal(ui);
    let stroke = if selected {
        Stroke::new(2.0_f32, p.accent)
    } else {
        Stroke::new(1.0_f32, p.border)
    };
    let fill = if selected {
        p.accent.gamma_multiply(0.10)
    } else {
        p.raised
    };
    let inner = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let icon_color = if selected { p.accent } else { p.dim };
                ui.label(RichText::new(icon).size(26.0).color(icon_color));
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).family(strong_family()).size(15.5));
                    ui.add(
                        egui::Label::new(RichText::new(subtitle).size(13.0).color(p.dim)).wrap(),
                    );
                });
            });
        });
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let r = ui.interact(inner.response.rect, inner.response.id.with("choice"), sense);
    if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        r
    }
}

/// An icon-only sidebar entry, for a narrow window.
pub(crate) fn rail_item(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
) -> egui::Response {
    let p = pal(ui);
    let (rect, r) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::click());
    let fill = if selected {
        p.accent.gamma_multiply(0.16)
    } else if r.hovered() {
        p.raised
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(
        rect.shrink2(egui::vec2(4.0, 0.0)),
        CornerRadius::same(10),
        fill,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon,
        FontId::proportional(18.0),
        if selected { p.accent } else { p.dim },
    );
    r.on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A tab of the bottom navigation bar, for a phone-sized window.
pub(crate) fn tab_item(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
    width: f32,
) -> egui::Response {
    let p = pal(ui);
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, 52.0), egui::Sense::click());
    let color = if selected { p.accent } else { p.dim };
    if selected {
        ui.painter().rect_filled(
            egui::Rect::from_center_size(
                rect.center_top() + egui::vec2(0.0, 2.0),
                egui::vec2(28.0, 3.0),
            ),
            CornerRadius::same(2),
            p.accent,
        );
    }
    ui.painter().text(
        rect.center() - egui::vec2(0.0, 8.0),
        egui::Align2::CENTER_CENTER,
        icon,
        FontId::proportional(18.0),
        color,
    );
    ui.painter().text(
        rect.center() + egui::vec2(0.0, 13.0),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.5),
        color,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A sidebar entry.
pub(crate) fn nav_item(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
) -> egui::Response {
    let p = pal(ui);
    let (rect, r) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::click());
    let fill = if selected {
        p.accent.gamma_multiply(0.16)
    } else if r.hovered() {
        p.raised
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    let color = if selected { p.accent } else { p.text };
    ui.painter().text(
        rect.left_center() + egui::vec2(14.0, 0.0),
        egui::Align2::LEFT_CENTER,
        icon,
        FontId::proportional(16.0),
        if selected { p.accent } else { p.dim },
    );
    ui.painter().text(
        rect.left_center() + egui::vec2(42.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::new(
            14.5,
            if selected {
                strong_family()
            } else {
                FontFamily::Proportional
            },
        ),
        color,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A row with content on the left that shrinks (and wraps) and controls on
/// the right that keep their size.
pub(crate) fn sides<L, R>(
    ui: &mut egui::Ui,
    left: impl FnOnce(&mut egui::Ui) -> L,
    right: impl FnOnce(&mut egui::Ui) -> R,
) -> (L, R) {
    egui::Sides::new().shrink_left().show(ui, left, right)
}

/// Below this width, rows stack: label above field, cards one per line.
pub(crate) const NARROW: f32 = 560.0;

pub(crate) fn is_narrow(ui: &egui::Ui) -> bool {
    ui.available_width() < NARROW
}

/// A label and a field: on one row (label dim, fixed width), or the label
/// above the field when the space is narrow.
pub(crate) fn field_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    if is_narrow(ui) {
        return ui
            .vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(RichText::new(label).color(pal(ui).dim).size(13.0));
                ui.horizontal(|ui| add(ui)).inner
            })
            .inner;
    }
    ui.horizontal(|ui| {
        let p = pal(ui);
        ui.allocate_ui_with_layout(
            egui::vec2(170.0, 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(170.0);
                ui.label(RichText::new(label).color(p.dim));
            },
        );
        add(ui)
    })
    .inner
}
