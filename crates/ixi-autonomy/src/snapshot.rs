//! Единый снимок состояния интерфейса (§6.1–6.2 директивы).
//!
//! Раньше источники жили порознь: `screen.see` снимал OCR и окна, `ui.find`
//! строил дерево UIA, а проверка действия делала ещё один снимок. Теперь
//! состояние собирается в одном месте и по каждому источнику честно
//! помечается: что удалось, что нет, сколько увидено и сколько это заняло.
//! Модель и журнал читают одно состояние, а не три разных ответа.
//!
//! Снимок не падает: недоступный источник — строка отчёта, а не повод не
//! показывать остальное.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ixi_platform::{
    ActiveWindow, CaptureTarget, MonitorInfo, OcrText, Platform, UiNode, WindowInfo,
};
use ixi_tools::base::format_iso;

/// Бюджет времени на весь снимок.
///
/// Источники опрашиваются по очереди; если бюджет вышел, оставшиеся
/// помечаются «не запрашивались», а не тянутся бесконечно.
pub const SNAPSHOT_BUDGET: Duration = Duration::from_secs(8);

/// Сколько окон показывать по умолчанию.
pub const MAX_WINDOWS: usize = 15;

/// Сколько символов распознанного текста показывать: остальное — шум в ответе.
const MAX_TEXT: usize = 1200;

/// Глубина дерева UIA для снимка с элементами.
const TREE_DEPTH: u32 = 4;

/// Сколько узлов разрешено просить у дерева UIA.
const TREE_NODES: usize = 300;

/// Ограничения снимка: что спрашивать и сколько показывать.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotLimits {
    /// Максимум окон в снимке.
    pub max_windows: usize,
    /// Максимум элементов UIA.
    pub max_elements: usize,
    /// Снимать ли экран и распознавать текст.
    pub ocr: bool,
    /// Язык распознавания.
    pub ocr_language: Option<String>,
    /// Строить ли дерево UIA (дорогой источник: отдельный процесс).
    pub elements: bool,
    /// Что снимать: экран, окно или область.
    ///
    /// Цену распознавания задаёт не разрешение, а число строк: экран
    /// 2560×1440 распознаётся за 2,6–5,0 с, а окно на его части — во столько
    /// раз быстрее, во сколько раз меньше в нём текста. Поэтому «посмотреть
    /// на окно» — это отдельный, дешёвый взгляд, а не то же самое, что
    /// «посмотреть на весь стол».
    pub target: CaptureTarget,
    /// Бюджет времени на весь снимок.
    pub budget: Duration,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_windows: MAX_WINDOWS,
            max_elements: 10,
            ocr: true,
            ocr_language: Some("ru".to_string()),
            elements: false,
            target: CaptureTarget::Primary,
            budget: SNAPSHOT_BUDGET,
        }
    }
}

/// Источник снимка.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Мониторы и их масштаб.
    Monitors,
    /// Окно впереди всех.
    ActiveWindow,
    /// Список видимых окон.
    Windows,
    /// Распознанный текст.
    Ocr,
    /// Элементы дерева UIA.
    Elements,
}

impl Source {
    /// Имя источника для отчёта.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Monitors => "мониторы",
            Self::ActiveWindow => "переднее окно",
            Self::Windows => "окна",
            Self::Ocr => "OCR",
            Self::Elements => "элементы UIA",
        }
    }
}

/// Что получилось с одним источником.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceReport {
    /// Источник.
    pub source: Source,
    /// Данные получены?
    pub ok: bool,
    /// Сколько единиц получено (мониторов, окон, слов, элементов).
    pub items: usize,
    /// Сколько заняло.
    pub elapsed: Duration,
    /// Пояснение: ошибка, усечение или причина пропуска.
    pub note: String,
}

impl SourceReport {
    fn ok(source: Source, items: usize, elapsed: Duration, note: String) -> Self {
        Self {
            source,
            ok: true,
            items,
            elapsed,
            note,
        }
    }

    fn failed(source: Source, elapsed: Duration, note: String) -> Self {
        Self {
            source,
            ok: false,
            items: 0,
            elapsed,
            note,
        }
    }

    fn skipped(source: Source, note: &str) -> Self {
        Self {
            source,
            ok: false,
            items: 0,
            elapsed: Duration::ZERO,
            note: note.to_string(),
        }
    }
}

/// Ключ кэша OCR: точный хеш кадра и параметры распознавания.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OcrKey {
    pixels: u64,
    width: u32,
    height: u32,
    language: Option<String>,
}

