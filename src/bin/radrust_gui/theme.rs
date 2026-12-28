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

const AVATAR_BG: Color32 = Color32::from_rgb(41, 42, 53);

// Topology focus-view route semantics. They complement, not replace, the calm
// v0.2 surface hierarchy: only confirmed P2P uses bright green.
const TOPO_P2P: Color32 = SUCCESS;
const TOPO_RELAY: Color32 = Color32::from_rgb(124, 156, 196);
const TOPO_PENDING: Color32 = WARNING;
const TOPO_UNKNOWN: Color32 = Color32::from_rgb(124, 121, 139);

const RADIUS_SMALL: u8 = 8;
const RADIUS_TAG: u8 = 4;
const RADIUS_MEDIUM: u8 = 10;
const RADIUS_LARGE: u8 = 12;

const WINDOW_W: f32 = 440.0;
const WINDOW_H: f32 = 660.0;
const TOPOLOGY_W: f32 = 920.0;
const TITLEBAR_H: f32 = 38.0;

fn semibold() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
}

fn medium_family() -> FontFamily {
    FontFamily::Name(Arc::from("medium"))
}

fn mono_family() -> FontFamily {
    FontFamily::Name(Arc::from("mono-regular"))
}

fn mono_medium_family() -> FontFamily {
    FontFamily::Name(Arc::from("mono-medium"))
}

fn regular_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn semibold_font(size: f32) -> FontId {
    FontId::new(size, semibold())
}

fn medium_font(size: f32) -> FontId {
    FontId::new(size, medium_family())
}

fn mono_font(size: f32) -> FontId {
    FontId::new(size, mono_family())
}

fn mono_medium_font(size: f32) -> FontId {
    FontId::new(size, mono_medium_family())
}

fn label_regular(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color)
}

fn label_semi(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color).family(semibold())
}

fn label_medium(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color).family(medium_family())
}

fn label_mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color).family(mono_family())
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // Embedded OFL fonts keep the «Список» proportions identical on every
    // Windows installation. Standard egui fonts stay as glyph fallbacks.
    let embedded: [(&str, &[u8]); 5] = [
        ("onest-regular", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Onest-Regular.ttf"))),
        ("onest-medium", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Onest-Medium.ttf"))),
        ("onest-semibold", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Onest-SemiBold.ttf"))),
        ("plex-mono-regular", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/IBMPlexMono-Regular.ttf"))),
        ("plex-mono-medium", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/IBMPlexMono-Medium.ttf"))),
    ];
    for (name, bytes) in embedded {
        fonts.font_data.insert(name.to_string(), Arc::new(FontData::from_static(bytes)));
    }
    let default_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let default_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let with_fallback = |primary: &str, fallback: &[String]| -> Vec<String> {
        let mut list = vec![primary.to_string()];
        list.extend(fallback.iter().cloned());
        list
    };
    fonts.families.insert(FontFamily::Proportional, with_fallback("onest-regular", &default_prop));
    fonts.families.insert(FontFamily::Monospace, with_fallback("plex-mono-regular", &default_mono));
    fonts.families.insert(semibold(), with_fallback("onest-semibold", &default_prop));
    fonts.families.insert(medium_family(), with_fallback("onest-medium", &default_prop));
    fonts.families.insert(mono_family(), with_fallback("plex-mono-regular", &default_mono));
    fonts.families.insert(mono_medium_family(), with_fallback("plex-mono-medium", &default_mono));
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
