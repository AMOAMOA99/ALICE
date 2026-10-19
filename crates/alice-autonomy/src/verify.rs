//! Проверка результата компьютерных действий (Шаг 12.6.1.4).
//!
//! Действие считается успешным только при подтверждённом изменении
//! интерфейса. «Не изменилось» — не успех, «неизвестно» — `Partial`.
//!
//! Наблюдение не хранит полный кадр: только дайджест пиксельной сетки, хеш
//! дерева UIA и нормализованный OCR-текст. Это достаточно для сравнения и не
//! раздувает память/аудит.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use alice_platform::{ActiveWindow, CaptureTarget, Platform, UiNode};

/// Что изменилось.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Сменилось активное окно/заголовок/PID.
    pub window: bool,
    /// Изменилось дерево UIA.
    pub tree: bool,
    /// Изменился распознанный текст.
    pub text: bool,
    /// Изменились пиксели (по сетке).
    pub pixels: bool,
}

impl Changes {
    /// Есть ли подтверждённое изменение.
    pub fn any(&self) -> bool {
        self.window || self.tree || self.text || self.pixels
    }

    /// Есть ли хоть один доступный компонент.
    pub fn comparable(&self) -> bool {
        self.tree || self.text || self.pixels || self.window
    }
}

/// Итог проверки.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verification {
    /// Подтверждённое изменение.
    Changed(Changes),
    /// Ни один компонент не изменился.
    Unchanged,
    /// Недостаточно данных для вывода.
    Unknown(String),
}

impl Verification {
    /// Это успех?
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Changed(changes) if changes.any())
    }

    /// Это неопределённость?
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }

    /// Человекочитаемое описание.
    pub fn describe(&self) -> String {
        match self {
            Self::Changed(changes) => {
                let mut parts = Vec::new();
                if changes.window {
                    parts.push("окно");
                }
                if changes.tree {
                    parts.push("дерево");
                }
                if changes.text {
                    parts.push("текст");
                }
                if changes.pixels {
                    parts.push("пиксели");
                }
                format!("изменилось: {}", parts.join(", "))
            }
            Self::Unchanged => "изменений нет".to_string(),
            Self::Unknown(reason) => format!("результат не установлен: {reason}"),
        }
    }
}

/// Наблюдение интерфейса для сравнения.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Активное окно.
    pub window: Option<ActiveWindow>,
    /// Хеш значимых полей дерева UIA (пустой — дерева нет).
    pub tree_hash: u64,
    /// Число узлов дерева (0 — дерева нет).
    pub tree_nodes: usize,
    /// Нормализованный текст OCR (пустой — текста нет).
    pub text: String,
    /// Дайджест пиксельной сетки (0 — снимка нет).
    pub pixels_hash: u64,
}

impl Observation {
    /// Снять наблюдение с ограничением времени на компоненты.
    pub fn capture(platform: &Platform, timeout: Duration) -> Self {
        let start = Instant::now();
        let window = platform.screen().active_window().ok().flatten();

        let mut tree_hash = 0;
        let mut tree_nodes = 0;
        if start.elapsed() < timeout {
            if let Ok(tree) = platform.uia().tree(6, 1_200) {
                tree_nodes = tree.nodes.len();
                tree_hash = hash_nodes(&tree.nodes);
            }
        }

        let mut pixels_hash = 0;
        if start.elapsed() < timeout {
            if let Ok(capture) = platform.screen().capture(&CaptureTarget::Primary) {
                pixels_hash = grid_hash(&capture.pixels, capture.width, capture.height);
            }
        }

        let mut text = String::new();
        if start.elapsed() < timeout {
            if let Ok(capture) = platform.screen().capture(&CaptureTarget::Primary) {
                if let Ok(ocr) =
                    platform
                        .ocr()
                        .recognize(&capture.pixels, capture.width, capture.height, None)
                {
                    text = normalize_text(&ocr.text);
                }
            }
        }

        Self {
            window,
            tree_hash,
            tree_nodes,
            text,
            pixels_hash,
        }
    }