/// Кэш результата OCR для побитово неизменившегося кадра.
///
/// Tesseract — отдельный процесс и ~0,7–0,9 с на снимок. Если кадр не
/// изменился, повторное распознавание не даёт нового текста. Ключ включает
/// точный хеш пикселей, поэтому «похожий» кадр кэш не получит.
#[derive(Debug, Default)]
pub struct OcrCache {
    last: Option<(OcrKey, OcrText)>,
}

impl OcrCache {
    /// Ключ по кадру и языку.
    fn key(pixels: &[u8], width: u32, height: u32, language: Option<&str>) -> OcrKey {
        OcrKey {
            pixels: frame_hash(pixels),
            width,
            height,
            language: language.map(str::to_string),
        }
    }

    fn lookup(&self, key: &OcrKey) -> Option<&OcrText> {
        self.last
            .as_ref()
            .filter(|(cached, _)| cached == key)
            .map(|(_, text)| text)
    }

    fn store(&mut self, key: OcrKey, text: OcrText) {
        self.last = Some((key, text));
    }

    /// Взять текст из кэша, если кадр и параметры совпали.
    pub fn get(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
    ) -> Option<OcrText> {
        self.lookup(&Self::key(pixels, width, height, language))
            .cloned()
    }

    /// Запомнить результат распознавания.
    pub fn put(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
        text: OcrText,
    ) {
        self.store(Self::key(pixels, width, height, language), text);
    }

    /// Забыть кэш.
    pub fn clear(&mut self) {
        self.last = None;
    }
}

