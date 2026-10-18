//! Визуальные токены ALICE (VE-1).
//!
//! Единая палитра, типографика, радиусы и отступы. Все экраны используют
//! только эти значения — «случайных» цветов в интерфейсе быть не должно.

use eframe::egui::{self, Color32};

/// Глубокий фон: не чёрный, а тёмно-фиолетовый «космос».
pub const BG: Color32 = Color32::from_rgb(15, 12, 26);
/// Панель.
pub const PANEL: Color32 = Color32::from_rgb(19, 15, 32);
/// Карточка.
pub const CARD: Color32 = Color32::from_rgb(25, 20, 42);
/// Карточка под курсором.
pub const CARD_HOVER: Color32 = Color32::from_rgb(34, 27, 56);
/// Тонкая граница.
pub const LINE: Color32 = Color32::from_rgb(48, 38, 76);
/// Основной текст.
pub const TEXT: Color32 = Color32::from_rgb(230, 226, 246);
/// Вторичный текст.
pub const MUTED: Color32 = Color32::from_rgb(134, 124, 160);
/// Акцент ALICE.
pub const VIOLET: Color32 = Color32::from_rgb(167, 139, 250);
/// Холодный акцент.
pub const CYAN: Color32 = Color32::from_rgb(103, 232, 249);
/// Успех.
pub const OK: Color32 = Color32::from_rgb(134, 239, 172);
/// Предупреждение.
pub const WARN: Color32 = Color32::from_rgb(251, 191, 114);
/// Ошибка.
#[allow(dead_code)]
pub const ERR: Color32 = Color32::from_rgb(248, 113, 113);

/// Размеры текста (дизайн-система; часть токенов используется по мере роста UI).
#[allow(dead_code)]
pub mod text {
    /// Заголовок экрана.
    pub const TITLE: f32 = 18.0;
    /// Крупный заголовок.
    pub const HERO: f32 = 24.0;
    /// Основной текст.
    pub const BODY: f32 = 13.0;
    /// Мелкий текст.
    pub const SMALL: f32 = 10.0;
    /// Подпись секции.
    pub const LABEL: f32 = 8.0;
}

/// Отступы и радиусы (дизайн-система).
#[allow(dead_code)]
pub mod space {
    /// Минимальный отступ.
    pub const XS: f32 = 4.0;
    /// Малый.
    pub const SM: f32 = 8.0;
    /// Средний.
    pub const MD: f32 = 12.0;
    /// Большой.
    pub const LG: f32 = 16.0;
    /// Радиус карточки.
    pub const RADIUS: f32 = 10.0;
    /// Радиус панели.
    pub const RADIUS_LG: f32 = 12.0;
}

/// Применить палитру к контексту egui.
pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BG;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_stroke.color = LINE;
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.hovered.bg_fill = CARD_HOVER;
    visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
    visuals.widgets.active.bg_fill = CARD_HOVER;
    visuals.selection.bg_fill = VIOLET.gamma_multiply(0.35);
    visuals.hyperlink_color = VIOLET;
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    // Поля ввода не должны быть «чёрными дырами»: фон карточки, тонкая
    // граница и мягкий фокус в цвете ALICE.
    visuals.extreme_bg_color = egui::Color32::from_rgb(17, 13, 29);
    visuals.faint_bg_color = CARD;
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, LINE);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, VIOLET.gamma_multiply(0.5));
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, VIOLET);
    visuals.widgets.open.bg_fill = CARD;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, LINE);
    ctx.set_visuals(visuals);

    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.visuals.text_cursor.stroke = egui::Stroke::new(1.2, CYAN);
        // Плавные переходы наведения/нажатия: интерфейс не «щёлкает»,
        // а мягко переливается между состояниями.
        style.animation_time = 0.16;
        style.visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(9);
        style.visuals.widgets.active.corner_radius = egui::CornerRadius::same(9);
        style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(9);
        style.visuals.widgets.hovered.expansion = 1.5;
        style.visuals.widgets.active.expansion = 0.5;
    });
}

/// Цвет состояния.
#[allow(dead_code)]
pub fn state_color(state: crate::motion::CoreState) -> Color32 {
    use crate::motion::CoreState;
    match state {
        CoreState::Idle => MUTED,
        CoreState::Listening => CYAN,
        CoreState::Thinking => VIOLET,
        CoreState::Speaking => OK,
        CoreState::Executing => CYAN,
        CoreState::Success => OK,
        CoreState::Warning => WARN,
        CoreState::Error => ERR,
        CoreState::Paused => MUTED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_distinct_and_readable() {
        // Контраст текста к фону: грубая проверка, что текст не «сливается».
        let luminance = |color: Color32| {
            0.2126 * f32::from(color.r())
                + 0.7152 * f32::from(color.g())
                + 0.0722 * f32::from(color.b())
        };
        assert!(luminance(TEXT) > luminance(BG) + 80.0);
        assert_ne!(BG, PANEL);
        assert_ne!(PANEL, CARD);
        assert_ne!(VIOLET, CYAN);
    }

    #[test]
    fn every_state_has_a_color() {
        use crate::motion::CoreState;
        for state in [
            CoreState::Idle,
            CoreState::Listening,
            CoreState::Thinking,
            CoreState::Speaking,
            CoreState::Executing,
            CoreState::Success,
            CoreState::Warning,
            CoreState::Error,
            CoreState::Paused,
        ] {
            let _ = state_color(state);
        }
    }
}