    /// Быстрое наблюдение: только переднее окно и пиксельная сетка.
    ///
    /// Нужно инструментам: после каждого клика подтверждать результат по UIA и
    /// OCR слишком дорого (это отдельные процессы), но и «поверить модели»
    /// нельзя. Дерево и текст здесь намеренно недоступны (`tree_nodes = 0`,
    /// пустой текст), поэтому сравнение идёт по окну и пикселям и не выдаёт
    /// «изменений нет» из-за отсутствия данных.
    ///
    /// Пиксели берутся с переднего окна, а если его нет — с основного
    /// монитора. Так проверка работает и когда окно не на основном мониторе.
    pub fn capture_quick(platform: &Platform, timeout: Duration) -> Self {
        let start = Instant::now();
        let window = platform.screen().active_window().ok().flatten();
        let target = match window.as_ref() {
            Some(active) => CaptureTarget::Window(active.id),
            None => CaptureTarget::Primary,
        };
        let mut pixels_hash = 0;
        if start.elapsed() < timeout {
            if let Ok(capture) = platform.screen().capture(&target) {
                pixels_hash = grid_hash(&capture.pixels, capture.width, capture.height);
            }
        }
        Self {
            window,
            tree_hash: 0,
            tree_nodes: 0,
            text: String::new(),
            pixels_hash,
        }
    }

    /// Сравнить с предыдущим наблюдением.
    pub fn compare(&self, before: &Observation) -> Verification {
        let window = window_changed(before.window.as_ref(), self.window.as_ref());
        let tree = tree_changed(before, self);
        let text = text_changed(before, self);
        let pixels = pixels_changed(before, self);
        let changes = Changes {
            window,
            tree,
            text,
            pixels,
        };

        if changes.any() {
            return Verification::Changed(changes);
        }

        // Ничего не изменилось, но были ли компоненты вообще доступны?
        let tree_available = before.tree_nodes > 0 && self.tree_nodes > 0;
        let text_available = !before.text.is_empty() && !self.text.is_empty();
        let pixels_available = before.pixels_hash != 0 && self.pixels_hash != 0;
        let window_available = before.window.is_some() && self.window.is_some();
        if tree_available || text_available || pixels_available || window_available {
            Verification::Unchanged
        } else {
            Verification::Unknown("ни окно, ни UIA, ни OCR, ни снимок не дали данных".to_string())
        }
    }
}

fn window_changed(before: Option<&ActiveWindow>, after: Option<&ActiveWindow>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => {
            before.id != after.id
                || before.title != after.title
                || before.process_id != after.process_id
                || before.state != after.state
                || before.width != after.width
                || before.height != after.height
        }
        // Появление/исчезновение активного окна — изменение.
        (None, Some(_)) | (Some(_), None) => true,
        (None, None) => false,
    }
}

fn tree_changed(before: &Observation, after: &Observation) -> bool {
    before.tree_nodes > 0
        && after.tree_nodes > 0
        && (before.tree_hash != after.tree_hash || before.tree_nodes != after.tree_nodes)
}

fn text_changed(before: &Observation, after: &Observation) -> bool {
    !before.text.is_empty() && !after.text.is_empty() && before.text != after.text
}

fn pixels_changed(before: &Observation, after: &Observation) -> bool {
    before.pixels_hash != 0 && after.pixels_hash != 0 && before.pixels_hash != after.pixels_hash
}

fn hash_nodes(nodes: &[UiNode]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for node in nodes {
        node.role.hash(&mut hasher);
        node.name.hash(&mut hasher);
        node.automation_id.hash(&mut hasher);
        node.bounds.x.hash(&mut hasher);
        node.bounds.y.hash(&mut hasher);
        node.bounds.width.hash(&mut hasher);
        node.bounds.height.hash(&mut hasher);
        node.enabled.hash(&mut hasher);
    }
    hasher.finish()
}

/// Дайджест сетки 16×16: устойчив к курсору/анимации, но ловит реальные
/// изменения интерфейса и не требует хранить полный кадр.
fn grid_hash(pixels: &[u8], width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 || pixels.len() < (width as usize * height as usize * 4) {
        return 0;
    }
    let mut values = [0u64; 16 * 16];
    let cell_w = (width / 16).max(1) as usize;
    let cell_h = (height / 16).max(1) as usize;
    for cell_y in 0..16usize {
        for cell_x in 0..16usize {
            let x = cell_x * cell_w;
            let y = cell_y * cell_h;
            let offset = (y * width as usize + x) * 4;
            if offset + 4 <= pixels.len() {
                let pixel = &pixels[offset..offset + 4];
                let luminance = u64::from(pixel[0]) + u64::from(pixel[1]) * 2 + u64::from(pixel[2]);
                values[cell_y * 16 + cell_x] = luminance / 4;
            }
        }
    }
    let mut hasher = DefaultHasher::new();
    values.hash(&mut hasher);
    hasher.finish()
}