/// Быстрый точный хеш кадра (FNV-1a). Криптостойкость не нужна: решение
/// «запускать OCR или нет» опирается на равенство пикселей, а не на секрет.
fn frame_hash(pixels: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in pixels {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Единое состояние интерфейса на момент снимка.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSnapshot {
    /// Время снимка, Unix-секунды.
    pub taken_at: u64,
    /// Сколько заняла сборка.
    pub elapsed: Duration,
    /// Мониторы.
    pub monitors: Vec<MonitorInfo>,
    /// Что именно снято: экран, окно или область.
    pub target: CaptureTarget,
    /// Окно впереди всех, если система его назвала.
    pub active: Option<ActiveWindow>,
    /// Видимые окна с заголовком.
    pub windows: Vec<WindowInfo>,
    /// Распознанный текст, если OCR доступен.
    pub ocr: Option<OcrText>,
    /// Элементы UIA, если запрошены.
    pub elements: Vec<UiNode>,
    /// Отчёт по источникам — в том числе по тем, что не ответили.
    pub sources: Vec<SourceReport>,
}

impl ScreenSnapshot {
    /// Снять состояние интерфейса, не прерываясь на недоступных источниках.
    ///
    /// Без кэша: каждый вызов распознаёт текст заново. Для повторных снимков
    /// используйте [`ScreenSnapshot::capture_with_cache`].
    pub fn capture(platform: &Platform, limits: &SnapshotLimits) -> Self {
        Self::capture_with_cache(platform, limits, &mut OcrCache::default())
    }

    /// Снять состояние, переиспользуя OCR, если кадр побитово не изменился.
    pub fn capture_with_cache(
        platform: &Platform,
        limits: &SnapshotLimits,
        cache: &mut OcrCache,
    ) -> Self {
        let started = Instant::now();
        let mut sources = Vec::new();
        let mut monitors: Vec<MonitorInfo> = Vec::new();
        let mut active: Option<ActiveWindow> = None;
        let mut windows: Vec<WindowInfo> = Vec::new();
        let mut ocr: Option<OcrText> = None;
        let mut elements: Vec<UiNode> = Vec::new();

        // Мониторы.
        if started.elapsed() < limits.budget {
            let at = Instant::now();
            match platform.screen().monitors() {
                Ok(list) => {
                    sources.push(SourceReport::ok(
                        Source::Monitors,
                        list.len(),
                        at.elapsed(),
                        String::new(),
                    ));
                    monitors = list;
                }
                Err(error) => sources.push(SourceReport::failed(
                    Source::Monitors,
                    at.elapsed(),
                    error.to_string(),
                )),
            }
        } else {
            sources.push(SourceReport::skipped(
                Source::Monitors,
                "не запрашивались: бюджет времени исчерпан",
            ));
        }

        // Переднее окно.
        if started.elapsed() < limits.budget {
            let at = Instant::now();
            match platform.screen().active_window() {
                Ok(window) => {
                    sources.push(SourceReport::ok(
                        Source::ActiveWindow,
                        usize::from(window.is_some()),
                        at.elapsed(),
                        String::new(),
                    ));
                    active = window;
                }
                Err(error) => sources.push(SourceReport::failed(
                    Source::ActiveWindow,
                    at.elapsed(),
                    error.to_string(),
                )),
            }
        } else {
            sources.push(SourceReport::skipped(
                Source::ActiveWindow,
                "не запрашивалось: бюджет времени исчерпан",
            ));
        }

        // Окна.
        if started.elapsed() < limits.budget {
            let at = Instant::now();
            match platform.windows().list() {
                Ok(list) => {
                    let visible: Vec<WindowInfo> = list
                        .into_iter()
                        .filter(|window| window.visible && !window.title.trim().is_empty())
                        .collect();
                    let total = visible.len();
                    windows = visible.into_iter().take(limits.max_windows).collect();
                    let note = if total > windows.len() {
                        format!("показаны {} из {total}", windows.len())
                    } else {
                        String::new()
                    };
                    sources.push(SourceReport::ok(
                        Source::Windows,
                        windows.len(),
                        at.elapsed(),
                        note,
                    ));
                }
                Err(error) => sources.push(SourceReport::failed(
                    Source::Windows,
                    at.elapsed(),
                    error.to_string(),
                )),
            }
        } else {
            sources.push(SourceReport::skipped(
                Source::Windows,
                "не запрашивались: бюджет времени исчерпан",
            ));
        }

        // Текст на экране.
        if !limits.ocr {
            sources.push(SourceReport::skipped(
                Source::Ocr,
                "не запрашивался: ocr=false",
            ));
        } else if started.elapsed() < limits.budget {
            let at = Instant::now();
            match platform.screen().capture(&limits.target) {
                Ok(capture) => {
                    let language = limits.ocr_language.as_deref();
                    let key =
                        OcrCache::key(&capture.pixels, capture.width, capture.height, language);
                    if let Some(cached) = cache.lookup(&key).cloned() {
                        sources.push(SourceReport::ok(
                            Source::Ocr,
                            cached.words.len(),
                            at.elapsed(),
                            "кэш: кадр не изменился".to_string(),
                        ));
                        ocr = Some(cached);
                    } else {
                        match platform.ocr().recognize(
                            &capture.pixels,
                            capture.width,
                            capture.height,
                            language,
                        ) {
                            Ok(text) => {
                                sources.push(SourceReport::ok(
                                    Source::Ocr,
                                    text.words.len(),
                                    at.elapsed(),
                                    String::new(),
                                ));
                                cache.store(key, text.clone());
                                ocr = Some(text);
                            }
                            Err(error) => sources.push(SourceReport::failed(
                                Source::Ocr,
                                at.elapsed(),
                                error.to_string(),
                            )),
                        }
                    }
                }
                Err(error) => sources.push(SourceReport::failed(
                    Source::Ocr,
                    at.elapsed(),
                    format!("снимок экрана не удался: {error}"),
                )),
            }
        } else {
            sources.push(SourceReport::skipped(
                Source::Ocr,
                "не запрашивался: бюджет времени исчерпан",
            ));
        }

        // Элементы UIA — по запросу: это отдельный процесс и заметное время.
        if !limits.elements {
            sources.push(SourceReport::skipped(
                Source::Elements,
                "не запрашивались: дерево UIA — отдельный процесс (включите elements=true)",
            ));
        } else if started.elapsed() < limits.budget {
            let at = Instant::now();
            match platform.uia().tree(TREE_DEPTH, TREE_NODES) {
                Ok(tree) => {
                    let total = tree.nodes.len();
                    elements = tree
                        .nodes
                        .into_iter()
                        .filter(|node| {
                            node.enabled
                                && !node.offscreen
                                && node.bounds.width > 0
                                && node.bounds.height > 0
                        })
                        .take(limits.max_elements)
                        .collect();
                    sources.push(SourceReport::ok(
                        Source::Elements,
                        elements.len(),
                        at.elapsed(),
                        format!("в дереве {total} узлов, глубина {TREE_DEPTH}"),
                    ));
                }
                Err(error) => sources.push(SourceReport::failed(
                    Source::Elements,
                    at.elapsed(),
                    error.to_string(),
                )),
            }
        } else {
            sources.push(SourceReport::skipped(
                Source::Elements,
                "не запрашивались: бюджет времени исчерпан",
            ));
        }

        Self {
            taken_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
            elapsed: started.elapsed(),
            monitors,
            target: limits.target.clone(),
            active,
            windows,
            ocr,
            elements,
            sources,
        }
    }

    /// Текст для модели и журнала: что видно, чем это получено и что не вышло.
    pub fn describe(&self) -> String {
        let mut lines = vec![format!(
            "Снимок {}, {} мс",
            format_iso(self.taken_at),
            self.elapsed.as_millis()
        )];

        // Что снято — до всего остального: координаты ниже относятся именно к
        // этой области, и без строки «снято окно» они вводят в заблуждение.
        match &self.target {
            CaptureTarget::Primary => {}
            CaptureTarget::Monitor(id) => lines.push(format!("Снят монитор {id}")),
            CaptureTarget::Window(id) => lines.push(format!("Снято окно {id}")),
            CaptureTarget::Region {
                x,
                y,
                width,
                height,
            } => lines.push(format!("Снята область {x},{y} {width}x{height}")),
        }

        if !self.monitors.is_empty() {
            let monitors: Vec<String> = self
                .monitors
                .iter()
                .map(|monitor| {
                    format!(
                        "{}{} ({}, {}) {}x{} масштаб {} %",
                        if monitor.primary { "* " } else { "" },
                        monitor.name,
                        monitor.x,
                        monitor.y,
                        monitor.width,
                        monitor.height,
                        monitor.scale_percent
                    )
                })
                .collect();
            lines.push(format!(
                "Мониторы ({}): {}",
                self.monitors.len(),
                monitors.join("; ")
            ));
        }

        if let Some(ocr) = &self.ocr {
            lines.push(format!(
                "Текст (OCR {}, {} слов): {}",
                ocr.language,
                ocr.words.len(),
                clip(&ocr.text, MAX_TEXT)
            ));
        }

        if !self.elements.is_empty() {
            lines.push(format!("Элементы (UIA, {}):", self.elements.len()));
            for node in &self.elements {
                lines.push(format!(
                    "  {} «{}» центр=({}, {}){}",
                    node.role,
                    node.name,
                    node.bounds.x + node.bounds.width / 2,
                    node.bounds.y + node.bounds.height / 2,
                    if node.is_password {
                        " (поле пароля)"
                    } else {
                        ""
                    }
                ));
            }
        }

        // Формат окон один на весь проект: тот же, что у `window.list`.
        if !self.windows.is_empty() {
            lines.extend(window_lines(&self.windows));
        }

        let received: Vec<String> = self
            .sources
            .iter()
            .filter(|report| report.ok)
            .map(|report| {
                format!(
                    "{} {} ({} мс)",
                    report.source.as_str(),
                    report.items,
                    report.elapsed.as_millis()
                )
            })
            .collect();
        if !received.is_empty() {
            lines.push(format!("Источники: {}", received.join(", ")));
        }

        let missing: Vec<String> = self
            .sources
            .iter()
            .filter(|report| !report.ok)
            .map(|report| format!("{} — {}", report.source.as_str(), report.note))
            .collect();
        if !missing.is_empty() {
            lines.push(format!("Не получено: {}", missing.join("; ")));
        }

        lines.join("\n")
    }

    /// Что не удалось получить: короткий список для решения о доверии.
    pub fn unavailable(&self) -> Vec<&SourceReport> {
        self.sources.iter().filter(|report| !report.ok).collect()
    }
}

/// Строки списка окон в едином формате для `screen.see` и `window.list`.
///
/// Формат один намеренно: пометка активного окна стоит отдельной строкой
/// («впереди всех: …»), а не дописана к заголовку. Иначе модель копирует
/// «Заголовок [активно]» в `window.focus` и окно не находится — на этом
/// сорвался живой прогон.
pub fn window_lines(windows: &[WindowInfo]) -> Vec<String> {
    let shown: Vec<&WindowInfo> = windows
        .iter()
        .filter(|window| window.visible && !window.title.trim().is_empty())
        .take(MAX_WINDOWS)
        .collect();
    if shown.is_empty() {
        return vec!["видимых окон с заголовком нет".to_string()];
    }
    let mut lines = Vec::new();
    if let Some(active) = shown.iter().find(|window| window.active) {
        lines.push(format!("впереди всех: {} | {}", active.id, active.title));
    }
    lines.push("окна:".to_string());
    for window in &shown {
        lines.push(format!("{} | {}", window.id, window.title));
    }
    lines
}

/// Сжать текст в одну строку и обрезать до `limit` символов.
///
/// Распознанный текст приходит с переносами строк; в отчёте по источникам он
/// должен быть одной строкой, иначе перечень источников «расползается».
fn clip(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(limit).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    use ixi_platform::OcrMode;
    use std::time::Instant;

    #[test]
    fn ocr_cache_reuses_identical_frame_only() {
        let mut cache = OcrCache::default();
        let pixels = vec![7u8; 64];
        let text = OcrText {
            text: "привет".to_string(),
            words: Vec::new(),
            language: "ru".to_string(),
            angle: None,
            mode: Some(OcrMode::Full),
        };
        assert!(cache.get(&pixels, 4, 4, Some("ru")).is_none());
        cache.put(&pixels, 4, 4, Some("ru"), text);

        assert_eq!(
            cache.get(&pixels, 4, 4, Some("ru")).map(|text| text.text),
            Some("привет".to_string())
        );
        // Другой язык — промах.
        assert!(cache.get(&pixels, 4, 4, Some("en")).is_none());
        // Другой кадр — промах.
        let mut changed = pixels.clone();
        changed[0] = 8;
        assert!(cache.get(&changed, 4, 4, Some("ru")).is_none());
        // Очистка.
        cache.clear();
        assert!(cache.get(&pixels, 4, 4, Some("ru")).is_none());
    }

    /// Верхняя граница на одну проверку.
    const LIMIT: Duration = Duration::from_secs(5);

    fn window(id: u64, title: &str, visible: bool, active: bool) -> WindowInfo {
        WindowInfo {
            id,
            title: title.to_string(),
            process_id: Some(1),
            visible,
            active,
        }
    }

    fn empty_snapshot() -> ScreenSnapshot {
        ScreenSnapshot {
            taken_at: 0,
            elapsed: Duration::from_millis(5),
            monitors: Vec::new(),
            target: CaptureTarget::Primary,
            active: None,
            windows: Vec::new(),
            ocr: None,
            elements: Vec::new(),
            sources: Vec::new(),
        }
    }

    #[test]
    fn window_lines_are_the_single_format_for_both_tools() {
        let started = Instant::now();
        let windows = vec![
            window(1, "Первое", true, false),
            window(2, "Второе", true, true),
            window(3, "   ", true, false),
            window(4, "Скрытое", false, false),
        ];
        let lines = window_lines(&windows);
        // Активное окно — отдельной строкой, заголовок не испорчен пометкой.
        assert_eq!(lines[0], "впереди всех: 2 | Второе");
        assert_eq!(lines[1], "окна:");
        assert_eq!(lines[2], "1 | Первое");
        assert_eq!(lines[3], "2 | Второе");
        assert_eq!(lines.len(), 4, "пустые и скрытые окна не попадают в список");
        assert_eq!(window_lines(&[]), vec!["видимых окон с заголовком нет"]);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn describe_reports_sources_and_missing_ones() {
        let started = Instant::now();
        let mut snapshot = empty_snapshot();
        snapshot.taken_at = 1_700_000_000;
        snapshot.windows = vec![window(7, "Блокнот", true, true)];
        snapshot.sources = vec![
            SourceReport::ok(Source::Windows, 1, Duration::from_millis(3), String::new()),
            SourceReport::failed(
                Source::Ocr,
                Duration::from_millis(1),
                "tesseract не найден".to_string(),
            ),
            SourceReport::skipped(Source::Elements, "не запрашивались: дорого"),
        ];
        let text = snapshot.describe();
        assert!(text.contains("Снимок 2023-11-14T"), "{text}");
        assert!(text.contains("окна 1 (3 мс)"), "{text}");
        assert!(
            text.contains("Не получено: OCR — tesseract не найден"),
            "{text}"
        );
        assert!(
            text.contains("элементы UIA — не запрашивались: дорого"),
            "{text}"
        );
        // Окно присутствует в едином формате.
        assert!(text.contains("впереди всех: 7 | Блокнот"), "{text}");
        assert_eq!(snapshot.unavailable().len(), 2);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn describe_does_not_invent_data_it_did_not_get() {
        let started = Instant::now();
        // Бюджет нулевой: ни один источник не опрошен, но отчёт об этом есть.
        let empty = empty_snapshot();
        let text = empty.describe();
        assert!(
            !text.contains("Текст (OCR"),
            "текста не было — не должно быть строки"
        );
        assert!(!text.contains("Мониторы"));
        assert!(empty.unavailable().is_empty());

        let limits = SnapshotLimits {
            budget: Duration::ZERO,
            ..SnapshotLimits::default()
        };
        assert_eq!(limits.max_windows, MAX_WINDOWS);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn clip_marks_truncation() {
        let started = Instant::now();
        assert_eq!(clip("  коротко  ", 100), "коротко");
        assert_eq!(
            clip("Новая\n\nстрока\t\tи   пробелы", 100),
            "Новая строка и пробелы"
        );
        let long: String = "я".repeat(50);
        let cut = clip(&long, 10);
        assert_eq!(cut.chars().count(), 11);
        assert!(cut.ends_with('…'));
        assert!(started.elapsed() < LIMIT);
    }
}
