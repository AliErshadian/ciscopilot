use eframe::egui::{self, Color32, FontId, RichText, Stroke, TextStyle};

pub struct Palette {
    pub background: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub green: Color32,
    pub red: Color32,
    pub yellow: Color32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            background: Color32::from_rgb(11, 17, 29),
            sidebar: Color32::from_rgb(15, 23, 38),
            surface: Color32::from_rgb(20, 30, 47),
            raised: Color32::from_rgb(29, 42, 63),
            border: Color32::from_rgb(42, 57, 79),
            text: Color32::from_rgb(226, 233, 243),
            muted: Color32::from_rgb(145, 160, 181),
            accent: Color32::from_rgb(76, 157, 255),
            green: Color32::from_rgb(65, 207, 151),
            red: Color32::from_rgb(255, 112, 126),
            yellow: Color32::from_rgb(245, 190, 88),
        }
    } else {
        Palette {
            background: Color32::from_rgb(242, 245, 250),
            sidebar: Color32::from_rgb(255, 255, 255),
            surface: Color32::from_rgb(255, 255, 255),
            raised: Color32::from_rgb(232, 238, 247),
            border: Color32::from_rgb(215, 223, 235),
            text: Color32::from_rgb(28, 40, 59),
            muted: Color32::from_rgb(91, 107, 129),
            accent: Color32::from_rgb(30, 105, 210),
            green: Color32::from_rgb(15, 135, 88),
            red: Color32::from_rgb(195, 45, 65),
            yellow: Color32::from_rgb(160, 105, 0),
        }
    }
}

pub fn colors(ui: &egui::Ui) -> Palette {
    palette(ui.visuals().dark_mode)
}

pub fn apply(ctx: &egui::Context, light: bool) {
    let p = palette(!light);
    let mut visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = p.background;
    visuals.window_fill = p.surface;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.window_corner_radius = 12.into();
    visuals.menu_corner_radius = 8.into();
    visuals.extreme_bg_color = if light {
        Color32::from_rgb(248, 250, 253)
    } else {
        Color32::from_rgb(12, 20, 33)
    };
    visuals.faint_bg_color = p.raised.gamma_multiply(if light { 0.45 } else { 0.65 });
    visuals.hyperlink_color = p.accent;
    visuals.selection.bg_fill = if light {
        Color32::from_rgb(211, 229, 255)
    } else {
        Color32::from_rgb(32, 68, 111)
    };
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);

    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = 7.into();
        widget.bg_stroke = Stroke::new(1.0_f32, p.border);
        widget.fg_stroke = Stroke::new(1.0_f32, p.text);
        widget.bg_fill = p.raised;
        widget.weak_bg_fill = p.surface;
        widget.expansion = 0.0;
    }
    visuals.widgets.inactive.bg_stroke = Stroke::new(
        1.0_f32,
        if light {
            Color32::from_rgb(174, 187, 205)
        } else {
            Color32::from_rgb(65, 83, 109)
        },
    );
    visuals.widgets.hovered.weak_bg_fill = p.raised;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.weak_bg_fill = visuals.selection.bg_fill;

    ctx.set_theme(if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 9.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(23.0));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.0));
    });
}

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = colors(ui);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(10)
        .inner_margin(16)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn metric(ui: &mut egui::Ui, title: &str, value: impl ToString, detail: &str, color: Color32) {
    card(ui, |ui| {
        let p = colors(ui);
        ui.label(RichText::new(title).size(12.0).color(p.muted));
        ui.label(
            RichText::new(value.to_string())
                .size(29.0)
                .strong()
                .color(color),
        );
        ui.label(RichText::new(detail).size(11.5).color(p.muted));
    });
}

pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.to_string())
            .color(Color32::WHITE)
            .strong(),
    )
    .fill(Color32::from_rgb(35, 111, 218))
    .stroke(Stroke::NONE)
}

pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(17.0).strong());
    ui.add_space(3.0);
}

pub fn time(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_string())
}