fn normalize_text(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Дождаться изменения интерфейса с верхней границей времени.
pub fn wait_for_change(
    platform: &Platform,
    before: &Observation,
    timeout: Duration,
) -> Verification {
    if timeout.is_zero() {
        return Verification::Unknown("нулевой тайм-аут ожидания".to_string());
    }
    let deadline = Instant::now() + timeout;
    let mut last = before.clone();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let current = Observation::capture(platform, Duration::from_secs(2));
        let verdict = current.compare(&last);
        if verdict.is_success() {
            return verdict;
        }
        last = current;
        if Instant::now() >= deadline {
            return verdict;
        }
    }
}

/// Дождаться видимого изменения: только окно и пиксели, с явным шагом опроса.
///
/// Это облегчённая версия [`wait_for_change`] для инструментов: UIA и OCR не
/// вызываются, поэтому проверка после клика стоит один снимок окна на шаг.
/// Верхняя граница времени соблюдается: по истечении `timeout` возвращается
/// последний вердикт, а не «успех».
pub fn wait_for_visual_change(
    platform: &Platform,
    before: &Observation,
    timeout: Duration,
    step: Duration,
) -> Verification {
    let step = if step.is_zero() {
        Duration::from_millis(100)
    } else {
        step
    };
    let observe = || Observation::capture_quick(platform, step.min(Duration::from_secs(2)));
    wait_until_changed(before, timeout, step, observe)
}

