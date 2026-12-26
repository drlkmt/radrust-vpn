// "Twitch-after-dark" palette: near-black aubergine surfaces, electric violet
// brand accents, lavender highlights and a neon mint online/success colour.
// Legacy constant names (CYAN/TEAL/GREEN) are kept to avoid touching every
// call site; their values are now violet/neon-mint.
const TITLE_BG: Color32 = Color32::from_rgb(9, 9, 14);
const BG: Color32 = Color32::from_rgb(14, 14, 19);
const CARD: Color32 = Color32::from_rgb(25, 24, 32);
const CARD_HOVER: Color32 = Color32::from_rgb(39, 36, 51);
const PANEL_DARK: Color32 = Color32::from_rgb(10, 10, 15);
const BORDER: Color32 = Color32::from_rgb(49, 44, 64);
const BORDER_HI: Color32 = Color32::from_rgb(92, 72, 128);
const TEXT: Color32 = Color32::from_rgb(247, 245, 252);
const TEXT_SOFT: Color32 = Color32::from_rgb(214, 206, 230);
const MUTED: Color32 = Color32::from_rgb(163, 153, 184);
const FAINT: Color32 = Color32::from_rgb(113, 104, 137);
const CYAN: Color32 = Color32::from_rgb(169, 112, 255);
const CYAN_HI: Color32 = Color32::from_rgb(207, 169, 255);
const TEAL: Color32 = Color32::from_rgb(132, 72, 246);
const TEAL_HI: Color32 = Color32::from_rgb(167, 106, 255);
const TEAL_DARK: Color32 = Color32::from_rgb(104, 52, 208);
const GREEN: Color32 = Color32::from_rgb(0, 245, 157);
const GREEN_DARK: Color32 = Color32::from_rgb(0, 133, 92);
const AMBER: Color32 = Color32::from_rgb(255, 202, 95);
const AMBER_BG: Color32 = Color32::from_rgb(59, 42, 20);
const DANGER: Color32 = Color32::from_rgb(255, 104, 125);
const DANGER_BG: Color32 = Color32::from_rgb(59, 24, 38);
const MODAL_BG: Color32 = Color32::from_rgb(27, 24, 37);
const MENU_TEXT: Color32 = Color32::from_rgb(232, 224, 247);
const WINDOW_W: f32 = 500.0;
const WINDOW_H: f32 = 740.0;

fn semibold() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
}

fn bold() -> FontFamily {
    FontFamily::Name(Arc::from("bold"))
}

fn regular_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn semibold_font(size: f32) -> FontId {
    FontId::new(size, semibold())
}

fn label_regular(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color)
}

fn label_semi(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color).family(semibold())
}

fn label_bold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color).family(bold())
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
    let specs = [
        ("segoe-regular", "segoeui.ttf", Some(FontFamily::Proportional)),
        ("segoe-semibold", "seguisb.ttf", None),
        ("segoe-bold", "segoeuib.ttf", None),
        ("consolas", "consola.ttf", Some(FontFamily::Monospace)),
    ];
    for (name, filename, base_family) in specs {
        let path = windir.join("Fonts").join(filename);
        let Ok(bytes) = std::fs::read(path) else { continue };
        fonts
            .font_data
            .insert(name.to_string(), Arc::new(FontData::from_owned(bytes)));
        if let Some(family) = base_family {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.to_string());
        }
        if name != "segoe-regular" && name != "consolas" {
            fonts.families.insert(
                FontFamily::Name(Arc::from(name.trim_start_matches("segoe-"))),
                vec![name.to_string()],
            );
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.interact_size = Vec2::new(36.0, 30.0);
    style.spacing.menu_margin = Margin::same(6);
    style.interaction.selectable_labels = false;
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = BG;
    v.window_fill = MODAL_BG;
    v.window_stroke = Stroke::new(1.0_f32, BORDER_HI);
    v.window_corner_radius = CornerRadius::same(14);
    v.window_shadow = egui::Shadow {
        offset: [0, 10],
        blur: 34,
        spread: 0,
        color: Color32::from_black_alpha(130),
    };
    v.menu_corner_radius = CornerRadius::same(9);
    v.extreme_bg_color = PANEL_DARK;
    v.faint_bg_color = CARD_HOVER;
    v.code_bg_color = PANEL_DARK;
    v.hyperlink_color = CYAN;
    v.error_fg_color = DANGER;
    v.warn_fg_color = AMBER;
    v.selection.bg_fill = TEAL;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.noninteractive.bg_fill = CARD;
    v.widgets.noninteractive.weak_bg_fill = CARD;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SOFT);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_SOFT);
    v.widgets.inactive.corner_radius = CornerRadius::same(8);
    v.widgets.hovered.bg_fill = CARD_HOVER;
    v.widgets.hovered.weak_bg_fill = CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.corner_radius = CornerRadius::same(8);
    v.widgets.active.bg_fill = TEAL_DARK;
    v.widgets.active.weak_bg_fill = TEAL_DARK;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, CYAN);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(8);
    v.widgets.open.bg_fill = CARD_HOVER;
    v.widgets.open.weak_bg_fill = CARD_HOVER;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.open.corner_radius = CornerRadius::same(8);
    style.visuals = v;
    ctx.set_style(style);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
    )
}

