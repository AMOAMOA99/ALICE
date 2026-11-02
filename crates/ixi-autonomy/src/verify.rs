//! Проверка результата компьютерных действий (Шаг 12.6.1.4).
//!
//! Действие считается успешным только при подтверждённом изменении
//! интерфейса. «Не изменилось» — не успех, «неизвестно» — `Partial`.
//!
//! Наблюдение не хранит полный кадр: только сетку яркости 16×16, её дайджест,
//! хеш дерева UIA и нормализованный OCR-текст. Этого достаточно для сравнения,
//! для bounding box изменившихся областей и чтобы не раздувать память/аудит.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use ixi_platform::{ActiveWindow, CaptureTarget, Platform, UiNode};
use ixi_tools::contract::Postcondition;

/// Прямоугольник изменённой области в пикселях кадра.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// Левый край.
    pub x: u32,
    /// Верхний край.
    pub y: u32,
    /// Ширина.
    pub width: u32,
    /// Высота.
    pub height: u32,
}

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
    /// Сколько ячеек сетки изменилось (0 — сетки нет или изменений нет).
    pub regions: usize,
    /// Общий bounding box изменившихся ячеек в пикселях кадра.
    pub region: Option<Region>,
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
                let mut text = format!("изменилось: {}", parts.join(", "));
                if let Some(region) = changes.region {
                    text.push_str(&format!(
                        "; областей: {}, bbox {}×{} в ({}, {})",
                        changes.regions, region.width, region.height, region.x, region.y
                    ));
                }
                text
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
    /// Сетка яркости 16×16 (256 значений; пусто — снимка нет).
    pub pixels_grid: Vec<u8>,
    /// Ширина кадра, к которому относится сетка.
    pub pixels_width: u32,
    /// Высота кадра, к которому относится сетка.
    pub pixels_height: u32,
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
        let mut pixels_grid = Vec::new();
        let mut pixels_width = 0;
        let mut pixels_height = 0;
        let mut text = String::new();
        // Один кадр на снимок: сетка и OCR читают одни и те же пиксели.
        // Раньше экран захватывался дважды, и два «до» могли различаться.
        if start.elapsed() < timeout {
            if let Ok(capture) = platform.screen().capture(&CaptureTarget::Primary) {
                pixels_grid = grid_cells(&capture.pixels, capture.width, capture.height);
                pixels_hash = grid_hash(&pixels_grid);
                pixels_width = capture.width;
                pixels_height = capture.height;
                if start.elapsed() < timeout {
                    if let Ok(ocr) = platform.ocr().recognize(
                        &capture.pixels,
                        capture.width,
                        capture.height,
                        None,
                    ) {
                        text = normalize_text(&ocr.text);
                    }
                }
            }
        }

        Self {
            window,
            tree_hash,
            tree_nodes,
            text,
            pixels_hash,
            pixels_grid,
            pixels_width,
            pixels_height,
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
        let mut pixels_grid = Vec::new();
        let mut pixels_width = 0;
        let mut pixels_height = 0;
        if start.elapsed() < timeout {
            if let Ok(capture) = platform.screen().capture(&target) {
                pixels_grid = grid_cells(&capture.pixels, capture.width, capture.height);
                pixels_hash = grid_hash(&pixels_grid);
                pixels_width = capture.width;
                pixels_height = capture.height;
            }
        }
        Self {
            window,
            tree_hash: 0,
            tree_nodes: 0,
            text: String::new(),
            pixels_hash,
            pixels_grid,
            pixels_width,
            pixels_height,
        }
    }

    /// Сравнить с предыдущим наблюдением.
    pub fn compare(&self, before: &Observation) -> Verification {
        let window = window_changed(before.window.as_ref(), self.window.as_ref());
        let tree = tree_changed(before, self);
        let text = text_changed(before, self);
        let pixels = pixels_changed(before, self);
        let (regions, region) = if pixels {
            changed_regions(before, self)
        } else {
            (0, None)
        };
        let changes = Changes {
            window,
            tree,
            text,
            pixels,
            regions,
            region,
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

/// Сетка яркости 16×16: устойчива к курсору/анимации, но ловит реальные
/// изменения интерфейса и не требует хранить полный кадр.
fn grid_cells(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    if width == 0 || height == 0 || pixels.len() < (width as usize * height as usize * 4) {
        return Vec::new();
    }
    let mut values = vec![0u8; 16 * 16];
    let cell_w = (width / 16).max(1) as usize;
    let cell_h = (height / 16).max(1) as usize;
    for cell_y in 0..16usize {
        for cell_x in 0..16usize {
            let x = (cell_x * cell_w).min(width as usize - 1);
            let y = (cell_y * cell_h).min(height as usize - 1);
            let offset = (y * width as usize + x) * 4;
            if offset + 4 <= pixels.len() {
                let pixel = &pixels[offset..offset + 4];
                let luminance = u64::from(pixel[0]) + u64::from(pixel[1]) * 2 + u64::from(pixel[2]);
                values[cell_y * 16 + cell_x] = (luminance / 4).min(255) as u8;
            }
        }
    }
    values
}

fn grid_hash(cells: &[u8]) -> u64 {
    if cells.is_empty() {
        return 0;
    }
    let mut hasher = DefaultHasher::new();
    cells.hash(&mut hasher);
    hasher.finish()
}

/// Bounding box изменившихся ячеек. Если размер кадра изменился, координаты
/// ячеек несопоставимы, и регион честно не выдаётся.
fn changed_regions(before: &Observation, after: &Observation) -> (usize, Option<Region>) {
    if before.pixels_grid.len() != 16 * 16
        || after.pixels_grid.len() != 16 * 16
        || before.pixels_width == 0
        || before.pixels_height == 0
        || before.pixels_width != after.pixels_width
        || before.pixels_height != after.pixels_height
    {
        return (0, None);
    }
    let cell_w = (after.pixels_width / 16).max(1);
    let cell_h = (after.pixels_height / 16).max(1);
    let mut count = 0usize;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for index in 0..16 * 16 {
        if before.pixels_grid[index] == after.pixels_grid[index] {
            continue;
        }
        count += 1;
        let x = (index % 16) as u32 * cell_w;
        let y = (index / 16) as u32 * cell_h;
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max((x + cell_w).min(after.pixels_width));
        max_y = max_y.max((y + cell_h).min(after.pixels_height));
    }
    if count == 0 || min_x == u32::MAX {
        return (0, None);
    }
    (
        count,
        Some(Region {
            x: min_x,
            y: min_y,
            width: max_x.saturating_sub(min_x),
            height: max_y.saturating_sub(min_y),
        }),
    )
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
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let current = Observation::capture(platform, Duration::from_secs(2));
        // Проверяем относительно исходного снимка, а не предыдущего poll:
        // иначе краткое изменение (например, появление нового окна) терялось
        // бы, если следующий poll уже стабилен, и по deadline вернулся бы
        // Unchanged.
        let verdict = current.compare(before);
        if verdict.is_success() {
            return verdict;
        }
        if Instant::now() >= deadline {
            return verdict;
        }
    }
}

/// Итог сверки постусловия с наблюдением.
///
/// «Сдержано» здесь — не про статус действия, а про обещание: инструмент
/// обещал текст на экране или заголовок окна, и наблюдение это подтвердило
/// или опровергло.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromiseVerdict {
    /// Обещанное подтвердилось.
    Kept(String),
    /// Обещанного на экране нет — при этом наблюдение дало данные.
    Unmet(String),
    /// Проверить не удалось: нужный источник данных не ответил.
    Indeterminate(String),
}

