// RadRust interface tokens: restrained graphite-aubergine surfaces, a muted
// violet accent, and bright green reserved for positive/live semantics.
// Components consume semantic roles below; raw colour literals belong here only.

const CANVAS: Color32 = Color32::from_rgb(16, 17, 22);
const SURFACE: Color32 = Color32::from_rgb(23, 24, 30);
const SURFACE_RAISED: Color32 = Color32::from_rgb(29, 30, 38);
const SURFACE_HOVER: Color32 = Color32::from_rgb(35, 36, 46);
const SURFACE_INPUT: Color32 = Color32::from_rgb(19, 20, 26);
const HAIRLINE: Color32 = Color32::from_rgb(43, 44, 55);
const BORDER_CONTROL: Color32 = Color32::from_rgb(73, 72, 89);

const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 235, 241);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(182, 179, 194);
const TEXT_MUTED: Color32 = Color32::from_rgb(145, 142, 160);

// Muted violet: primary buttons and the in-app brand mark. White labels retain
// at least 4.5:1 contrast in default and hover states (see tests below).
const ACCENT: Color32 = Color32::from_rgb(111, 97, 168);
const ACCENT_HOVER: Color32 = Color32::from_rgb(117, 103, 176);
const ACCENT_PRESSED: Color32 = Color32::from_rgb(100, 86, 151);
const ACCENT_TEXT: Color32 = Color32::from_rgb(170, 157, 224);

// Bright colour is reserved for live/success semantics only.
const SUCCESS: Color32 = Color32::from_rgb(46, 230, 166);
const WARNING: Color32 = Color32::from_rgb(217, 180, 116);
const DANGER: Color32 = Color32::from_rgb(236, 138, 147);
const DANGER_FILL: Color32 = Color32::from_rgb(155, 77, 88);
const DANGER_FILL_HOVER: Color32 = Color32::from_rgb(173, 86, 98);
const DANGER_TINT: Color32 = Color32::from_rgb(49, 32, 39);
const WARNING_TINT: Color32 = Color32::from_rgb(45, 39, 29);

const AVATAR_BG: Color32 = Color32::from_rgb(41, 42, 53);

// Topology focus-view route semantics. They complement, not replace, the calm
// v0.2 surface hierarchy: only confirmed P2P uses bright green.
const TOPO_P2P: Color32 = SUCCESS;
const TOPO_RELAY: Color32 = Color32::from_rgb(124, 156, 196);
const TOPO_PENDING: Color32 = WARNING;
const TOPO_UNKNOWN: Color32 = Color32::from_rgb(124, 121, 139);

const RADIUS_SMALL: u8 = 6;
const RADIUS_MEDIUM: u8 = 10;
const RADIUS_LARGE: u8 = 12;

const WINDOW_W: f32 = 500.0;
const WINDOW_H: f32 = 740.0;

fn semibold() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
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
    style.spacing.interact_size = Vec2::new(36.0, 32.0);
    style.spacing.menu_margin = Margin::same(6);
    style.interaction.selectable_labels = false;
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT_PRIMARY);
    v.panel_fill = CANVAS;
    v.window_fill = SURFACE_RAISED;
    v.window_stroke = Stroke::new(1.0_f32, BORDER_CONTROL);
    v.window_corner_radius = CornerRadius::same(RADIUS_LARGE);
    v.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(96),
    };
    v.menu_corner_radius = CornerRadius::same(RADIUS_MEDIUM);
    v.extreme_bg_color = SURFACE_INPUT;
    v.faint_bg_color = SURFACE_HOVER;
    v.code_bg_color = SURFACE_INPUT;
    v.hyperlink_color = ACCENT_TEXT;
    v.error_fg_color = DANGER;
    v.warn_fg_color = WARNING;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.noninteractive.bg_fill = SURFACE;
    v.widgets.noninteractive.weak_bg_fill = SURFACE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, HAIRLINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_SMALL);
    v.widgets.inactive.bg_fill = SURFACE_RAISED;
    v.widgets.inactive.weak_bg_fill = SURFACE_RAISED;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_SMALL);
    v.widgets.hovered.bg_fill = SURFACE_HOVER;
    v.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_SMALL);
    v.widgets.active.bg_fill = ACCENT_PRESSED;
    v.widgets.active.weak_bg_fill = ACCENT_PRESSED;
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(RADIUS_SMALL);
    v.widgets.open.bg_fill = SURFACE_HOVER;
    v.widgets.open.weak_bg_fill = SURFACE_HOVER;
    v.widgets.open.bg_stroke = Stroke::NONE;
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.open.corner_radius = CornerRadius::same(RADIUS_SMALL);
    style.visuals = v;
    ctx.set_style(style);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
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
        words.first().map(|w| w.chars().take(2).collect::<String>()).unwrap_or_else(|| "?".to_string()).to_uppercase()
    }
}