#[allow(dead_code)]
fn detect_local_ipv4() -> String {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return "127.0.0.1".to_string();
    };
    if socket.connect("8.8.8.8:80").is_err() {
        return "127.0.0.1".to_string();
    }
    socket
        .local_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

fn format_bytes(n: u64) -> String {
    if n == 0 {
        return "0 Б".to_string();
    }
    let units = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    let mut value = n as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} {}", units[unit])
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

fn initial_letters(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() > 1 {
        let a = words[0].chars().next().unwrap_or('?');
        let b = words[1].chars().next().unwrap_or('?');
        format!("{a}{b}").to_uppercase()
    } else {
        words
            .first()
            .map(|w| w.chars().take(2).collect::<String>())
            .unwrap_or_else(|| "?".to_string())
            .to_uppercase()
    }
}

fn avatar_color(ip: &str, fallback: usize) -> Color32 {
    let palette = [
        Color32::from_rgb(124, 77, 255),
        Color32::from_rgb(222, 75, 183),
        Color32::from_rgb(0, 173, 204),
        Color32::from_rgb(255, 130, 92),
        Color32::from_rgb(0, 183, 143),
        Color32::from_rgb(164, 102, 255),
    ];
    let octet = ip
        .split('.')
        .next_back()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(fallback);
    palette[octet % palette.len()]
}

struct PowerPalette {
    outer: Color32,
    rim: Color32,
    dark: Color32,
    light: Color32,
}

fn power_palette(state: &str) -> PowerPalette {
    match state {
        "connected" => PowerPalette {
            outer: Color32::from_rgb(43, 25, 77),
            rim: Color32::from_rgb(190, 148, 255),
            dark: Color32::from_rgb(90, 38, 206),
            light: Color32::from_rgb(190, 134, 255),
        },
        "connecting" | "starting" | "reconnecting" => PowerPalette {
            outer: Color32::from_rgb(66, 48, 28),
            rim: Color32::from_rgb(216, 172, 110),
            dark: Color32::from_rgb(158, 105, 38),
            light: Color32::from_rgb(255, 202, 95),
        },
        "error" => PowerPalette {
            outer: Color32::from_rgb(69, 28, 41),
            rim: Color32::from_rgb(212, 128, 148),
            dark: Color32::from_rgb(146, 43, 68),
            light: Color32::from_rgb(255, 110, 138),
        },
        _ => PowerPalette {
            outer: Color32::from_rgb(54, 31, 85),
            rim: Color32::from_rgb(171, 128, 224),
            dark: Color32::from_rgb(108, 44, 190),
            light: Color32::from_rgb(191, 107, 255),
        },
    }
}

fn paint_power_button(painter: &egui::Painter, rect: Rect, state: &str, hovered: bool) {
    let palette = power_palette(state);
    let center = rect.center();
    let outer = rect.width().min(rect.height()) * 0.5;
    painter.circle_filled(center, outer, palette.outer);
    painter.circle_stroke(
        center,
        outer - 1.5,
        Stroke::new(2.0_f32, palette.rim),
    );
    if hovered {
        painter.circle_stroke(center, outer + 1.0, Stroke::new(2.0_f32, palette.light.gamma_multiply(0.65)));
    }
    let inner = outer - 7.0;
    let steps = 26;
    for i in 0..steps {
        let t = i as f32 / (steps - 1) as f32;
        let radius = inner * (1.0 - t * 0.88);
        let color = lerp_color(palette.dark, palette.light, t);
        let shifted = center + Vec2::new(-t * 2.5, -t * 3.0);
        painter.circle_filled(shifted, radius, color);
    }
    let icon_color = Color32::from_rgb(250, 251, 253);
    let stroke = Stroke::new(4.2_f32, icon_color);
    let c = center + Vec2::new(0.0, 1.0);
    let r = 17.0;
    let mut points = Vec::new();
    for i in 0..=42 {
        let t = i as f32 / 42.0;
        let angle = (-54.0_f32).to_radians() + t * 288.0_f32.to_radians();
        points.push(c + Vec2::new(angle.cos() * r, angle.sin() * r));
    }
    painter.add(Shape::line(points, stroke));
    let top = c + Vec2::new(0.0, -23.0);
    let bottom = c + Vec2::new(0.0, 1.5);
    painter.line_segment([top, bottom], Stroke::new(4.4_f32, icon_color));
    painter.circle_filled(top, 2.2, icon_color);
    painter.circle_filled(bottom, 2.2, icon_color);
}

