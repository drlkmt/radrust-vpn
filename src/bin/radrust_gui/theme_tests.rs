#[cfg(test)]
mod theme_tests {
    use super::*;

    fn channel(v: u8) -> f32 {
        let c = f32::from(v) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }
    fn luminance(c: Color32) -> f32 {
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }
    fn contrast(a: Color32, b: Color32) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn restrained_palette_meets_text_and_action_contrast() {
        for surface in [CANVAS, SURFACE, SURFACE_RAISED, SURFACE_HOVER] {
            assert!(contrast(TEXT_PRIMARY, surface) >= 12.0);
            assert!(contrast(TEXT_SECONDARY, surface) >= 7.0);
            assert!(contrast(TEXT_MUTED, surface) >= 4.8, "muted on {surface:?}");
        }
        for fill in [ACCENT, ACCENT_HOVER, DANGER_FILL, DANGER_FILL_HOVER] {
            assert!(contrast(Color32::WHITE, fill) >= 4.5, "label on {fill:?}");
        }
        assert!(contrast(SUCCESS, SURFACE) >= 9.0);
        assert!(contrast(WARNING, SURFACE) >= 7.0);
        assert!(contrast(DANGER, SURFACE) >= 6.0);
        assert!(contrast(ACCENT_TEXT, SURFACE) >= 6.0);
        // Accent is deliberately less saturated than the former #9146ff.
        let max = f32::from(ACCENT.b().max(ACCENT.r()));
        let min = f32::from(ACCENT.b().min(ACCENT.r()));
        let saturation = (max - min) / max;
        assert!(saturation < 0.5, "accent must stay muted, got {saturation}");
    }

    #[test]
    fn semantic_route_and_tag_colours_remain_readable() {
        for (fg, bg) in [
            (SUCCESS, lerp_color(SURFACE, SUCCESS, 0.12)),
            (TOPO_RELAY, lerp_color(SURFACE, TOPO_RELAY, 0.15)),
            (ACCENT_TEXT, lerp_color(SURFACE, ACCENT, 0.26)),
        ] {
            assert!(contrast(fg, bg) >= 4.5, "tag contrast for {fg:?} on {bg:?}");
        }
        assert!(contrast(TEXT_SECONDARY, AVATAR_BG) >= 4.5, "avatar initials must stay readable");
    }

    #[test]
    fn approved_icon_slots_match_the_penpot_contract() {
        assert_eq!((TITLEBAR_MARK_SIZE, TITLEBAR_BOLT_SIZE, TITLEBAR_CONTROL_SIZE), (28.0, 18.0, 16.0));
        assert_eq!((PROFILE_POWER_SIZE, WARNING_INFO_SIZE), (16.0, 15.0));
        assert_eq!((TOOL_ICON_SIZE, ROOM_ICON_SIZE), (16.0, 16.0));
        assert_eq!((PARTICIPANT_COPY_SIZE, PARTICIPANT_MORE_SIZE), (14.0, 16.0));
        assert_eq!((HEALTH_ICON_SIZE, MOTION_ICON_SIZE, FILTER_CHEVRON_SIZE), (14.0, 16.0, 12.0));
        assert_eq!((MODAL_CHECK_CIRCLE_SIZE, MODAL_CHECK_SIZE), (26.0, 16.0));
        assert_eq!((UPDATER_ORBIT_SIZE, UPDATER_SHIELD_SIZE), (32.0, 18.0));
        assert_eq!((UPDATER_STATUS_CHECK_SIZE, UPDATER_WARNING_INFO_SIZE), (16.0, 14.0));
        assert_eq!(HUB_BOLT_SIZE, 28.0);
    }
}