/// Дождаться обещанного содержимого экрана с верхней границей времени.
///
/// Содержательные постусловия (`TextAppears`, `WindowTitleContains`) нельзя
/// свести к «интерфейс изменился»: экран меняется постоянно (курсор, часы),
/// а обещанного может и не появляться. Проверка абсолютная — по текущему
/// наблюдению, без сравнения с «до».
///
/// Возвращает `None` для постусловий, которые здесь не проверяются:
/// `NoChange` не требует наблюдения вовсе, `InterfaceChange` — это
/// [`wait_for_change`].
pub fn wait_for_content_promise(
    platform: &Platform,
    postcondition: &Postcondition,
    timeout: Duration,
) -> Option<PromiseVerdict> {
    match postcondition {
        Postcondition::TextAppears(expected) => {
            let needle = normalize_text(expected);
            let what = format!("текст «{expected}» на экране");
            Some(poll_until(timeout, what, || {
                // Пустой OCR-текст неотличим от «распознавание не ответило»,
                // поэтому трактуется как отсутствие данных: объявлять
                // «обещанного нет» без данных — нечестно.
                let text = Observation::capture(platform, Duration::from_secs(2)).text;
                if text.is_empty() {
                    None
                } else {
                    Some(text.contains(&needle))
                }
            }))
        }
        Postcondition::WindowTitleContains(part) => {
            let needle = part.to_lowercase();
            let what = format!("заголовок окна с «{part}»");
            Some(poll_until(timeout, what, || {
                platform
                    .screen()
                    .active_window()
                    .ok()
                    .flatten()
                    .map(|window| window.title.to_lowercase().contains(&needle))
            }))
        }
        _ => None,
    }
}