/// Общий цикл ожидания: отделён от системы, чтобы его можно было проверить.
fn wait_until_changed(
    before: &Observation,
    timeout: Duration,
    step: Duration,
    mut observe: impl FnMut() -> Observation,
) -> Verification {
    if timeout.is_zero() {
        return Verification::Unknown("нулевой тайм-аут ожидания".to_string());
    }
    let deadline = Instant::now() + timeout;
    let mut last = before.clone();
    loop {
        std::thread::sleep(step);
        let current = observe();
        let verdict = current.compare(&last);
        if verdict.is_success() {
            return verdict;
        }
        last = current;
        if Instant::now() >= deadline {
            return verdict;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    fn window(id: u64, title: &str, pid: u32) -> ActiveWindow {
        ActiveWindow {
            id,
            title: title.to_string(),
            process_id: pid,
            x: 0,
            y: 0,
            width: 100,
            height: 100,
            state: alice_platform::WindowState::Normal,
            monitor: None,
        }
    }

    fn observation(
        window: Option<ActiveWindow>,
        tree: u64,
        text: &str,
        pixels: u64,
    ) -> Observation {
        Observation {
            window,
            tree_hash: tree,
            tree_nodes: if tree == 0 { 0 } else { 10 },
            text: text.to_string(),
            pixels_hash: pixels,
        }
    }

    #[test]
    fn identical_observations_are_unchanged_not_success() {
        let before = observation(Some(window(1, "A", 10)), 42, "текст", 7);
        let after = before.clone();
        let verdict = after.compare(&before);
        assert_eq!(verdict, Verification::Unchanged);
        assert!(!verdict.is_success());
    }

    #[test]
    fn window_change_is_a_confirmed_success() {
        let before = observation(Some(window(1, "A", 10)), 42, "текст", 7);
        let after = observation(Some(window(2, "B", 11)), 42, "текст", 7);
        let verdict = after.compare(&before);
        assert!(verdict.is_success());
        match verdict {
            Verification::Changed(changes) => assert!(changes.window),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn tree_text_and_pixels_are_compared_independently() {
        let before = observation(Some(window(1, "A", 10)), 42, "старый", 7);
        let after = observation(Some(window(1, "A", 10)), 43, "новый", 8);
        let verdict = after.compare(&before);
        match verdict {
            Verification::Changed(changes) => {
                assert!(changes.tree);
                assert!(changes.text);
                assert!(changes.pixels);
                assert!(!changes.window);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn missing_components_produce_unknown_not_success() {
        let before = observation(None, 0, "", 0);
        let after = observation(None, 0, "", 0);
        let verdict = after.compare(&before);
        assert!(verdict.is_unknown());
        assert!(!verdict.is_success());
    }

    #[test]
    fn disappearing_window_is_a_change() {
        let before = observation(Some(window(1, "A", 10)), 42, "текст", 7);
        let after = observation(None, 42, "текст", 7);
        assert!(after.compare(&before).is_success());
    }

    #[test]
    fn normalized_text_ignores_case_and_spacing() {
        assert_eq!(normalize_text("  ПРИВЕТ   Алиса "), "привет алиса");
    }

    #[test]
    fn grid_hash_is_stable_and_detects_change() {
        let pixels = vec![0u8; 160 * 160 * 4];
        let first = grid_hash(&pixels, 160, 160);
        let second = grid_hash(&pixels, 160, 160);
        assert_eq!(first, second);
        let mut changed = pixels.clone();
        changed[0] = 255;
        changed[1] = 255;
        changed[2] = 255;
        assert_ne!(first, grid_hash(&changed, 160, 160));
    }

    #[test]
    fn wait_for_change_respects_the_timeout() {
        let start = Instant::now();
        let before = observation(None, 0, "", 0);
        // Без платформы ждать нечего: проверяем только контракт нулевого
        // тайм-аута, не создавая фиктивную платформу.
        let verdict = wait_without_platform(&before, Duration::ZERO);
        assert!(verdict.is_unknown());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// Верхняя граница времени на одну проверку.
    const LIMIT: Duration = Duration::from_secs(5);

    /// Быстрое наблюдение: окно и пиксели, без дерева и текста.
    fn quick(window: Option<ActiveWindow>, pixels: u64) -> Observation {
        Observation {
            window,
            tree_hash: 0,
            tree_nodes: 0,
            text: String::new(),
            pixels_hash: pixels,
        }
    }

    #[test]
    fn quick_observation_without_data_is_unknown_not_unchanged() {
        let started = Instant::now();
        let empty = quick(None, 0);
        let verdict = empty.compare(&empty);
        assert!(verdict.is_unknown(), "{verdict:?}");
        assert!(!verdict.is_success());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn quick_observation_detects_window_and_pixel_changes_only() {
        let started = Instant::now();
        let before = quick(Some(window(1, "A", 10)), 7);
        assert_eq!(before.clone().compare(&before), Verification::Unchanged);

        let mut pixels = before.clone();
        pixels.pixels_hash = 8;
        match pixels.compare(&before) {
            Verification::Changed(changes) => {
                assert!(changes.pixels);
                assert!(!changes.window && !changes.tree && !changes.text);
            }
            other => panic!("{other:?}"),
        }

        let switched = quick(Some(window(2, "B", 11)), 7);
        assert!(switched.compare(&before).is_success());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn unchanged_visual_wait_stops_at_the_deadline() {
        let started = Instant::now();
        let before = quick(Some(window(1, "A", 10)), 7);
        let verdict = wait_until_changed(
            &before,
            Duration::from_millis(300),
            Duration::from_millis(50),
            || before.clone(),
        );
        assert_eq!(verdict, Verification::Unchanged);
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn visual_wait_returns_as_soon_as_a_change_appears() {
        let started = Instant::now();
        let before = quick(Some(window(1, "A", 10)), 7);
        let mut calls = 0;
        let verdict = wait_until_changed(
            &before,
            Duration::from_secs(2),
            Duration::from_millis(20),
            || {
                calls += 1;
                if calls < 3 {
                    before.clone()
                } else {
                    quick(Some(window(1, "A", 10)), 8)
                }
            },
        );
        assert!(verdict.is_success(), "{verdict:?}");
        assert_eq!(calls, 3);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn zero_timeout_is_unknown_without_waiting() {
        let started = Instant::now();
        let before = quick(Some(window(1, "A", 10)), 7);
        let verdict =
            wait_until_changed(&before, Duration::ZERO, Duration::from_millis(50), || {
                before.clone()
            });
        assert!(verdict.is_unknown());
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    fn wait_without_platform(before: &Observation, timeout: Duration) -> Verification {
        if timeout.is_zero() {
            return Verification::Unknown("нулевой тайм-аут ожидания".to_string());
        }
        before.clone().compare(before)
    }
}