fn paint_brand_logo(painter: &egui::Painter, rect: Rect) {
    let map = |p: (f32, f32)| rect.left_top() + Vec2::new(p.0 * rect.width(), p.1 * rect.height());
    let radius = (rect.width().min(rect.height()) * 0.29).round() as u8;
    // Violet neon tile: soft outer glow, saturated body and glass highlight.
    painter.rect_filled(rect.expand(1.4), CornerRadius::same(radius + 2), Color32::from_rgba_unmultiplied(169, 112, 255, 38));
    painter.rect_filled(rect, CornerRadius::same(radius), Color32::from_rgb(139, 64, 246));
    let glass = Rect::from_min_max(
        rect.min + Vec2::new(2.0, 1.5),
        Pos2::new(rect.max.x - 2.0, rect.top() + rect.height() * 0.48),
    );
    painter.rect_filled(glass, CornerRadius::same(radius.saturating_sub(2)), Color32::from_rgba_unmultiplied(255, 255, 255, 24));
    painter.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.3_f32, Color32::from_rgb(214, 178, 255)), StrokeKind::Inside);

    // Bold white lightning bolt. Four convex triangles tessellate the classic
    // Feather-style zap without relying on concave polygon filling.
    let triangles: [[(f32, f32); 3]; 4] = [
        [(0.5000, 0.428), (0.5433, 0.140), (0.1100, 0.572)],
        [(0.5000, 0.428), (0.1100, 0.572), (0.5000, 0.572)],
        [(0.5000, 0.572), (0.4567, 0.860), (0.8900, 0.428)],
        [(0.5000, 0.572), (0.8900, 0.428), (0.5000, 0.428)],
    ];
    let shadow = Vec2::new(0.0, 1.15);
    for tri in &triangles {
        let pts: Vec<Pos2> = tri.iter().map(|p| map(*p) + shadow).collect();
        painter.add(Shape::convex_polygon(pts, Color32::from_rgba_unmultiplied(54, 16, 120, 105), Stroke::NONE));
    }
    for tri in &triangles {
        let pts: Vec<Pos2> = tri.iter().map(|p| map(*p)).collect();
        painter.add(Shape::convex_polygon(pts, Color32::from_rgb(255, 255, 255), Stroke::NONE));
    }

    // Tiny neon-mint four-point spark in the upper-right, matching radrust.ico.
    let spark = map((0.79, 0.225));
    let r = rect.width() * 0.125;
    let inner = r * 0.25;
    painter.circle_filled(spark, r * 1.35, Color32::from_rgba_unmultiplied(0, 245, 157, 32));
    let star_color = Color32::from_rgb(0, 245, 157);
    let horizontal = vec![
        spark + Vec2::new(r, 0.0),
        spark + Vec2::new(0.0, inner),
        spark + Vec2::new(-r, 0.0),
        spark + Vec2::new(0.0, -inner),
    ];
    let vertical = vec![
        spark + Vec2::new(inner, 0.0),
        spark + Vec2::new(0.0, r),
        spark + Vec2::new(-inner, 0.0),
        spark + Vec2::new(0.0, -r),
    ];
    painter.add(Shape::convex_polygon(horizontal, star_color, Stroke::NONE));
    painter.add(Shape::convex_polygon(vertical, star_color, Stroke::NONE));
    painter.circle_filled(spark, r * 0.22, Color32::from_rgb(238, 255, 249));
}

// Custom-painted button helper: colours, font and sizing are explicit so the
// call sites read like a small design-system recipe instead of hidden state.
#[allow(clippy::too_many_arguments)]
fn painted_button(
    ui: &mut Ui,
    width: f32,
    height: f32,
    label: &str,
    fill: Color32,
    hover_fill: Color32,
    text_color: Color32,
    font: FontId,
    stroke: Option<Stroke>,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = enabled && response.hovered();
    let bg = if !enabled {
        Color32::from_rgb(39, 36, 51)
    } else if hovered {
        hover_fill
    } else {
        fill
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(9), bg);
    if let Some(stroke) = stroke {
        if enabled {
            painter.rect_stroke(rect, CornerRadius::same(9), stroke, StrokeKind::Inside);
        }
    }
    let fg = if enabled { text_color } else { FAINT };
    let galley = painter.layout_no_wrap(label.to_string(), font, fg);
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

fn text_input<'a>(value: &'a mut String, hint: &str, font_size: f32) -> TextEdit<'a> {
    TextEdit::singleline(value)
        .hint_text(RichText::new(hint).size(font_size).color(FAINT))
        .font(regular_font(font_size))
        .text_color(TEXT)
        .margin(Margin::symmetric(11, 9))
        .desired_width(f32::INFINITY)
}