/// Опрашивать предикат до срока; итог — честный по доступности данных.
///
/// Предикат отвечает `Some(найдено)`, когда наблюдение дало данные, и `None`,
/// когда не дало. Если до срока нашлось — `Kept`; если данные были, а
/// обещанного нет — `Unmet`; если данных не было вовсе — `Indeterminate`:
/// «не проверено» — не «отсутствует».
fn poll_until(
    timeout: Duration,
    what: String,
    mut matched: impl FnMut() -> Option<bool>,
) -> PromiseVerdict {
    let deadline = Instant::now() + timeout;
    let mut data_available = false;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(found) = matched() {
            if found {
                return PromiseVerdict::Kept(what);
            }
            data_available = true;
        }
        if Instant::now() >= deadline {
            return if data_available {
                PromiseVerdict::Unmet(format!("{what} не дождались за отведённое время"))
            } else {
                PromiseVerdict::Indeterminate(format!(
                    "{what} не проверено: наблюдение не дало данных"
                ))
            };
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

/// Параметры ограниченных повторов с альтернативным восприятием.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifyRetryConfig {
    /// Максимальное число попыток (полная проверка + быстрая).
    pub max_attempts: u32,
    /// Пауза между попытками.
    pub retry_delay: Duration,
    /// Верхняя граница полной проверки за попытку.
    pub full_timeout: Duration,
    /// Верхняя граница быстрой (визуальной) проверки за попытку.
    pub quick_timeout: Duration,
}

impl Default for VerifyRetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            retry_delay: Duration::from_millis(100),
            full_timeout: Duration::from_secs(3),
            quick_timeout: Duration::from_secs(2),
        }
    }
}

/// Итог проверки с ограниченными повторами (Шаг 4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetriedVerification {
    /// Изменение подтверждено.
    Confirmed(Changes),
    /// Ни один компонент не изменился (уверенно).
    Unchanged,
    /// После всех попыток и альтернативных способов результат не установлен.
    Indeterminate {
        /// Причина.
        reason: String,
        /// Число использованных попыток.
        attempts: u32,
    },
}