// Identity never relies on a rainbow palette: neutral circles with restrained
// initials keep the roster calm; the owner accent is applied by the row.
fn avatar_color(_ip: &str, _fallback: usize) -> Color32 {
    AVATAR_BG
}

struct PowerPalette {
    fill: Color32,
    icon: Color32,
}

fn power_palette(state: &str, hovered: bool) -> PowerPalette {
    match state {
        "connected" => PowerPalette {
            fill: if hovered { ACCENT_HOVER } else { ACCENT_PRESSED },
            icon: Color32::WHITE,
        },
        "connecting" | "starting" | "reconnecting" => PowerPalette {
            fill: WARNING_TINT,
            icon: WARNING,
        },
        "error" => PowerPalette {
            fill: DANGER_TINT,
            icon: DANGER,
        },
        _ => PowerPalette {
            fill: if hovered { SURFACE_HOVER } else { SURFACE_RAISED },
            icon: TEXT_SECONDARY,
        },
    }
}

// Flat tonal power control. No gradients, glows, inner rim or glow animation.
fn paint_power_button(painter: &egui::Painter, rect: Rect, state: &str, hovered: bool) {
    let palette = power_palette(state, hovered);
    let center = rect.center();
    let outer = rect.width().min(rect.height()) * 0.5;
    painter.circle_filled(center, outer, palette.fill);
    let c = center + Vec2::new(0.0, 0.5);
    let r = outer * 0.31;
    let stroke = Stroke::new(3.0_f32, palette.icon);
    let mut points = Vec::with_capacity(33);
    for i in 0..=32 {
        let angle = (-54.0_f32 + 288.0 * i as f32 / 32.0).to_radians();
        points.push(c + Vec2::new(angle.cos() * r, angle.sin() * r));
    }
    painter.add(Shape::line(points, stroke));
    painter.line_segment(
        [Pos2::new(c.x, c.y - r * 1.28), Pos2::new(c.x, c.y + r * 0.10)],
        Stroke::new(3.2_f32, palette.icon),
    );
}

// Flat in-app brand tile: muted violet square, white bolt, no glow or sparkle.
fn paint_brand_logo(painter: &egui::Painter, rect: Rect) {
    let map = |p: (f32, f32)| rect.left_top() + Vec2::new(p.0 * rect.width(), p.1 * rect.height());
    let radius = (rect.width().min(rect.height()) * 0.25).round() as u8;
    painter.rect_filled(rect, CornerRadius::same(radius), ACCENT_PRESSED);
    let triangles: [[(f32, f32); 3]; 4] = [
        [(0.50, 0.43), (0.57, 0.14), (0.13, 0.57)],
        [(0.50, 0.43), (0.13, 0.57), (0.50, 0.57)],
        [(0.50, 0.57), (0.43, 0.86), (0.87, 0.43)],
        [(0.50, 0.57), (0.87, 0.43), (0.50, 0.43)],
    ];
    for tri in &triangles {
        let pts: Vec<Pos2> = tri.iter().map(|p| map(*p)).collect();
        painter.add(Shape::convex_polygon(pts, Color32::WHITE, Stroke::NONE));
    }
}

// Flat buttons with one unambiguous state change. The stroke parameter remains
// for compatibility; primary and secondary buttons intentionally omit it.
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
    _stroke: Option<Stroke>,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = enabled && response.hovered();
    let bg = if !enabled {
        SURFACE_RAISED
    } else if hovered {
        hover_fill
    } else {
        fill
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg);
    let fg = if enabled { text_color } else { TEXT_MUTED };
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
        .hint_text(RichText::new(hint).size(font_size).color(TEXT_MUTED))
        .font(regular_font(font_size))
        .text_color(TEXT_PRIMARY)
        .margin(Margin::symmetric(12, 10))
        .desired_width(f32::INFINITY)
}