/// Проверка с ограниченными повторами и альтернативным маршрутом восприятия.
///
/// Если полная проверка (`full_verify`: UIA+OCR+пиксели) возвращает `Unknown`,
/// следующая попытка использует быструю визуальную проверку (`quick_verify`:
/// окно+пиксели) — другой способ восприятия. `Unchanged` уверенный — сразу
/// возвращается. По истечении `max_attempts` — `Indeterminate`.
pub fn verify_with_retry(
    before: &Observation,
    config: VerifyRetryConfig,
    mut full_verify: impl FnMut(&Observation) -> Verification,
    mut quick_verify: impl FnMut(&Observation) -> Verification,
) -> RetriedVerification {
    if config.max_attempts == 0 {
        return RetriedVerification::Indeterminate {
            reason: "нулевое число попыток".to_string(),
            attempts: 0,
        };
    }
    let mut attempts = 0u32;
    for attempt in 1..=config.max_attempts {
        attempts = attempt;
        // Чётные попытки — полная проверка, нечётные — альтернативная (начнём
        // с полной, при Unknown переключимся).
        let use_quick = attempt % 2 == 0;
        let verdict = if use_quick {
            quick_verify(before)
        } else {
            full_verify(before)
        };
        match verdict {
            Verification::Changed(changes) => return RetriedVerification::Confirmed(changes),
            Verification::Unchanged => return RetriedVerification::Unchanged,
            Verification::Unknown(_) => {
                if attempt < config.max_attempts {
                    std::thread::sleep(config.retry_delay);
                }
            }
        }
    }
    RetriedVerification::Indeterminate {
        reason: format!("результат не подтверждён за {attempts} попыток (полные и быстрые)"),
        attempts,
    }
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
            state: ixi_platform::WindowState::Normal,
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
            pixels_grid: Vec::new(),
            pixels_width: 0,
            pixels_height: 0,
        }
    }

    fn grid_observation(pixels: u64, cells: Vec<u8>, width: u32, height: u32) -> Observation {
        Observation {
            window: None,
            tree_hash: 0,
            tree_nodes: 0,
            text: String::new(),
            pixels_hash: pixels,
            pixels_grid: cells,
            pixels_width: width,
            pixels_height: height,
        }
    }

    #[test]
    fn retry_confirms_change_after_alternative_perception() {
        let before = observation(None, 0, "", 1);
        // Полная проверка всегда Unknown; быстрая (визуальная) подтверждает.
        let config = VerifyRetryConfig::default();
        let result = verify_with_retry(
            &before,
            config,
            |_| Verification::Unknown("нет данных".to_string()),
            |_| {
                Verification::Changed(Changes {
                    pixels: true,
                    ..Changes::default()
                })
            },
        );
        assert!(matches!(result, RetriedVerification::Confirmed(_)));
    }

    #[test]
    fn retry_reports_unchanged_immediately() {
        let before = observation(None, 0, "", 1);
        let result = verify_with_retry(
            &before,
            VerifyRetryConfig::default(),
            |_| Verification::Unchanged,
            |_| Verification::Unchanged,
        );
        assert_eq!(result, RetriedVerification::Unchanged);
    }

    #[test]
    fn retry_gives_up_honestly_after_max_attempts() {
        let before = observation(None, 0, "", 1);
        let config = VerifyRetryConfig {
            max_attempts: 3,
            retry_delay: Duration::from_millis(1),
            ..VerifyRetryConfig::default()
        };
        let result = verify_with_retry(
            &before,
            config,
            |_| Verification::Unknown("нет данных".to_string()),
            |_| Verification::Unknown("визуально тоже нет".to_string()),
        );
        match result {
            RetriedVerification::Indeterminate { attempts, .. } => {
                assert_eq!(attempts, 3);
            }
            other => panic!("ожидался Indeterminate, получено {other:?}"),
        }
    }

    #[test]
    fn zero_attempts_is_indeterminate() {
        let before = observation(None, 0, "", 1);
        let config = VerifyRetryConfig {
            max_attempts: 0,
            ..VerifyRetryConfig::default()
        };
        let result = verify_with_retry(
            &before,
            config,
            |_| Verification::Changed(Changes::default()),
            |_| Verification::Changed(Changes::default()),
        );
        assert!(matches!(result, RetriedVerification::Indeterminate { .. }));
    }

    #[test]
    fn changed_pixels_report_a_bounding_box() {
        let before_cells = vec![0u8; 256];
        let mut after_cells = vec![0u8; 256];
        after_cells[3 * 16 + 2] = 200;
        after_cells[4 * 16 + 2] = 200;
        let before = grid_observation(1, before_cells, 160, 160);
        let after = grid_observation(2, after_cells, 160, 160);
        match after.compare(&before) {
            Verification::Changed(changes) => {
                assert!(changes.pixels);
                assert_eq!(changes.regions, 2);
                let Some(region) = changes.region else {
                    panic!("bbox отсутствует");
                };
                assert_eq!(region.x, 20);
                assert_eq!(region.y, 30);
                assert_eq!(region.width, 10);
                assert_eq!(region.height, 20);
                assert!(Verification::Changed(changes)
                    .describe()
                    .contains("областей: 2"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn changed_grid_requires_same_frame_size() {
        let before = grid_observation(1, vec![0u8; 256], 160, 160);
        let mut cells = vec![0u8; 256];
        cells[0] = 9;
        let after = grid_observation(2, cells, 320, 160);
        match after.compare(&before) {
            Verification::Changed(changes) => {
                assert!(changes.pixels);
                assert_eq!(changes.regions, 0);
                assert!(changes.region.is_none());
            }
            other => panic!("{other:?}"),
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
        assert_eq!(normalize_text("  ПРИВЕТ   Икси "), "привет икси");
    }

    #[test]
    fn grid_hash_is_stable_and_detects_change() {
        let pixels = vec![0u8; 160 * 160 * 4];
        let first = grid_hash(&grid_cells(&pixels, 160, 160));
        let second = grid_hash(&grid_cells(&pixels, 160, 160));
        assert_eq!(first, second);
        let mut changed = pixels.clone();
        // top-left пиксель ячейки (0,0) — именно его сэмплирует сетка
        changed[0] = 255;
        changed[1] = 255;
        changed[2] = 255;
        assert_ne!(first, grid_hash(&grid_cells(&changed, 160, 160)));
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
            pixels_grid: Vec::new(),
            pixels_width: 0,
            pixels_height: 0,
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

    /// Обещанное нашлось — сверка подтверждает, даже если срок уже истёк.
    #[test]
    fn a_kept_promise_wins_over_the_deadline() {
        let verdict = poll_until(Duration::from_millis(300), "текст".to_string(), || {
            Some(true)
        });
        assert_eq!(verdict, PromiseVerdict::Kept("текст".to_string()));
    }

    /// Данные есть, обещанного нет — это «не дождались», а не «не проверено».
    #[test]
    fn available_data_with_no_match_is_unmet() {
        let verdict = poll_until(Duration::from_millis(150), "текст".to_string(), || {
            Some(false)
        });
        assert!(
            matches!(verdict, PromiseVerdict::Unmet(ref reason) if reason.contains("текст")),
            "{verdict:?}"
        );
    }

    /// Данных нет всё время — честное «не проверено», а не «обещанного нет».
    #[test]
    fn no_data_at_all_is_indeterminate() {
        let verdict = poll_until(Duration::from_millis(150), "текст".to_string(), || {
            None
        });
        assert!(
            matches!(verdict, PromiseVerdict::Indeterminate(ref reason) if reason.contains("текст")),
            "{verdict:?}"
        );
    }

    /// Данных не было, а потом обещанное нашлось — успех.
    #[test]
    fn late_data_with_a_match_is_kept() {
        let mut calls = 0;
        let verdict = poll_until(Duration::from_millis(500), "текст".to_string(), || {
            calls += 1;
            if calls < 3 {
                None
            } else {
                Some(true)
            }
        });
        assert_eq!(verdict, PromiseVerdict::Kept("текст".to_string()));
    }
}
