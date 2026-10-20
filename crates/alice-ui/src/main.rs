//! ALICE — нативное окно интерфейса (Этап 15).
//!
//! Композиция: тёмный HUD, три колонки (навигация, центр, состояние),
//! верхняя панель с поиском, нижняя панель ввода, карточки и телеметрия.
//! Центральный элемент — объёмное 3D-ядро ALICE (сфера, орбиты, параллакс,
//! окклюзия), а не плоская иконка.
//!
//! Приложение нативное (Rust + egui), без браузера. Бизнес-логика остаётся
//! в ядре: чат идёт через `alice-ai`, озвучка — через `alice-platform`
//! (Silero), состояние — через публичные API.

// Оконное приложение не должно открывать консоль рядом с собой — ни в
// release, ни в debug. Для отладочного вывода используйте журнал в окне.
#![windows_subsystem = "windows"]

use alice_telemetry as metrics;

use alice_ui::{audio, motion, theme, vision};
// Путь к памяти и разбор профиля ресурсов — из composition root: одна
// реализация для окна и CLI (ADR-0015).
use alice_runtime::{memory_path, resources_profile};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;

use motion::{CoreState, Motion, Quality};
use theme::{BG, CARD, CARD_HOVER, CYAN, LINE, MUTED, OK, PANEL, TEXT, VIOLET, WARN};

/// Звучит ли сейчас озвучка ответа.
///
/// Состояние `Speaking` раньше не сбрасывалось: ответ давно прозвучал, а
/// интерфейс продолжал показывать «Говорю». Поток озвучки снимает флаг по
/// завершении, и интерфейс возвращается в «Готово» или «Слушаю».
static SPEECH_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Поколение озвучки. Новый ответ или «замолчи» увеличивают его, и старый
/// поток видит, что его работа больше не нужна: очередь не продолжается,
/// ответы не накладываются друг на друга.
static SPEECH_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Настройки голоса. Хранятся отдельно от `AliceApp`, чтобы поток озвучки
/// не зависел от кадра интерфейса.
#[derive(Debug, Clone)]
struct SpeechPrefs {
    voice: String,
    volume: f32,
    pause_ms: u16,
    /// Темп: 100 — как синтезирует модель, 95 — чуть медленнее.
    speed: u16,
    /// Тон: 0 — как в модели, -5 — чуть ниже.
    pitch: i16,
}

impl Default for SpeechPrefs {
    fn default() -> Self {
        Self {
            voice: "xenia".to_string(),
            volume: 1.0,
            pause_ms: alice_voice::text::SENTENCE_PAUSE_MS,
            speed: 95,
            pitch: -5,
        }
    }
}

static SPEECH_PREFS: OnceLock<Mutex<SpeechPrefs>> = OnceLock::new();

/// Одновременно звучит только один фрагмент: поколения сменяются, но два
/// проигрывания не пересекаются.
static SPEECH_PLAYBACK: Mutex<()> = Mutex::new(());

fn lock_playback() -> std::sync::MutexGuard<'static, ()> {
    match SPEECH_PLAYBACK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn speech_prefs() -> SpeechPrefs {
    let lock = SPEECH_PREFS.get_or_init(|| Mutex::new(SpeechPrefs::default()));
    match lock.lock() {
        Ok(prefs) => prefs.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn set_speech_prefs(prefs: SpeechPrefs) {
    let lock = SPEECH_PREFS.get_or_init(|| Mutex::new(SpeechPrefs::default()));
    match lock.lock() {
        Ok(mut current) => *current = prefs,
        Err(poisoned) => *poisoned.into_inner() = prefs,
    }
}

/// Вкладки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Home,
    Chat,
    Vision,
    Memory,
    Files,
    Projects,
    Skills,
    Scenarios,
    Abilities,
    Settings,
    Journal,
}

impl Tab {
    const ALICE: [Tab; 6] = [
        Tab::Home,
        Tab::Chat,
        Tab::Vision,
        Tab::Memory,
        Tab::Files,
        Tab::Projects,
    ];
    const ACTIONS: [Tab; 2] = [Tab::Skills, Tab::Scenarios];
    const SETUP: [Tab; 3] = [Tab::Abilities, Tab::Settings, Tab::Journal];

    fn label(self) -> &'static str {
        match self {
            Self::Home => "Центр",
            Self::Chat => "Диалог",
            Self::Vision => "Зрение",
            Self::Memory => "Память",
            Self::Files => "Файлы",
            Self::Projects => "Проекты",
            Self::Skills => "Навыки",
            Self::Scenarios => "Сценарии",
            Self::Abilities => "Способности",
            Self::Settings => "Настройки",
            Self::Journal => "Журнал",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    User,
    Alice,
    System,
}

#[derive(Clone, Debug)]
struct Message {
    role: Role,
    text: String,
    at: Instant,
}

/// Возможности платформы и модели (меняются редко).
///
/// Живые счётчики живут в `metrics::Metrics`: их собирает фоновый поток.
#[derive(Clone, Debug, Default)]
struct Status {
    platform: bool,
    model: bool,
    model_name: String,
    voice: bool,
    silero: bool,
    microphone: bool,
    ocr: bool,
    uia: bool,
}

enum Answer {
    /// Ответ и список выполненных действий (пустой, если их не было).
    Reply {
        text: String,
        actions: Vec<String>,
    },
    Failed(String),
}

struct AliceApp {
    tab: Tab,
    messages: Vec<Message>,
    draft: String,
    status: Status,
    /// Результат фоновой проверки компонентов.
    status_rx: Option<Receiver<(Status, Vec<String>)>>,
    /// Когда компоненты проверялись в последний раз.
    status_at: Instant,
    logs: Vec<String>,
    start: Instant,
    motion: Motion,
    state: CoreState,
    last_state: CoreState,
    profile: &'static str,
    palette: bool,
    palette_query: String,
    search: String,
    busy: bool,
    answer_rx: Option<Receiver<Answer>>,
    voice_on: bool,
    /// Голос Silero: xenia / kseniya / baya.
    voice_name: String,
    /// Громкость озвучки, 0.3–1.0.
    voice_volume: f32,
    /// Пауза между фразами, мс.
    voice_pause_ms: u16,
    /// Темп речи, %: 100 — обычный, меньше — медленнее.
    voice_speed: u16,
    /// Тон, %: 0 — обычный, меньше — ниже.
    voice_pitch: i16,
    level: f32,
    listening: bool,
    mic: audio::MicMonitor,
    /// Фоновый сбор телеметрии (не блокирует кадр).
    sampler: metrics::Sampler,
    /// Последний полученный снимок телеметрии.
    metrics: metrics::Metrics,
    /// Накопленное время анимации в секундах (не зависит от частоты кадров).
    clock: f32,
    /// Реальный замер частоты кадров: (кадры, окно замера).
    fps: f32,
    fps_frames: u32,
    fps_since: Instant,
    fps_worst: f32,
    /// Пользователь перебил озвучку и ждёт новой команды.
    barged_in: bool,
    /// Промежуточный результат распознавания (подсказка в поле ввода).
    voice_hint: String,
    /// Какое устройство записи слушается.
    mic_device: String,
    /// Держатель тёплой модели: сервер не перезапускается на каждый вопрос.
    model: ModelHost,
    /// Вопросы о подтверждении рискованных действий из потока модели.
    confirm_rx: Receiver<ConfirmationAsk>,
    /// Очередь вопросов: пользователь отвечает по одному.
    confirmations: VecDeque<ConfirmationAsk>,
    memory_category: String,
    memory_key: String,
    memory_value: String,
    memory_error: Option<String>,
    file_view: Option<(String, String)>,
    project_status: Option<String>,
    /// Активные напоминания: (когда сработать, что сказать).
    reminders: Vec<(Instant, String)>,
    /// Последний записанный снимок настроек: чтобы не писать файл каждый кадр.
    settings_saved: String,
    /// «Как ALICE видит экран»: снимок, текст и окна; обновляется в фоне.
    vision: Arc<Mutex<vision::ScreenView>>,
    /// Текстура последнего показанного снимка (пересоздаётся при новом снимке).
    vision_texture: Option<egui::TextureHandle>,
    /// Когда снимок был переведён в текстуру.
    vision_shown_at: Option<Instant>,
}

/// Проверить компоненты в фоне: окно не должно замирать.
///
/// `probe()` и перечисление устройств запускают Python и могут занимать
/// секунды. Результат возвращается в интерфейс через канал.
fn detect_status() -> (Status, Vec<String>) {
    let mut status = Status::default();
    let mut logs = Vec::new();
    let Ok(platform) = alice_platform::Platform::current() else {
        logs.push("Платформа недоступна".to_string());
        return (status, logs);
    };
    status.platform = true;
    match alice_ai::LocalRuntime::discover() {
        Ok(runtime) => {
            let installed = alice_ai::builtin_catalog()
                .into_iter()
                .filter(|spec| runtime.is_installed(spec))
                .collect::<Vec<_>>();
            status.model = !installed.is_empty();
            status.model_name = installed
                .iter()
                .max_by(|left, right| {
                    left.parameters_b
                        .partial_cmp(&right.parameters_b)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|spec| spec.id.to_string())
                .unwrap_or_else(|| "не установлена".to_string());
            if !status.model {
                let expected = alice_ai::builtin_catalog()
                    .iter()
                    .map(|spec| spec.file)
                    .collect::<Vec<_>>()
                    .join(", ");
                logs.push(format!("Модель не найдена; ожидалось: {expected}"));
            }
        }
        Err(error) => {
            status.model = false;
            status.model_name = "runtime недоступен".to_string();
            logs.push(format!("runtime llama.cpp недоступен: {error}"));
        }
    }
    status.silero = platform.silero_available();
    // Голос доступен, если есть любой синтез: Silero или Piper.
    status.voice = status.silero || platform.speech().voices().is_ok();
    status.microphone = platform.microphone().devices().is_ok();
    status.ocr = platform.ocr().languages().is_ok();
    status.uia = platform.uia().probe().is_ok();
    (status, logs)
}

impl AliceApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (model, confirm_rx) = ModelHost::start();
        let mut app = Self {
            tab: Tab::Home,
            messages: Vec::new(),
            draft: String::new(),
            status: Status::default(),
            status_rx: None,
            status_at: Instant::now(),
            logs: Vec::new(),
            start: Instant::now(),
            motion: Motion::new(Quality::Balanced),
            state: CoreState::Idle,
            last_state: CoreState::Idle,
            // Balanced выбирает самую качественную модель, которая влезает
            // в память (сейчас это Qwen3-4B). Eco оставляем для слабых машин.
            profile: "Balanced",
            palette: false,
            palette_query: String::new(),
            search: String::new(),
            busy: false,
            answer_rx: None,
            voice_on: true,
            voice_name: "xenia".to_string(),
            voice_volume: 1.0,
            voice_pause_ms: alice_voice::text::SENTENCE_PAUSE_MS,
            voice_speed: 95,
            voice_pitch: -5,
            level: 0.0,
            listening: false,
            mic: audio::MicMonitor::start(),
            sampler: metrics::Sampler::start(memory_path()),
            metrics: metrics::Metrics::default(),
            clock: 0.0,
            fps: 0.0,
            fps_frames: 0,
            fps_since: Instant::now(),
            fps_worst: 999.0,
            barged_in: false,
            voice_hint: String::new(),
            mic_device: String::new(),
            model,
            confirm_rx,
            confirmations: VecDeque::new(),
            memory_category: "preferences".to_string(),
            memory_key: String::new(),
            memory_value: String::new(),
            memory_error: None,
            file_view: None,
            project_status: None,
            reminders: Vec::new(),
            settings_saved: String::new(),
            vision: Arc::new(Mutex::new(vision::ScreenView::default())),
            vision_texture: None,
            vision_shown_at: None,
        };
        // Настройки переживают перезапуск: голос, профиль, качество, вкладка.
        if let Some(saved) = SavedSettings::load() {
            app.apply_saved(saved);
        }
        app.settings_saved = app.settings_snapshot();
        app.refresh_status();
        // Греем модель и синтез речи параллельно с окном: первый ответ и
        // первая озвучка не ждут загрузку.
        app.model.prewarm(app.profile);
        warm_speech();
        app
    }

    /// Перебивание: пользователь заговорил — ALICE замолкает и слушает.
    ///
    /// Работает только когда ALICE действительно говорит, и только по
    /// заметно более громкому сигналу, чем адаптивный фон (см. `audio.rs`).
    fn handle_barge_in(&mut self) {
        if self.state != CoreState::Speaking {
            self.barged_in = false;
            return;
        }
        let floor = self.mic.floor();
        let threshold = (floor + 0.14).clamp(0.18, 0.62);
        if self.mic.available() && self.level > threshold {
            stop_speech();
            self.state = CoreState::Listening;
            self.listening = true;
            self.mic.set_listening(true);
            self.barged_in = true;
            self.log("перебивание: озвучка остановлена, слушаю".into());
        }
    }

    /// Полное обновление возможностей платформы и модели.
    ///
    /// Живые счётчики (RAM, процессы, окна) собирает фоновый `metrics::Sampler`,
    /// поэтому здесь остаются только редкие проверки: их видно в «Способностях».
    fn refresh_status(&mut self) {
        if self.status_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("alice-status".into())
            .spawn(move || {
                let _ = tx.send(detect_status());
            })
            .ok();
        self.status_rx = Some(rx);
    }

    /// Забрать результат фоновой проверки, не блокируя окно.
    fn poll_status(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.status_rx else {
            return;
        };
        match rx.try_recv() {
            Ok((status, logs)) => {
                self.status = status;
                for line in logs {
                    self.log(line);
                }
                self.status_rx = None;
                self.log("Проверка компонентов завершена".into());
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.status_rx = None;
            }
        }
    }

    fn log(&mut self, line: String) {
        self.logs.push(format!("[{}] {line}", self.uptime()));
        if self.logs.len() > 600 {
            self.logs.remove(0);
        }
    }

    fn uptime(&self) -> String {
        let elapsed = self.start.elapsed().as_secs();
        format!(
            "{:02}:{:02}:{:02}",
            elapsed / 3600,
            (elapsed / 60) % 60,
            elapsed % 60
        )
    }

    fn send(&mut self) {
        let text = self.draft.trim().to_string();
        if text.is_empty() || self.busy {
            return;
        }
        self.draft.clear();
        self.messages.push(Message {
            role: Role::User,
            text: text.clone(),
            at: Instant::now(),
        });
        self.tab = Tab::Chat;
        self.log(format!("запрос: {text}"));
        // Напоминание - это таймер, модель тут не нужна.
        if let Some((delay, what)) = parse_reminder(&text) {
            let minutes = delay.as_secs() as f32 / 60.0;
            let when = if minutes >= 1.0 {
                format!("через {minutes:.0} мин")
            } else {
                format!("через {} с", delay.as_secs())
            };
            self.reminders.push((Instant::now() + delay, what.clone()));
            self.messages.push(Message {
                role: Role::Alice,
                text: format!("Напомню {when}: {what}"),
                at: Instant::now(),
            });
            self.log(format!("Напоминание поставлено: {what}"));
            self.state = CoreState::Success;
            return;
        }
        // Погода: открываем браузер и читаем экран зрением, в фоне.
        if is_weather_command(&text) {
            self.messages.push(Message {
                role: Role::System,
                text: "Открываю погоду в браузере и смотрю на экран.".into(),
                at: Instant::now(),
            });
            self.log("Погода: смотрю экран браузера".into());
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("alice-weather".into())
                .spawn(move || {
                    let _ = tx.send(weather_answer());
                })
                .ok();
            self.busy = true;
            self.state = CoreState::Thinking;
            self.answer_rx = Some(rx);
            return;
        }
        // Простые команды выполняем сразу: языковая модель на них тратит
        // 10-15 секунд, хотя действие известно заранее.
        if let Some(reply) = fast_command(&text) {
            self.messages.push(Message {
                role: Role::Alice,
                text: reply,
                at: Instant::now(),
            });
            self.state = CoreState::Success;
            self.log("Быстрая команда выполнена".into());
            return;
        }
        self.busy = true;
        self.state = CoreState::Thinking;
        // Модель уже загружена в фоновом потоке: ждём только генерацию.
        self.answer_rx = self.model.ask(text, self.profile);
    }

    /// Спросить пользователя о рискованном действии, если модель его ждёт.
    ///
    /// Решение о подтверждении принимает ядро (`alice_security`), а не модель:
    /// модель не может ни подтвердить действие за пользователя, ни обойти
    /// вопрос. Пока окно показывает вопрос, поток модели ждёт ответа и не
    /// выполняет действие.
    fn poll_confirmation(&mut self, ctx: &egui::Context) {
        while let Ok(ask) = self.confirm_rx.try_recv() {
            self.confirmations.push_back(ask);
        }
        let Some(ask) = self.confirmations.front() else {
            return;
        };
        let (description, action) = (ask.description.clone(), ask.action.clone());
        let mut answer = None;
        egui::Window::new("Нужно подтверждение")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(description);
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("действие: {action}"))
                        .small()
                        .weak(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Выполнить").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Отмена").clicked() {
                        answer = Some(false);
                    }
                });
            });
        if let Some(answer) = answer {
            if let Some(ask) = self.confirmations.pop_front() {
                let _ = ask.answer.send(answer);
            }
        }
        // Пока вопрос не решён, кадры идут дальше: окно не должно мертветь.
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn poll_answer(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.answer_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Answer::Reply { text, actions }) => {
                // Что именно сделано - видно в диалоге, а не только в ответе.
                for action in &actions {
                    self.messages.push(Message {
                        role: Role::System,
                        text: format!("Действие: {action}"),
                        at: Instant::now(),
                    });
                }
                self.messages.push(Message {
                    role: Role::Alice,
                    text: text.clone(),
                    at: Instant::now(),
                });
                self.busy = false;
                self.answer_rx = None;
                self.log("ответ получен".into());
                self.state = if self.voice_on {
                    CoreState::Speaking
                } else {
                    CoreState::Success
                };
                if self.voice_on {
                    speak_async(text);
                }
                ctx.request_repaint();
            }
            Ok(Answer::Failed(reason)) => {
                self.messages.push(Message {
                    role: Role::System,
                    text: format!("Ответ невозможен: {reason}"),
                    at: Instant::now(),
                });
                self.busy = false;
                self.answer_rx = None;
                self.log(format!("ошибка: {reason}"));
                self.state = CoreState::Error;
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.answer_rx = None;
            }
        }
    }

    /// Объёмное ядро ALICE — «реактор».
    ///
    /// Порядок слоёв: аура → задние орбиты, частицы и спутники → сфера с
    /// меридианами и параллелями (рельеф) → терминатор, блик и ободок →
    /// передние орбиты → эквалайзер на реальном уровне микрофона → светило.
    ///
    /// Анимация идёт от накопленных часов приложения, поэтому не зависит от
    /// того, как часто egui решил перерисовать кадр.
    fn core_3d(&mut self, ui: &mut egui::Ui, size: f32) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        let painter = ui.painter();
        let center = rect.center();
        let time = self.clock;
        let motion = self.motion.animate && !self.motion.reduced;
        let quality = self.motion.quality;
        let spin = self.state.spin();
        let radius = size * 0.252;
        let active = matches!(
            self.state,
            CoreState::Listening
                | CoreState::Speaking
                | CoreState::Thinking
                | CoreState::Executing
                | CoreState::Success
        );
        let level = if self.listening {
            self.level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        // «Энергия» ядра: при прослушивании — реальный голос, иначе состояние.
        let energy = if self.listening {
            0.30 + level * 0.70
        } else {
            match self.state {
                CoreState::Speaking => 0.62,
                CoreState::Thinking => 0.38,
                CoreState::Executing => 0.46,
                CoreState::Success => 0.70,
                CoreState::Error | CoreState::Warning => 0.30,
                _ => 0.12,
            }
        };

        // 1. Аура: несколько широких слоёв вместо десятков.
        let layers = quality.glow_layers().max(3);
        for layer in 0..layers {
            let t = layer as f32;
            painter.circle_filled(
                center,
                size * (0.255 + t * 0.030),
                VIOLET.gamma_multiply((0.020 - t * 0.0028).max(0.002)),
            );
        }
        // Тёплый ореол снизу: цветовое разнообразие вместо одного фиолетового.
        painter.circle_filled(
            center + egui::vec2(0.0, radius * 0.22),
            radius * 1.55,
            egui::Color32::from_rgba_unmultiplied(64, 32, 96, 26),
        );

        // 2. Глубина: тёмная подложка под сферой.
        painter.circle_filled(
            center + egui::vec2(radius * 0.08, radius * 0.14),
            radius * 1.16,
            egui::Color32::from_rgba_unmultiplied(6, 4, 14, 150),
        );

        // 3. Задний план.
        self.orbit(
            painter,
            center,
            radius * 1.02,
            0.24,
            if motion { time * spin * 0.8 } else { 0.0 },
            false,
            quality,
        );
        self.particles(painter, center, radius, time, motion, quality, false);
        self.satellites(painter, center, radius, time, motion, active, false);

        // 4. Сфера с рельефом.
        self.sphere(painter, center, radius, time, motion, quality, energy);

        // 5. Передний план.
        self.orbit(
            painter,
            center,
            radius * 1.16,
            0.34,
            if motion { time * spin } else { 0.0 },
            true,
            quality,
        );
        self.particles(painter, center, radius, time, motion, quality, true);
        self.satellites(painter, center, radius, time, motion, active, true);

        // 6. Эквалайзер на реальном уровне микрофона.
        self.equalizer(
            painter, center, radius, time, motion, active, level, quality,
        );

        // 7. Светило в центре.
        let pulse = if self.listening {
            1.0 + level * 0.55
        } else if motion {
            (time * 1.7).sin() * self.state.pulse() + 1.0
        } else {
            1.0
        };
        painter.circle_filled(center, radius * 0.16 * pulse, VIOLET.gamma_multiply(0.22));
        painter.circle_filled(
            center,
            radius * 0.075 * pulse,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 210),
        );
    }

    /// Сфера: градиент, меридианы и параллели, терминатор, блик, ободок.
    #[allow(clippy::too_many_arguments)]
    fn sphere(
        &self,
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        time: f32,
        motion: bool,
        quality: Quality,
        energy: f32,
    ) {
        let light = egui::vec2(-0.40, -0.44);

        // Радиальный градиент: дешёвая замена 160 вложенным кругам.
        let steps = match quality {
            Quality::High => 40,
            Quality::Balanced => 30,
            Quality::Eco => 16,
        };
        for step in 0..steps {
            let t = step as f32 / (steps - 1) as f32;
            let color = if t < 0.5 {
                ramp(
                    egui::Color32::from_rgb(16, 10, 32),
                    egui::Color32::from_rgb(62, 40, 128),
                    t / 0.5,
                )
            } else {
                ramp(
                    egui::Color32::from_rgb(62, 40, 128),
                    egui::Color32::from_rgb(168, 132, 255),
                    (t - 0.5) / 0.5,
                )
            };
            painter.circle_filled(
                center + light * (radius * 0.42 * t),
                radius * (1.0 - t),
                color,
            );
        }

        // Меридианы: вращаются, давая объём и «рельеф».
        let meridians = match quality {
            Quality::High => 9,
            Quality::Balanced => 7,
            Quality::Eco => 4,
        };
        let steps_per_line = match quality {
            Quality::High => 26,
            Quality::Balanced => 18,
            Quality::Eco => 12,
        };
        let drift = if motion { time * 0.22 } else { 0.0 };
        for index in 0..meridians {
            let longitude = index as f32 / meridians as f32 * std::f32::consts::PI + drift;
            let mut previous: Option<(egui::Pos2, f32)> = None;
            for step in 0..=steps_per_line {
                let latitude = -std::f32::consts::FRAC_PI_2
                    + step as f32 / steps_per_line as f32 * std::f32::consts::PI;
                let (point, depth) = project_sphere(center, radius, latitude, longitude, light);
                if let Some((prev, prev_depth)) = previous {
                    let depth_average = (depth + prev_depth) * 0.5;
                    let alpha = 0.045 + 0.20 * ((depth_average + 1.0) * 0.5);
                    painter.line_segment(
                        [prev, point],
                        egui::Stroke::new(0.9, CYAN.gamma_multiply(alpha)),
                    );
                }
                previous = Some((point, depth));
            }
        }

        // Параллели.
        let parallels = 5;
        for index in 1..=parallels {
            let latitude = -std::f32::consts::FRAC_PI_2
                + index as f32 / (parallels + 1) as f32 * std::f32::consts::PI;
            let mut previous: Option<(egui::Pos2, f32)> = None;
            let ring_steps = steps_per_line * 2;
            for step in 0..=ring_steps {
                let longitude =
                    step as f32 / ring_steps as f32 * std::f32::consts::TAU + drift * 0.6;
                let (point, depth) = project_sphere(center, radius, latitude, longitude, light);
                if let Some((prev, prev_depth)) = previous {
                    let depth_average = (depth + prev_depth) * 0.5;
                    let alpha = 0.035 + 0.15 * ((depth_average + 1.0) * 0.5);
                    painter.line_segment(
                        [prev, point],
                        egui::Stroke::new(0.8, VIOLET.gamma_multiply(alpha)),
                    );
                }
                previous = Some((point, depth));
            }
        }

        // Терминатор: ночная сторона.
        painter.circle_filled(
            center + egui::vec2(radius * 0.34, radius * 0.36),
            radius * 0.62,
            egui::Color32::from_rgba_unmultiplied(5, 3, 12, 110),
        );
        // Рефлекс: холодный отблеск снизу справа.
        painter.circle_filled(
            center + egui::vec2(radius * 0.30, radius * 0.34),
            radius * 0.30,
            egui::Color32::from_rgba_unmultiplied(60, 180, 220, 18),
        );

        // Блик.
        let highlight = center + light * radius * 0.50;
        painter.circle_filled(
            highlight,
            radius * 0.22,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        );
        painter.circle_filled(
            highlight,
            radius * 0.085,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 130),
        );

        // Ободок: холодный сверху, тёплый снизу — «подсветка сцены».
        painter.circle_stroke(
            center,
            radius,
            egui::Stroke::new(radius * 0.035, CYAN.gamma_multiply(0.10 + energy * 0.16)),
        );
        painter.circle_stroke(
            center,
            radius * 0.995,
            egui::Stroke::new(1.3, VIOLET.gamma_multiply(0.42 + energy * 0.30)),
        );

        // Буква A — эмблема внутри сферы.
        let h = radius * 0.52;
        let w = radius * 0.31;
        let glow_stroke = egui::Stroke::new(radius * 0.16, VIOLET.gamma_multiply(0.18));
        let stroke = egui::Stroke::new(radius * 0.075, egui::Color32::from_rgb(226, 216, 255));
        let top = center + egui::vec2(0.0, -h);
        let left = center + egui::vec2(-w, h * 0.86);
        let right = center + egui::vec2(w, h * 0.86);
        for line in [[top, left], [top, right]] {
            painter.line_segment(line, glow_stroke);
            painter.line_segment(line, stroke);
        }
        painter.line_segment(
            [
                center + egui::vec2(-w * 0.44, h * 0.16),
                center + egui::vec2(w * 0.44, h * 0.16),
            ],
            egui::Stroke::new(radius * 0.055, CYAN.gamma_multiply(0.9)),
        );
    }

    /// Спутники: узлы на орбитах с хвостами; половина за сферой, половина перед.
    #[allow(clippy::too_many_arguments)]
    fn satellites(
        &self,
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        time: f32,
        motion: bool,
        active: bool,
        front: bool,
    ) {
        // (радиус, наклон, скорость, цвет, размер)
        let specs = [
            (radius * 1.34, 0.32, 0.62, CYAN, 1.0_f32),
            (radius * 1.18, 0.15, -0.88, VIOLET, 0.82),
            (radius * 1.50, 0.46, 0.40, OK, 0.66),
        ];
        for (index, (orbit_radius, tilt, speed, color, scale)) in specs.iter().enumerate() {
            let phase = if motion {
                time * speed + index as f32 * 1.7
            } else {
                index as f32 * 1.4
            };
            let is_front = phase.sin() >= 0.0;
            if is_front != front {
                continue;
            }
            let x = phase.cos() * orbit_radius;
            let y = phase.sin() * orbit_radius * tilt;
            let position = center + egui::vec2(x, y);
            let size = radius * 0.050 * scale * if active { 1.22 } else { 1.0 };

            // Хвост по направлению движения.
            let trail = if motion { 8 } else { 0 };
            for step in 1..=trail {
                let back = phase - speed.signum() * step as f32 * 0.06;
                let tx = back.cos() * orbit_radius;
                let ty = back.sin() * orbit_radius * tilt;
                let fade = 1.0 - step as f32 / (trail as f32 + 1.0);
                painter.circle_filled(
                    center + egui::vec2(tx, ty),
                    size * fade * 0.50,
                    color.gamma_multiply(0.26 * fade),
                );
            }

            painter.circle_filled(position, size * 2.4, color.gamma_multiply(0.10));
            painter.circle_filled(position, size, *color);
            painter.circle_filled(
                position,
                size * 0.42,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 225),
            );
        }
    }

    /// Круговой эквалайзер: полосы реагируют на реальный голос.
    #[allow(clippy::too_many_arguments)]
    fn equalizer(
        &self,
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        time: f32,
        motion: bool,
        active: bool,
        level: f32,
        quality: Quality,
    ) {
        let bars = match quality {
            Quality::High => 84,
            Quality::Balanced => 64,
            Quality::Eco => 32,
        };
        let inner = radius * 1.24;
        let max_length = radius * 0.30;
        // Базовая амплитуда: голос пользователя или состояние ALICE.
        let amplitude = if self.listening {
            0.18 + level * 0.82
        } else {
            match self.state {
                CoreState::Speaking => 0.72,
                CoreState::Thinking => 0.42,
                CoreState::Executing => 0.52,
                CoreState::Success => 0.80,
                _ => 0.14,
            }
        };
        let accent = theme::state_color(self.state);
        for index in 0..bars {
            let angle = index as f32 / bars as f32 * std::f32::consts::TAU;
            let envelope = if motion && active {
                // Две несинхронные волны дают «живой» спектр без шума.
                let first = (time * 2.1 + index as f32 * 0.52).sin();
                let second = (time * 3.4 - index as f32 * 0.29).sin();
                (0.52 + 0.30 * first + 0.18 * second).clamp(0.05, 1.0)
            } else {
                0.08
            };
            let length = max_length * envelope * amplitude;
            let direction = egui::vec2(angle.cos(), angle.sin());
            let start = center + direction * inner;
            let end = center + direction * (inner + length);
            let color = match index % 7 {
                0 => CYAN,
                3 => accent,
                _ => VIOLET,
            };
            let alpha = 0.20 + 0.60 * envelope;
            painter.line_segment(
                [start, end],
                egui::Stroke::new(1.5, color.gamma_multiply(alpha)),
            );
            // Светящееся окончание: полосы читаются как спектр, не как штрихи.
            painter.circle_filled(end, 1.1, color.gamma_multiply(alpha * 0.9));
        }

        // Тонкое кольцо-«волна», дышит вместе с уровнем.
        let wave = inner + max_length * amplitude * 0.55;
        painter.circle_stroke(
            center,
            wave,
            egui::Stroke::new(0.9, accent.gamma_multiply(0.18 + amplitude * 0.18)),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn orbit(
        &self,
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        tilt: f32,
        phase: f32,
        front: bool,
        quality: Quality,
    ) {
        let steps = quality.ring_segments();
        let mut previous: Option<(egui::Pos2, f32)> = None;
        for step in 0..=steps {
            let angle = phase + step as f32 / steps as f32 * std::f32::consts::TAU;
            let x = angle.cos() * radius;
            let y = angle.sin() * radius * tilt;
            let z = angle.sin() * radius * (1.0 - tilt).max(0.0).sqrt();
            let point = center + egui::vec2(x, y);
            if let Some((prev, prev_z)) = previous {
                let depth = (z + prev_z) * 0.5;
                if (depth >= 0.0) == front {
                    let alpha = 0.14 + 0.44 * ((depth / radius) + 1.0) * 0.5;
                    let color = if tilt > 0.4 { CYAN } else { VIOLET };
                    painter.line_segment(
                        [prev, point],
                        egui::Stroke::new(1.0, color.gamma_multiply(alpha)),
                    );
                }
            }
            previous = Some((point, z));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn particles(
        &self,
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        time: f32,
        motion: bool,
        quality: Quality,
        front: bool,
    ) {
        if !motion {
            return;
        }
        let count = quality.particles();
        for index in 0..count {
            let angle = time * (0.35 + self.state.spin() * 0.5)
                + index as f32 * std::f32::consts::TAU / count.max(1) as f32;
            let depth = angle.sin();
            if (depth >= 0.0) != front {
                continue;
            }
            let x = angle.cos() * radius * 1.10;
            let y = depth * radius * 0.34;
            let point = center + egui::vec2(x, y);
            let size = 1.1 + (depth + 1.0) * 0.8;
            let color = if index % 2 == 0 { CYAN } else { VIOLET };
            painter.circle_filled(
                point,
                size,
                color.gamma_multiply(0.30 + (depth + 1.0) * 0.24),
            );
        }
    }

    /// Значок состояния у ядра: точка с ореолом и короткая подпись.
    fn state_badge(&self, ui: &mut egui::Ui) {
        let color = theme::state_color(self.state);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(192.0, 26.0), egui::Sense::hover());
        let painter = ui.painter();
        let text = self.state.label();
        let font = egui::FontId::proportional(13.0);
        let galley = painter.layout_no_wrap(text.to_owned(), font, color);
        let total = galley.size().x + 20.0;
        let start = rect.center() - egui::vec2(total * 0.5, 0.0);
        let dot = start + egui::vec2(6.0, 0.0);

        // Пульсирующий ореол — только у активных состояний.
        let active = !matches!(self.state, CoreState::Idle | CoreState::Paused);
        let pulse = if active && self.motion.animate {
            0.55 + 0.45 * (self.clock * 2.4).sin().abs()
        } else {
            0.6
        };
        painter.circle_filled(dot, 7.0, color.gamma_multiply(0.12 * pulse));
        painter.circle_filled(dot, 4.0, color);
        painter.text(
            start + egui::vec2(18.0, 0.0),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(13.0),
            color,
        );
    }
    fn nav_item(&mut self, ui: &mut egui::Ui, tab: Tab) {
        let selected = self.tab == tab;
        let (fill, color) = if selected {
            (CARD_HOVER, TEXT)
        } else {
            (egui::Color32::TRANSPARENT, MUTED)
        };
        let height = 26.0;
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
        let hovered = response.hovered();
        let painter = ui.painter();
        painter.rect_filled(rect, 7.0, if hovered && !selected { CARD } else { fill });
        let icon_rect =
            egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 6.0), egui::vec2(14.0, 14.0));
        draw_nav_icon(
            painter,
            icon_rect,
            tab,
            if selected { VIOLET } else { MUTED },
        );
        painter.text(
            rect.min + egui::vec2(30.0, height * 0.5),
            egui::Align2::LEFT_CENTER,
            tab.label(),
            egui::FontId::proportional(12.0),
            color,
        );
        if response.clicked() {
            self.tab = tab;
        }
    }

    fn left(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            logo(ui, 22.0, 14.0);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("ALICE").size(19.0).strong().color(TEXT));
                ui.label(
                    egui::RichText::new("персональный ассистент")
                        .size(10.0)
                        .color(MUTED),
                );
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 30.0).max(60.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Поиск диалогов")
                    .desired_width(width),
            );
            if ui.button("+").on_hover_text("Новый диалог").clicked() {
                self.messages.clear();
                self.tab = Tab::Home;
            }
        });
        ui.add_space(10.0);

        section(ui, "ALICE");
        for tab in Tab::ALICE {
            self.nav_item(ui, tab);
        }
        ui.add_space(8.0);
        section(ui, "ДЕЙСТВИЯ");
        for tab in Tab::ACTIONS {
            self.nav_item(ui, tab);
        }
        ui.add_space(8.0);
        section(ui, "НАСТРОЙКА");
        for tab in Tab::SETUP {
            self.nav_item(ui, tab);
        }
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            self.core_3d(ui, 330.0);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() * 0.5 - 96.0);
                self.state_badge(ui);
            });
            ui.add_space(12.0);
            ui.label(
                egui::RichText::new("Привет, я ALICE")
                    .size(30.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Открываю программы, управляю файлами и системой.\n\
                     Помню контекст и отвечаю голосом. Напишите или включите микрофон.",
                )
                .size(15.0)
                .color(MUTED),
            );
        });
        ui.add_space(16.0);
        self.composer(ui);
    }

    fn chat(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Диалог").size(22.0).strong());
            ui.label(
                egui::RichText::new(format!("· {} сообщений", self.messages.len()))
                    .size(12.0)
                    .color(MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Очистить").clicked() {
                    self.messages.clear();
                    self.tab = Tab::Home;
                }
            });
        });
        ui.add_space(6.0);
        let height = (ui.available_height() - 92.0).max(120.0);
        let filter = self.search.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .max_height(height)
            .show(ui, |ui| {
                for message in &self.messages {
                    if !filter.is_empty() && !message.text.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let (color, prefix, fill) = match message.role {
                        Role::Alice => (VIOLET, "ALICE", CARD),
                        Role::User => (CYAN, "ВЫ", PANEL),
                        Role::System => (WARN, "СИСТЕМА", PANEL),
                    };
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.0, LINE))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .corner_radius(10.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(prefix).size(11.0).color(color));
                                ui.label(
                                    egui::RichText::new(short_time(message.at))
                                        .size(11.0)
                                        .color(MUTED),
                                );
                            });
                            ui.label(egui::RichText::new(&message.text).size(16.0));
                        });
                }
                if self.busy {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new("локальная модель формирует ответ…")
                                .size(12.0)
                                .color(MUTED),
                        );
                    });
                }
            });
        ui.add_space(6.0);
        self.composer(ui);
    }

    fn composer(&mut self, ui: &mut egui::Ui) {
        let accent = theme::state_color(self.state);
        egui::Frame::new()
            .fill(CARD)
            .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.35)))
            .inner_margin(egui::Margin::symmetric(14, 9))
            .corner_radius(16.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("›")
                            .size(20.0)
                            .color(accent.gamma_multiply(0.9)),
                    );
                    let buttons_width = 196.0;
                    let input_width = (ui.available_width() - buttons_width).max(120.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut self.draft)
                            .frame(egui::Frame::NONE)
                            .hint_text("Напишите или произнесите команду…")
                            .desired_rows(1)
                            .desired_width(input_width),
                    );
                    // Кнопки прижаты вправо и не выходят за границу панели.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let voice_label = if self.voice_on {
                            "Голос: вкл"
                        } else {
                            "Голос: выкл"
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(voice_label).size(13.0).color(CYAN),
                                )
                                .fill(if self.voice_on {
                                    CYAN.gamma_multiply(0.14)
                                } else {
                                    CARD
                                })
                                .stroke(egui::Stroke::new(1.0, CYAN.gamma_multiply(0.45)))
                                .corner_radius(9.0),
                            )
                            .on_hover_text("Озвучивать ответы (Silero)")
                            .clicked()
                        {
                            self.voice_on = !self.voice_on;
                        }
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(
                                    egui::RichText::new("Отправить").size(13.0).color(accent),
                                )
                                .fill(accent.gamma_multiply(0.16))
                                .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.55)))
                                .corner_radius(9.0),
                            )
                            .on_hover_text("Ctrl+Enter")
                            .clicked()
                        {
                            self.send();
                        }
                    });
                });
                ui.add_space(2.0);
                if self.listening && !self.voice_hint.is_empty() {
                    // Промежуточный результат: видно, что микрофон слышит.
                    ui.label(
                        egui::RichText::new(format!("слышу: {}", self.voice_hint))
                            .size(11.0)
                            .color(CYAN),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Enter — отправить · Shift+Enter — новая строка · Ctrl+K — команды",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                }
            });
    }

    fn memory(&mut self, ui: &mut egui::Ui) {
        header(ui, "Память", "Домены, факты и опыт");
        let path = memory_path();
        let db = alice_memory::MemoryDb::open(&path);
        let Ok(db) = db else {
            ui.label(
                egui::RichText::new(format!("Память недоступна: {}", path.display()))
                    .size(15.0)
                    .color(WARN),
            );
            return;
        };
        let entries = db
            .entries(Some(&self.memory_category), false)
            .unwrap_or_default();
        egui::Frame::new()
            .fill(CARD)
            .stroke(egui::Stroke::new(1.0, LINE))
            .inner_margin(10.0)
            .corner_radius(9.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.memory_category)
                            .hint_text("категория")
                            .desired_width(130.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.memory_key)
                            .hint_text("ключ")
                            .desired_width(140.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.memory_value)
                            .hint_text("значение")
                            .desired_width(ui.available_width() - 80.0),
                    );
                    if ui.button("Добавить").clicked() {
                        match db.remember(
                            &self.memory_category,
                            &self.memory_key,
                            &self.memory_value,
                            "ui:alice",
                        ) {
                            Ok(_) => {
                                self.log("запись памяти добавлена".into());
                                self.memory_key.clear();
                                self.memory_value.clear();
                                self.memory_error = None;
                            }
                            Err(error) => self.memory_error = Some(error.to_string()),
                        }
                    }
                });
                if let Some(error) = &self.memory_error {
                    ui.label(egui::RichText::new(error).size(12.0).color(WARN));
                }
            });
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!(
                "{} · {} записей",
                self.memory_category,
                entries.len()
            ))
            .size(12.0)
            .color(MUTED),
        );
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in entries {
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(egui::Stroke::new(1.0, LINE))
                    .inner_margin(9.0)
                    .corner_radius(8.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&entry.key).size(15.0).color(VIOLET));
                            ui.label(
                                egui::RichText::new(truncate(&entry.value, 80))
                                    .size(13.0)
                                    .color(TEXT),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Удалить").clicked() {
                                        let _ = db.forget_entry(entry.id);
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(4.0);
            }
        });
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        header(ui, "Файлы", "Локальные документы и песочница");
        let Ok(platform) = alice_platform::Platform::current() else {
            return;
        };
        let root = platform.files().root().to_path_buf();
        ui.label(
            egui::RichText::new(root.display().to_string())
                .size(12.0)
                .color(MUTED),
        );
        let entries = platform
            .files()
            .list(std::path::Path::new("."))
            .unwrap_or_default();
        if entries.is_empty() {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Песочница пуста. Файлы создаются инструментами ядра.")
                    .size(15.0)
                    .color(MUTED),
            );
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in entries {
                let name = entry.name.clone();
                let is_dir = entry.is_dir;
                let size = entry.size;
                let path = entry.path.clone();
                if ui
                    .add_sized(
                        [ui.available_width(), 26.0],
                        egui::Button::new(
                            egui::RichText::new(if is_dir {
                                format!("[каталог] {name}")
                            } else {
                                format!("{name}  ·  {size} Б")
                            })
                            .size(15.0),
                        )
                        .fill(CARD)
                        .stroke(egui::Stroke::new(1.0, LINE))
                        .corner_radius(7.0),
                    )
                    .clicked()
                    && !is_dir
                {
                    if let Ok(text) = platform.files().read_text(&path, 256 * 1024) {
                        self.file_view = Some((name, text));
                    }
                }
                ui.add_space(3.0);
            }
        });
        if let Some((name, text)) = &self.file_view {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(name).size(15.0).color(VIOLET));
            ui.add(
                egui::TextEdit::multiline(&mut text.clone())
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
        }
    }

    fn projects(&mut self, ui: &mut egui::Ui) {
        header(ui, "Проекты", "Рабочие каталоги и git");
        let root = std::env::current_dir().unwrap_or_default();
        ui.label(
            egui::RichText::new(root.display().to_string())
                .size(13.0)
                .color(MUTED),
        );
        ui.add_space(6.0);
        if ui.button("Проверить git").clicked() {
            match alice_autonomy::DevAgent::new(&root) {
                Ok(agent) => match agent.run(alice_autonomy::DevCommand::GitStatus) {
                    Ok(outcome) => self.project_status = Some(outcome.output),
                    Err(error) => self.project_status = Some(error.to_string()),
                },
                Err(error) => self.project_status = Some(error.to_string()),
            }
        }
        if let Some(status) = &self.project_status {
            ui.add_space(6.0);
            ui.add(
                egui::TextEdit::multiline(&mut status.clone())
                    .desired_rows(8)
                    .desired_width(f32::INFINITY),
            );
        }
    }

    /// «Как ALICE видит экран»: то же, что инструменты зрения отдают модели.
    ///
    /// Снимок, распознанный текст и список окон. Захват и OCR идут в фоне:
    /// в кадре они бы останавливали отрисовку.
    fn vision(&mut self, ui: &mut egui::Ui) {
        header(ui, "Зрение", "то, что ALICE видит и по чему ищет элементы");
        let (busy, error, at) = {
            let view = self
                .vision
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (view.busy, view.error.clone(), view.at)
        };
        // Первый взгляд — сразу при открытии вкладки, без лишней кнопки.
        if at.is_none() && !busy {
            vision::refresh(&self.vision);
            ui.ctx().request_repaint();
        }

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Посмотреть на экран"))
                .clicked()
            {
                vision::refresh(&self.vision);
            }
            if busy {
                ui.spinner();
                ui.label(
                    egui::RichText::new("смотрю на экран…")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.ctx().request_repaint();
            } else if let Some(at) = at {
                ui.label(
                    egui::RichText::new(format!("снято {:.0} с назад", at.elapsed().as_secs_f32()))
                        .size(12.0)
                        .color(MUTED),
                );
            }
        });
        ui.add_space(6.0);
        if let Some(error) = error {
            ui.label(egui::RichText::new(error).size(12.0).color(WARN));
            ui.add_space(4.0);
        }

        // Снимок переводится в текстуру только когда пришёл новый кадр.
        if self.vision_shown_at != at {
            self.vision_shown_at = at;
            self.vision_texture = None;
            let image = {
                let view = self
                    .vision
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                view.image.clone()
            };
            if let Some(image) = image {
                let color = egui::ColorImage::from_rgba_unmultiplied(
                    [image.width, image.height],
                    &image.rgba,
                );
                self.vision_texture = Some(ui.ctx().load_texture(
                    "alice-vision",
                    color,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        if let Some(texture) = &self.vision_texture {
            let source = egui::load::SizedTexture::from_handle(texture);
            let scale = (ui.available_width() / source.size.x.max(1.0)).min(1.0);
            let size = egui::vec2(source.size.x * scale, source.size.y * scale);
            let response = ui.add(
                egui::Image::from_texture(source)
                    .fit_to_exact_size(size)
                    .corner_radius(10.0),
            );
            response.on_hover_text("так ALICE видит основной экран");
            ui.add_space(6.0);
        }

        let (text, windows) = {
            let view = self
                .vision
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            (view.text.clone(), view.windows.clone())
        };
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                card(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Прочитанный текст")
                            .size(13.0)
                            .color(VIOLET),
                    );
                    if text.is_empty() {
                        ui.label(
                            egui::RichText::new("текст не распознан")
                                .size(12.0)
                                .color(MUTED),
                        );
                    } else {
                        ui.label(egui::RichText::new(&text).size(12.0).color(TEXT));
                    }
                });
                ui.add_space(6.0);
                card(ui, |ui| {
                    ui.label(egui::RichText::new("Окна").size(13.0).color(VIOLET));
                    if windows.is_empty() {
                        ui.label(
                            egui::RichText::new("видимых окон нет")
                                .size(12.0)
                                .color(MUTED),
                        );
                    }
                    for window in &windows {
                        let title = if window.active {
                            format!("{}   ← впереди всех", window.title)
                        } else {
                            window.title.clone()
                        };
                        let color = if window.active { OK } else { TEXT };
                        ui.label(
                            egui::RichText::new(format!("{}  {title}", window.id))
                                .size(12.0)
                                .color(color),
                        );
                    }
                });
            });
    }

    fn skills(&mut self, ui: &mut egui::Ui) {
        header(ui, "Навыки", "Инструменты, доступные ядру");
        for (name, description) in [
            ("time.get", "текущее время"),
            ("sys.info", "системная информация"),
            ("app.open", "запуск приложения"),
            ("url.open", "открытие ссылки"),
            ("file.find", "поиск файлов"),
            ("doc.read", "чтение документа"),
            ("note.create", "создание заметки"),
            ("volume.set", "громкость"),
            ("proc.list", "список процессов"),
            ("screen.see", "взгляд на экран: текст и окна"),
            ("ui.find", "поиск элемента на экране"),
            ("ui.click", "клик по элементу или координатам"),
            ("ui.type", "ввод текста"),
            ("ui.keys", "нажатия клавиш"),
            ("window.list", "список окон"),
            ("window.focus", "окно на передний план"),
        ] {
            egui::Frame::new()
                .fill(CARD)
                .stroke(egui::Stroke::new(1.0, LINE))
                .inner_margin(9.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(name).size(15.0).color(VIOLET));
                        ui.label(egui::RichText::new(description).size(12.0).color(MUTED));
                    });
                });
            ui.add_space(3.0);
        }
    }

    fn scenarios(&mut self, ui: &mut egui::Ui) {
        header(ui, "Сценарии", "Проверенные последовательности действий");
        let db = alice_memory::MemoryDb::open(memory_path());
        let entries = db
            .and_then(|db| db.entries(Some("experience"), false))
            .unwrap_or_default();
        if entries.is_empty() {
            ui.label(
                egui::RichText::new("Опыт ещё не накоплен: успешные сценарии появятся здесь.")
                    .size(15.0)
                    .color(MUTED),
            );
        }
        for entry in entries {
            egui::Frame::new()
                .fill(CARD)
                .stroke(egui::Stroke::new(1.0, LINE))
                .inner_margin(9.0)
                .corner_radius(8.0)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(&entry.key).size(13.0).color(VIOLET));
                    ui.label(
                        egui::RichText::new(truncate(&entry.value, 200))
                            .size(12.0)
                            .color(MUTED),
                    );
                });
            ui.add_space(3.0);
        }
    }

    fn abilities(&mut self, ui: &mut egui::Ui) {
        header(ui, "Способности", "Фактическое состояние компонентов");
        ui.horizontal(|ui| {
            if ui.button("Проверить").clicked() {
                self.refresh_status();
            }
            if ui.button("Журнал").clicked() {
                self.tab = Tab::Journal;
                persist_state(self.tab);
            }
        });
        if self.status_rx.is_some() {
            ui.label(
                egui::RichText::new("Проверяю компоненты…")
                    .size(11.0)
                    .color(MUTED),
            );
        }
        ui.add_space(8.0);
        for (label, ok, detail) in [
            ("Платформа", self.status.platform, "Windows"),
            (
                "Модель",
                self.status.model,
                if self.status.model {
                    self.status.model_name.as_str()
                } else {
                    "недоступна"
                },
            ),
            (
                "Голос",
                self.status.voice,
                if self.status.silero {
                    "Silero"
                } else if self.status.voice {
                    "Piper"
                } else {
                    "Выключен"
                },
            ),
            (
                "Микрофон",
                self.status.microphone,
                if self.status.microphone {
                    "есть"
                } else {
                    "нет"
                },
            ),
            ("OCR", self.status.ocr, "Tesseract"),
            ("UIA", self.status.uia, "доступен"),
        ] {
            card_row(ui, label, ok, detail);
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(format!(
                "процессов: {} · окон: {} · приложений: {}",
                self.metrics.processes, self.metrics.windows, self.metrics.apps
            ))
            .size(12.0)
            .color(MUTED),
        );
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        header(ui, "Настройки", "Внешний вид, голос и профиль");
        ui.checkbox(&mut self.motion.animate, "Анимация ядра");
        ui.checkbox(&mut self.motion.reduced, "Уменьшить движение");
        ui.checkbox(&mut self.voice_on, "Озвучивать ответы (Silero)");
        if self.status.silero {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("ГОЛОС").size(11.0).color(MUTED));
                for name in ["xenia", "kseniya", "baya"] {
                    if ui.selectable_label(self.voice_name == name, name).clicked() {
                        self.voice_name = name.to_string();
                        self.sync_speech_prefs();
                        self.log(format!("голос: {name}"));
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Громкость");
                if ui
                    .add(egui::Slider::new(&mut self.voice_volume, 0.3..=1.0).show_value(true))
                    .changed()
                {
                    self.sync_speech_prefs();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Пауза между фразами");
                if ui
                    .add(egui::Slider::new(&mut self.voice_pause_ms, 0..=600).suffix(" мс"))
                    .changed()
                {
                    self.sync_speech_prefs();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Темп речи");
                if ui
                    .add(egui::Slider::new(&mut self.voice_speed, 85..=115).suffix(" %"))
                    .changed()
                {
                    self.sync_speech_prefs();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Тон голоса");
                if ui
                    .add(egui::Slider::new(&mut self.voice_pitch, -12..=6).suffix(" %"))
                    .changed()
                {
                    self.sync_speech_prefs();
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Прослушать").clicked() {
                    speak_async("Привет! Это пример моего голоса.".to_string());
                }
                if ui.button("Стоп").clicked() {
                    stop_speech();
                }
                if ui.button("По умолчанию").clicked() {
                    self.voice_name = "xenia".to_string();
                    self.voice_volume = 1.0;
                    self.voice_pause_ms = alice_voice::text::SENTENCE_PAUSE_MS;
                    self.voice_speed = 95;
                    self.voice_pitch = -5;
                    self.sync_speech_prefs();
                }
            });
            ui.label(
                egui::RichText::new(
                    "Silero v5_5: темп, тон и паузы задаются моделью (SSML), \
                     без растяжения и потери тембра.",
                )
                .size(10.0)
                .color(MUTED),
            );
        }
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("ПРОФИЛЬ ИНТЕРФЕЙСА")
                .size(11.0)
                .color(MUTED),
        );
        for (label, quality) in [
            (Quality::Eco.label(), Quality::Eco),
            (Quality::Balanced.label(), Quality::Balanced),
            (Quality::High.label(), Quality::High),
        ] {
            if ui
                .selectable_label(self.motion.quality == quality, label)
                .clicked()
            {
                self.motion.quality = quality;
                self.log(format!("профиль интерфейса: {label}"));
            }
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("ПРОФИЛЬ РЕСУРСОВ")
                .size(11.0)
                .color(MUTED),
        );
        for item in ["Eco", "Balanced", "Performance"] {
            if ui.selectable_label(self.profile == item, item).clicked() {
                self.profile = item;
                self.log(format!("профиль ресурсов: {item}"));
            }
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(format!(
                "Модель: {}. Голос: {}.",
                self.status.model_name,
                if self.status.silero {
                    "Silero (xenia/kseniya/baya)"
                } else if self.status.voice {
                    "локальный"
                } else {
                    "недоступен"
                }
            ))
            .size(12.0)
            .color(MUTED),
        );
    }

    fn journal(&mut self, ui: &mut egui::Ui) {
        header(ui, "Журнал", "События интерфейса и ядра");
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.logs {
                    ui.label(egui::RichText::new(line).size(12.0).color(MUTED));
                }
            });
    }

    fn right(&mut self, ui: &mut egui::Ui) {
        section(ui, "СОСТОЯНИЕ");
        card(ui, |ui| {
            // Круговые индикаторы: CPU, RAM, GPU, диск.
            ui.horizontal(|ui| {
                let cell = ((ui.available_width() - 12.0) / 4.0).clamp(50.0, 62.0);
                // Реальная загрузка CPU; раньше здесь было число процессов,
                // из-за чего индикатор показывал неправду.
                gauge(ui, "CPU", "cpu", self.metrics.cpu_ratio, VIOLET, cell);
                gauge(ui, "RAM", "ram", self.metrics.ram_ratio(), CYAN, cell);
                // Реальная загрузка GPU из nvidia-smi, а не «есть/нет».
                gauge(ui, "GPU", "gpu", self.metrics.gpu_ratio, OK, cell);
                gauge(ui, "ДИСК", "disk", self.metrics.disk_ratio(), WARN, cell);
            });
            ui.add_space(8.0);
            resource_row(ui, "ram", "Память", &self.metrics.ram_text(), CYAN);
            resource_row(ui, "disk", "Диски", &self.metrics.disk_text(), WARN);
            resource_row(ui, "gpu", "Видео", &self.metrics.gpu_text(), OK);
            resource_row(ui, "vram", "VRAM", &self.metrics.vram_text(), VIOLET);
            resource_row(
                ui,
                "window",
                "Окна",
                &format!(
                    "{} · {} прил. · {} доменов",
                    self.metrics.windows, self.metrics.apps, self.metrics.memory_domains
                ),
                MUTED,
            );
            resource_row(
                ui,
                "cpu",
                "Процессы",
                &format!(
                    "{} · {} ядер",
                    self.metrics.processes, self.metrics.cpu_cores
                ),
                VIOLET,
            );
        });

        ui.add_space(8.0);
        section(ui, "ГОЛОС");
        card(ui, |ui| {
            let (label, color) = if self.listening {
                ("Слушаю — нажмите, чтобы выключить", CYAN)
            } else {
                ("Включить микрофон", MUTED)
            };
            let listening = self.listening;
            let response = ui.add_sized(
                [ui.available_width(), 28.0],
                egui::Button::new(egui::RichText::new(label).size(12.0).color(if listening {
                    CYAN
                } else {
                    TEXT
                }))
                .fill(if listening {
                    CYAN.gamma_multiply(0.14)
                } else {
                    CARD
                })
                .stroke(egui::Stroke::new(
                    1.0,
                    if listening {
                        CYAN.gamma_multiply(0.55)
                    } else {
                        LINE
                    },
                ))
                .corner_radius(9.0),
            );
            if response.clicked() {
                self.toggle_listening();
            }
            ui.add_space(4.0);
            // Реальный уровень микрофона: видно, слышит ли ALICE.
            let level = if self.mic.available() {
                self.level
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(level)
                    .desired_height(5.0)
                    .fill(color.gamma_multiply(0.85))
                    .text(if self.mic.available() {
                        ""
                    } else {
                        "микрофон недоступен"
                    }),
            );
            ui.add_space(4.0);
            if !self.mic_device.is_empty() {
                ui.label(
                    egui::RichText::new(format!("устройство: {}", truncate(&self.mic_device, 30)))
                        .size(10.0)
                        .color(MUTED),
                );
            }
            ui.checkbox(&mut self.voice_on, "Озвучивать ответы");
            if self.barged_in {
                ui.label(
                    egui::RichText::new("перебивание: слушаю вас")
                        .size(10.0)
                        .color(CYAN),
                );
            }
        });

        ui.add_space(8.0);
        section(ui, "СЕЙЧАС ИГРАЕТ");
        card(ui, |ui| {
            if let Some(media) = &self.metrics.now_playing {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(rect, 8.0, VIOLET.gamma_multiply(0.16));
                    // Эквалайзер-миниатюра: три столбика.
                    for index in 0..3 {
                        let height = if media.playing {
                            6.0 + ((self.clock * 3.0 + index as f32).sin().abs()) * 12.0
                        } else {
                            5.0
                        };
                        let x = rect.left() + 9.0 + index as f32 * 6.0;
                        painter.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(x, rect.center().y + 9.0 - height),
                                egui::vec2(3.0, height),
                            ),
                            1.5,
                            CYAN.gamma_multiply(0.85),
                        );
                    }
                    ui.vertical(|ui| {
                        let title = truncate(&media.title, 30);
                        ui.label(egui::RichText::new(title).size(12.0).color(TEXT));
                        let subtitle = if media.artist.is_empty() {
                            media.app.clone()
                        } else {
                            format!("{} · {}", truncate(&media.artist, 22), media.app)
                        };
                        ui.label(egui::RichText::new(subtitle).size(10.0).color(MUTED));
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(if media.playing {
                        "воспроизведение"
                    } else {
                        "пауза"
                    })
                    .size(10.0)
                    .color(if media.playing { OK } else { MUTED }),
                );
            } else {
                ui.label(
                    egui::RichText::new("Ничего не играет")
                        .size(12.0)
                        .color(TEXT),
                );
                ui.label(
                    egui::RichText::new("Браузер, плеер или видео появятся здесь")
                        .size(10.0)
                        .color(MUTED),
                );
            }
        });

        ui.add_space(8.0);
        section(ui, "БЫСТРЫЕ ДЕЙСТВИЯ");
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (label, tab) in [
                    ("Новый чат", Tab::Home),
                    ("Память", Tab::Memory),
                    ("Способности", Tab::Abilities),
                    ("Настройки", Tab::Settings),
                    ("Журнал", Tab::Journal),
                ] {
                    let width = if label == "Способности" {
                        116.0
                    } else {
                        94.0
                    };
                    if ui
                        .add_sized([width, 26.0], egui::Button::new(label))
                        .clicked()
                    {
                        if label == "Новый чат" {
                            self.messages.clear();
                        }
                        self.tab = tab;
                        persist_state(self.tab);
                    }
                }
            });
        });

        ui.add_space(8.0);
        section(ui, "НЕДАВНИЕ ДИАЛОГИ");
        card(ui, |ui| {
            let recent: Vec<&Message> = self
                .messages
                .iter()
                .filter(|message| message.role == Role::User)
                .rev()
                .take(3)
                .collect();
            if recent.is_empty() {
                ui.label(egui::RichText::new("Пока пусто").size(11.0).color(MUTED));
            }
            for message in recent {
                if ui
                    .add_sized(
                        [ui.available_width(), 22.0],
                        egui::Button::new(
                            egui::RichText::new(truncate(&message.text, 30)).size(11.0),
                        )
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(6.0),
                    )
                    .clicked()
                {
                    self.search = message.text.clone();
                    self.tab = Tab::Chat;
                }
            }
        });

        // Низ панели: телеметрия интерфейса (реальные значения).
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            let (fps_text, fps_color) = if self.motion.frame_interval().is_some() {
                let fps = self.fps.round() as i32;
                (
                    format!("{fps} fps"),
                    if fps >= 50 {
                        OK
                    } else if fps >= 30 {
                        WARN
                    } else {
                        theme::ERR
                    },
                )
            } else {
                // В фоне анимация намеренно приостановлена — это не «2 fps».
                ("пауза (окно не в фокусе)".to_string(), MUTED)
            };
            ui.label(
                egui::RichText::new(format!(
                    "{} · профиль {} · {}",
                    fps_text,
                    self.profile,
                    self.uptime()
                ))
                .size(10.0)
                .color(fps_color),
            );
        });
    }

    /// Переключить прослушивание (микрофон уже открыт монитором).
    fn toggle_listening(&mut self) {
        self.listening = !self.listening;
        self.barged_in = false;
        self.mic.set_listening(self.listening);
        if self.listening {
            self.state = CoreState::Listening;
            self.log("микрофон включён: говорите".into());
            // Причина недоступности видна сразу, а не после молчания.
            if let Some(reason) = self.mic.error() {
                self.log(format!("распознавание недоступно: {reason}"));
            }
        } else {
            self.state = CoreState::Idle;
            self.log("микрофон выключен".into());
        }
    }

    /// Разобрать события микрофона: распознанная фраза уходит в чат.
    fn poll_voice(&mut self, ctx: &egui::Context) {
        for event in self.mic.drain() {
            match event {
                audio::MicEvent::Phrase(text) => {
                    self.log(format!("распознано: {text}"));
                    self.voice_hint.clear();
                    if self.listening {
                        // Имя обращения не должно попадать в команду: без
                        // этого «Алиса, открой блокнот» не совпадало с
                        // быстрыми командами и уходило в модель.
                        let command = alice_voice::WakeWord::alice().strip(&text).unwrap_or(text);
                        if command.trim().is_empty() {
                            self.log("услышала только имя — жду команду".into());
                        } else {
                            self.draft = command;
                            self.send();
                        }
                    }
                    ctx.request_repaint();
                }
                audio::MicEvent::Partial(text) => {
                    self.voice_hint = text;
                    ctx.request_repaint();
                }
                audio::MicEvent::SpeechStart => {
                    self.state = CoreState::Listening;
                }
                audio::MicEvent::SpeechEnd => {
                    if !self.busy {
                        self.state = CoreState::Idle;
                    }
                }
                audio::MicEvent::Device(name) => {
                    self.status.microphone = true;
                    self.mic_device = name.clone();
                    self.log(format!("микрофон: {name}"));
                    ctx.request_repaint();
                }
                audio::MicEvent::Unavailable(reason) => {
                    self.log(format!("распознавание недоступно: {reason}"));
                    self.status.microphone = false;
                    self.listening = false;
                    self.mic.set_listening(false);
                    self.state = CoreState::Error;
                    ctx.request_repaint();
                }
            }
        }
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        match self.tab {
            Tab::Home => self.home(ui),
            Tab::Chat => self.chat(ui),
            Tab::Vision => self.vision(ui),
            Tab::Memory => self.memory(ui),
            Tab::Files => self.files(ui),
            Tab::Projects => self.projects(ui),
            Tab::Skills => self.skills(ui),
            Tab::Scenarios => self.scenarios(ui),
            Tab::Abilities => self.abilities(ui),
            Tab::Settings => self.settings(ui),
            Tab::Journal => self.journal(ui),
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        if !self.palette {
            return;
        }
        let mut open = true;
        egui::Window::new("Команды")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 90.0])
            .show(ctx, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .hint_text("центр, диалог, память, способности, журнал, стоп")
                        .desired_width(420.0),
                );
                let query = self.palette_query.to_lowercase();
                for (label, tab) in [
                    ("Центр", Tab::Home),
                    ("Диалог", Tab::Chat),
                    ("Зрение", Tab::Vision),
                    ("Память", Tab::Memory),
                    ("Файлы", Tab::Files),
                    ("Способности", Tab::Abilities),
                    ("Настройки", Tab::Settings),
                    ("Журнал", Tab::Journal),
                ] {
                    if !query.is_empty() && !label.to_lowercase().contains(&query) {
                        continue;
                    }
                    if ui.selectable_label(false, label).clicked() {
                        self.tab = tab;
                        persist_state(self.tab);
                        self.palette = false;
                    }
                }
                if (query.contains("стоп") || query.contains("stop"))
                    && ui.selectable_label(false, "Остановить речь").clicked()
                {
                    stop_speech();
                    self.palette = false;
                }
            });
        if !open {
            self.palette = false;
        }
    }
}

impl eframe::App for AliceApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Собственные часы анимации: накапливаем реальное время кадра.
        let delta = ctx.input(|input| input.stable_dt).clamp(0.0, 0.1);
        self.clock = (self.clock + delta) % 3600.0;
        // Реальный замер кадров: окно 0.5 с, худший кадр — для диагностики.
        self.fps_frames += 1;
        if delta > 0.0 {
            self.fps_worst = self.fps_worst.min(1.0 / delta);
        }
        if self.fps_since.elapsed() >= Duration::from_millis(500) {
            let seconds = self.fps_since.elapsed().as_secs_f32();
            self.fps = self.fps_frames as f32 / seconds.max(0.001);
            self.fps_frames = 0;
            self.fps_since = Instant::now();
        }
        self.poll_answer(&ctx);
        self.poll_confirmation(&ctx);
        self.poll_status(&ctx);
        if self.status_rx.is_none() && self.status_at.elapsed() >= Duration::from_secs(30) {
            self.status_at = Instant::now();
            self.refresh_status();
        }
        self.fire_reminders();
        self.persist_settings();
        // Озвучка закончилась - возвращаем честное состояние.
        if self.state == CoreState::Speaking && !SPEECH_ACTIVE.load(Ordering::SeqCst) {
            self.state = if self.listening {
                CoreState::Listening
            } else {
                CoreState::Idle
            };
        }
        if self.state != self.last_state {
            self.motion.flash(self.state);
            self.last_state = self.state;
        }
        let settled = self.motion.settle(self.state);
        if settled != self.state {
            self.state = settled;
            self.last_state = settled;
        }
        self.motion.focused = ctx.input(|input| input.focused);
        // Живой уровень микрофона: двигает ядро и ловит перебивание.
        self.level = if self.mic.available() {
            self.mic.level()
        } else {
            0.0
        };
        // Пока ALICE говорит, распознавание на паузе: иначе она слышит
        // саму себя (в живом прогоне это дало команду «алиса» из эха).
        self.mic
            .set_paused(matches!(self.state, CoreState::Speaking));
        self.handle_barge_in();
        self.poll_voice(&ctx);
        if self.motion.frame_interval().is_some() {
            // Непрерывная перерисовка: `request_repaint_after(16ms)` не
            // синхронизируется с вертикальной синхронизацией и даёт рывки.
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if let Some(snapshot) = self.sampler.latest() {
            self.metrics = snapshot;
        }
        if ctx.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::K)) {
            self.palette = true;
            self.palette_query.clear();
        }
        if self.palette && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.palette = false;
        }
        // Enter отправляет, Shift+Enter — перенос строки (как в мессенджерах).
        // Ctrl+Enter тоже работает: привычка из прежней версии.
        let enter_pressed = ctx.input(|input| {
            input.key_pressed(egui::Key::Enter) && (!input.modifiers.shift || input.modifiers.ctrl)
        });
        if enter_pressed && !self.busy {
            self.send();
        }

        // Раскладка строится на явных прямоугольниках: панель egui при
        // содержимом шире панели обрезает край, а здесь геометрия точная.
        // Верхней панели нет — окно сразу начинается с трёх колонок.
        let full = ctx.content_rect();
        let left_rect = egui::Rect::from_min_max(
            egui::pos2(full.min.x, full.min.y),
            egui::pos2(full.min.x + 232.0, full.max.y),
        );
        let right_width = (full.width() * 0.245).clamp(304.0, 368.0);
        let right_rect =
            egui::Rect::from_min_max(egui::pos2(full.max.x - right_width, full.min.y), full.max);
        let center_rect = egui::Rect::from_min_max(
            egui::pos2(left_rect.max.x, full.min.y),
            egui::pos2(right_rect.min.x, full.max.y),
        );

        panel_area(
            ui,
            left_rect,
            PANEL,
            egui::Margin::symmetric(16, 14),
            |ui| self.left(ui),
        );
        panel_area(
            ui,
            right_rect,
            PANEL,
            egui::Margin::symmetric(16, 14),
            |ui| self.right(ui),
        );

        // Центр: мягкий градиент вместо чёрного фона.
        ui.painter().rect_filled(center_rect, 0.0, BG);
        let glow_center = egui::pos2(
            center_rect.center().x,
            center_rect.top() + center_rect.height() * 0.30,
        );
        for step in 0..7 {
            let t = step as f32;
            ui.painter().circle_filled(
                glow_center,
                center_rect.width() * (0.30 + t * 0.07),
                VIOLET.gamma_multiply(0.012),
            );
        }
        let center_inner = center_rect.shrink2(egui::vec2(20.0, 14.0));
        let mut center_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(center_inner)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        center_ui.set_clip_rect(center_inner);
        self.center(&mut center_ui);

        if self.listening {
            egui::Area::new(egui::Id::unique("voice"))
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -44.0])
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(CARD)
                        .stroke(egui::Stroke::new(1.0, LINE))
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .corner_radius(20.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("СЛУШАЮ").color(CYAN).size(12.0));
                                ui.add(
                                    egui::ProgressBar::new(self.level.clamp(0.0, 1.0))
                                        .desired_width(120.0)
                                        .fill(CYAN),
                                );
                            });
                        });
                });
        }
        self.palette(&ctx);
    }
}

/// Записать текущую вкладку в файл, если задан `ALICE_UI_STATE_FILE`.
///
/// Это нужно для end-to-end проверки кликов: тест нажимает кнопку и читает
/// фактическое состояние, а не предполагает его.
fn persist_state(tab: Tab) {
    let Some(path) = std::env::var_os("ALICE_UI_STATE_FILE") else {
        return;
    };
    let _ = std::fs::write(path, tab.label());
}

/// Область панели с фоном и внутренним отступом.
fn panel_area(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    fill: egui::Color32,
    margin: egui::Margin,
    body: impl FnOnce(&mut egui::Ui),
) {
    ui.painter().rect_filled(rect, 0.0, fill);
    let inner = egui::Rect::from_min_max(
        rect.min + egui::vec2(margin.leftf(), margin.topf()),
        rect.max - egui::vec2(margin.rightf(), margin.bottomf()),
    );
    let mut panel = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    panel.set_clip_rect(inner);
    body(&mut panel);
}

/// Логотип ALICE: гранёный кристалл «A» внутри наклонной орбиты.
///
/// Не плоская точка: кольцо, свечение и фаска дают объём даже в 24 px.
fn logo(ui: &mut egui::Ui, size: f32, glyph: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter();
    let c = rect.center();
    let r = size * 0.46;

    // Аура.
    painter.circle_filled(c, r * 1.05, VIOLET.gamma_multiply(0.16));
    painter.circle_filled(c, r * 0.70, VIOLET.gamma_multiply(0.20));

    // Наклонная орбита (эллипс), разорванная сверху — как у ядра.
    let steps = 60;
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let angle = step as f32 / steps as f32 * std::f32::consts::TAU;
        if (0.10..0.22).contains(&(step as f32 / steps as f32)) {
            continue;
        }
        points.push(
            c + egui::vec2(angle.cos() * r, angle.sin() * r * 0.42) + egui::vec2(0.0, -r * 0.10),
        );
    }
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(size * 0.055, CYAN.gamma_multiply(0.75)),
    ));

    // Гранёный кристалл «A»: две стойки + перекладина, с фаской.
    let h = glyph * 0.52;
    let w = glyph * 0.30;
    let top = c + egui::vec2(0.0, -h);
    let left = c + egui::vec2(-w, h);
    let right = c + egui::vec2(w, h);
    let glow = egui::Stroke::new(glyph * 0.30, VIOLET.gamma_multiply(0.30));
    let body = egui::Stroke::new(glyph * 0.13, egui::Color32::from_rgb(236, 230, 255));
    let edge = egui::Stroke::new(glyph * 0.045, CYAN.gamma_multiply(0.9));
    for line in [[top, left], [top, right]] {
        painter.line_segment(line, glow);
        painter.line_segment(line, body);
    }
    painter.line_segment(
        [
            c + egui::vec2(-w * 0.42, h * 0.22),
            c + egui::vec2(w * 0.42, h * 0.22),
        ],
        edge,
    );
    // Блик на вершине.
    painter.circle_filled(top, glyph * 0.075, egui::Color32::WHITE);
}

/// Проекция точки сферы на экран с учётом освещения.
///
/// Возвращает позицию и глубину (-1 — дальняя сторона, +1 — ближняя).
fn project_sphere(
    center: egui::Pos2,
    radius: f32,
    latitude: f32,
    longitude: f32,
    light: egui::Vec2,
) -> (egui::Pos2, f32) {
    let (sin_lat, cos_lat) = latitude.sin_cos();
    let (sin_lon, cos_lon) = longitude.sin_cos();
    // Точка на сфере в «экранных» координатах: y — вверх.
    let x = cos_lat * sin_lon;
    let y = sin_lat;
    let z = cos_lat * cos_lon;
    // Лёгкий наклон сцены: сфера читается объёмнее, чем идеальный круг.
    let tilt = 0.18;
    let screen = egui::vec2(x * radius, (y * (1.0 - tilt) + z * tilt) * radius);
    let position = center + egui::vec2(screen.x, -screen.y) + light * (z * radius * 0.06);
    (position, z)
}

/// Круглый индикатор ресурса (CPU/RAM/GPU/диск).
fn gauge(ui: &mut egui::Ui, label: &str, kind: &str, ratio: f32, color: egui::Color32, size: f32) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(size, size + 24.0), egui::Sense::hover());
    let painter = ui.painter();
    let center = rect.center() - egui::vec2(0.0, 8.0);
    let radius = size * 0.40;
    let hovered = response.hovered();
    let ratio = ratio.clamp(0.0, 1.0);

    let _ = kind;
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(
            3.0,
            if hovered {
                LINE.gamma_multiply(1.6)
            } else {
                LINE
            },
        ),
    );
    if ratio > 0.0 {
        let start = -std::f32::consts::FRAC_PI_2;
        let end = start + std::f32::consts::TAU * ratio;
        let steps = 30;
        let points: Vec<egui::Pos2> = (0..=steps)
            .map(|step| {
                let angle = start + (end - start) * step as f32 / steps as f32;
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        painter.add(egui::Shape::line(
            points,
            egui::Stroke::new(if hovered { 3.4 } else { 3.0 }, color),
        ));
    }
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        format!("{:.0}%", ratio * 100.0),
        egui::FontId::proportional(10.0),
        TEXT,
    );
    painter.text(
        center + egui::vec2(0.0, radius + 13.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(10.0),
        MUTED,
    );
}

/// Маленькая иконка по имени: используется и в кругах, и в строках.
fn icon(ui: &egui::Ui, center: egui::Pos2, size: f32, kind: &str, color: egui::Color32) {
    let painter = ui.painter();
    let stroke = egui::Stroke::new(1.2, color);
    match kind {
        "cpu" => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(size * 1.2, size * 1.2)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            for offset in [-0.85_f32, 0.0, 0.85] {
                painter.line_segment(
                    [
                        center + egui::vec2(offset * size, -size * 1.25),
                        center + egui::vec2(offset * size, -size * 0.7),
                    ],
                    stroke,
                );
            }
        }
        "ram" => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(size * 1.8, size * 1.1)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            for index in 0..3 {
                let x = center.x - size * 0.6 + index as f32 * size * 0.6;
                painter.line_segment(
                    [
                        egui::pos2(x, center.y - size * 0.3),
                        egui::pos2(x, center.y + size * 0.3),
                    ],
                    stroke,
                );
            }
        }
        "gpu" => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(size * 1.9, size * 1.1)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.circle_stroke(center, size * 0.28, stroke);
            painter.line_segment(
                [
                    center + egui::vec2(size * 0.5, size * 0.75),
                    center + egui::vec2(size * 0.5, size * 1.15),
                ],
                stroke,
            );
        }
        "vram" | "window" => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(size * 1.7, size * 1.2)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    center + egui::vec2(-size * 0.85, -size * 0.35),
                    center + egui::vec2(size * 0.85, -size * 0.35),
                ],
                stroke,
            );
        }
        "disk" => {
            // Круг с отверстием — «диск».
            painter.circle_stroke(center, size * 0.85, stroke);
            painter.circle_filled(center, size * 0.22, color);
            painter.circle_stroke(center, size * 0.48, egui::Stroke::new(0.9, color));
        }
        _ => {
            painter.circle_stroke(center, size * 0.6, stroke);
        }
    }
}

/// Строка ресурса: иконка, название и значение, без «скучного» текста.
fn resource_row(ui: &mut egui::Ui, kind: &str, label: &str, value: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        icon(ui, rect.center(), 5.0, kind, color.gamma_multiply(0.8));
        ui.label(egui::RichText::new(label).size(11.0).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(egui::RichText::new(value).size(11.0).color(TEXT));
        });
    });
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).size(10.0).color(MUTED));
    ui.add_space(2.0);
}

fn header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.label(egui::RichText::new(title).size(22.0).strong().color(TEXT));
    ui.label(egui::RichText::new(subtitle).size(12.0).color(MUTED));
    ui.add_space(10.0);
}

fn card(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0, LINE))
        .inner_margin(10.0)
        .corner_radius(10.0)
        .show(ui, body);
}

fn card_row(ui: &mut egui::Ui, label: &str, ok: bool, detail: &str) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0, LINE))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .corner_radius(8.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(if ok { "+" } else { "-" })
                        .size(12.0)
                        .color(if ok { OK } else { WARN }),
                );
                ui.label(egui::RichText::new(label).size(13.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(detail).size(11.0).color(MUTED));
                });
            });
        });
    ui.add_space(4.0);
}

fn draw_nav_icon(painter: &egui::Painter, rect: egui::Rect, tab: Tab, color: egui::Color32) {
    let r = rect.shrink(1.0);
    let c = r.center();
    let stroke = egui::Stroke::new(1.2, color);
    match tab {
        Tab::Home => {
            painter.line_segment([r.left_bottom(), r.center_top()], stroke);
            painter.line_segment([r.center_top(), r.right_bottom()], stroke);
            painter.line_segment(
                [
                    r.left_bottom() + egui::vec2(3.0, 0.0),
                    r.right_bottom() - egui::vec2(3.0, 0.0),
                ],
                stroke,
            );
        }
        Tab::Chat => {
            painter.circle_stroke(c - egui::vec2(0.0, 1.0), 4.6, stroke);
            painter.line_segment([c + egui::vec2(2.0, 3.0), c + egui::vec2(5.0, 6.0)], stroke);
        }
        Tab::Vision => {
            // Глаз: круг и зрачок — «что ALICE видит».
            painter.circle_stroke(c, 4.8, stroke);
            painter.circle_filled(c, 1.7, color);
        }
        Tab::Memory => {
            painter.line_segment([r.center_top(), r.right_center()], stroke);
            painter.line_segment([r.right_center(), r.center_bottom()], stroke);
            painter.line_segment([r.center_bottom(), r.left_center()], stroke);
            painter.line_segment([r.left_center(), r.center_top()], stroke);
        }
        Tab::Files => {
            painter.line_segment([r.left_top(), r.center_top()], stroke);
            painter.line_segment(
                [r.center_top(), r.center_top() + egui::vec2(4.0, 4.0)],
                stroke,
            );
            painter.line_segment(
                [
                    r.center_top() + egui::vec2(4.0, 4.0),
                    r.right_bottom() - egui::vec2(0.0, 2.0),
                ],
                stroke,
            );
            painter.line_segment(
                [r.left_top(), r.left_bottom() - egui::vec2(0.0, 2.0)],
                stroke,
            );
            painter.line_segment(
                [
                    r.left_bottom() - egui::vec2(0.0, 2.0),
                    r.right_bottom() - egui::vec2(0.0, 2.0),
                ],
                stroke,
            );
        }
        Tab::Projects => {
            for (dx, dy) in [(0.0, 0.0), (6.0, 0.0), (0.0, 6.0), (6.0, 6.0)] {
                let min = r.min + egui::vec2(dx + 1.0, dy + 1.0);
                let square = egui::Rect::from_min_size(min, egui::vec2(4.0, 4.0));
                painter.line_segment([square.left_top(), square.right_top()], stroke);
                painter.line_segment([square.right_top(), square.right_bottom()], stroke);
                painter.line_segment([square.right_bottom(), square.left_bottom()], stroke);
                painter.line_segment([square.left_bottom(), square.left_top()], stroke);
            }
        }
        Tab::Skills => {
            painter.line_segment([r.center_top(), r.center_bottom()], stroke);
            painter.line_segment([r.left_center(), r.right_center()], stroke);
            painter.line_segment([r.left_top(), r.right_bottom()], stroke);
            painter.line_segment([r.right_top(), r.left_bottom()], stroke);
        }
        Tab::Scenarios => {
            for offset in [0.0, 4.0, 8.0] {
                painter.line_segment(
                    [
                        r.left_center() + egui::vec2(0.0, offset - 4.0),
                        r.right_center() + egui::vec2(0.0, offset - 4.0),
                    ],
                    stroke,
                );
            }
        }
        Tab::Abilities => {
            painter.circle_stroke(c, 4.0, stroke);
            painter.line_segment(
                [c + egui::vec2(-6.0, 0.0), c + egui::vec2(-4.0, 0.0)],
                stroke,
            );
            painter.line_segment([c + egui::vec2(4.0, 0.0), c + egui::vec2(6.0, 0.0)], stroke);
            painter.line_segment(
                [c + egui::vec2(0.0, -6.0), c + egui::vec2(0.0, -4.0)],
                stroke,
            );
            painter.line_segment([c + egui::vec2(0.0, 4.0), c + egui::vec2(0.0, 6.0)], stroke);
        }
        Tab::Settings => {
            painter.circle_stroke(c, 3.0, stroke);
            for (dx, dy) in [(0.0, -6.0), (0.0, 6.0), (-6.0, 0.0), (6.0, 0.0)] {
                painter.line_segment(
                    [c + egui::vec2(dx * 0.5, dy * 0.5), c + egui::vec2(dx, dy)],
                    stroke,
                );
            }
        }
        Tab::Journal => {
            for offset in [0.0, 4.0, 8.0] {
                painter.line_segment(
                    [
                        r.left_center() + egui::vec2(0.0, offset - 4.0),
                        r.right_center() + egui::vec2(0.0, offset - 4.0),
                    ],
                    stroke,
                );
            }
        }
    }
}

fn ramp(from: egui::Color32, to: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t) as u8;
    egui::Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut result: String = text.chars().take(limit).collect();
    result.push('…');
    result
}

fn short_time(at: Instant) -> String {
    let elapsed = at.elapsed().as_secs();
    if elapsed < 60 {
        format!("{elapsed} с назад")
    } else if elapsed < 3600 {
        format!("{} мин назад", elapsed / 60)
    } else {
        format!("{} ч назад", elapsed / 3600)
    }
}

/// Запрос к модели.
struct Ask {
    text: String,
    profile: &'static str,
    reply: Sender<Answer>,
    /// Кто спросит пользователя о рискованном действии.
    confirm: Option<Arc<dyn alice_ai::tools::Confirmer>>,
}

/// Сколько ждать ответа пользователя на вопрос о подтверждении.
///
/// Поток модели блокируется на это время: бесконечное ожидание повесило бы
/// очередь запросов, поэтому по истечении — отказ.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);

/// Вопрос о рискованном действии, отправленный из потока модели в окно.
struct ConfirmationAsk {
    action: String,
    description: String,
    answer: Sender<bool>,
}

/// Подтверждение через окно: поток модели ждёт, пользователь решает.
struct UiConfirmer {
    requests: Sender<ConfirmationAsk>,
}

impl alice_ai::tools::Confirmer for UiConfirmer {
    fn confirm(&self, request: &alice_security::PermissionRequest, description: &str) -> bool {
        let (answer, wait) = mpsc::channel();
        let ask = ConfirmationAsk {
            action: request.action.clone(),
            description: description.to_string(),
            answer,
        };
        if self.requests.send(ask).is_err() {
            // Окна уже нет — подтверждать некому.
            return false;
        }
        wait.recv_timeout(CONFIRM_TIMEOUT).unwrap_or(false)
    }
}

/// Держатель модели: один поток, один llama-server на всё приложение.
///
/// Раньше `answer()` поднимал сервер на каждое сообщение: около 4 секунд на
/// загрузку плюс генерация, и столько же на остановку. Теперь сервер
/// загружается один раз и живёт до выхода из приложения — ответ приходит
/// за время генерации, а не за время загрузки.
struct ModelHost {
    requests: Sender<Ask>,
    /// Кто спросит пользователя о рискованном действии: один на всё приложение.
    confirmer: Arc<UiConfirmer>,
}

impl ModelHost {
    /// Запустить фоновый поток с моделью.
    ///
    /// Возвращает и канал вопросов о подтверждении: окно должно их видеть.
    fn start() -> (Self, Receiver<ConfirmationAsk>) {
        let (requests, inbox) = mpsc::channel::<Ask>();
        let (confirm, questions) = mpsc::channel::<ConfirmationAsk>();
        let confirmer = Arc::new(UiConfirmer { requests: confirm });
        std::thread::Builder::new()
            .name("alice-model".into())
            .spawn(move || {
                let mut prepared: Option<PreparedServer> = None;
                while let Ok(ask) = inbox.recv() {
                    // Готовим модель под запрошенный профиль, если нужно.
                    let needed = prepared
                        .as_ref()
                        .map(|server| server.profile == ask.profile)
                        .unwrap_or(false);
                    if !needed {
                        prepared = None;
                        match prepare_model(ask.profile) {
                            Ok(server) => prepared = Some(server),
                            Err(reason) => {
                                let _ = ask.reply.send(Answer::Failed(reason));
                                continue;
                            }
                        }
                    }
                    let Some(server) = prepared.as_ref() else {
                        let _ = ask
                            .reply
                            .send(Answer::Failed("модель не подготовлена".into()));
                        continue;
                    };
                    // Пустой текст — это прогрев: отвечать не нужно.
                    if ask.text.trim().is_empty() {
                        let _ = ask.reply.send(Answer::Reply {
                            text: String::new(),
                            actions: Vec::new(),
                        });
                        continue;
                    }
                    match generate(server, &ask.text, ask.confirm) {
                        Ok((text, actions)) => {
                            let _ = ask.reply.send(Answer::Reply { text, actions });
                        }
                        Err(reason) => {
                            // Сервер мог умереть: сбрасываем и поднимем заново.
                            prepared = None;
                            let _ = ask.reply.send(Answer::Failed(reason));
                        }
                    }
                }
            })
            .ok();
        (
            Self {
                requests,
                confirmer,
            },
            questions,
        )
    }

    /// Прогреть модель в фоне, не дожидаясь вопроса.
    ///
    /// Загрузка llama-server занимает около 3 секунд. Если начать её при
    /// старте, первый вопрос не ждёт диск.
    fn prewarm(&self, profile: &'static str) {
        let (sender, _receiver) = mpsc::channel();
        let _ = self.requests.send(Ask {
            text: String::new(),
            profile,
            reply: sender,
            confirm: None,
        });
    }

    /// Отправить запрос модели.
    fn ask(&self, text: String, profile: &'static str) -> Option<Receiver<Answer>> {
        let (sender, receiver) = mpsc::channel();
        self.requests
            .send(Ask {
                text,
                profile,
                reply: sender,
                confirm: Some(Arc::clone(&self.confirmer) as Arc<dyn alice_ai::tools::Confirmer>),
            })
            .ok()?;
        Some(receiver)
    }
}

/// Подготовленный локальный сервер.
///
/// `prepared` владеет живым `llama-server`: именно поэтому модель грузится
/// один раз, а не на каждый вопрос.
struct PreparedServer {
    prepared: alice_ai::PreparedAi,
    profile: &'static str,
}

/// Поднять модель под профиль.
fn prepare_model(profile: &'static str) -> Result<PreparedServer, String> {
    let runtime = alice_ai::LocalRuntime::discover().map_err(|error| {
        format!(
            "движок llama.cpp не найден ({error}).\n\n\
             Что сделать: меню «Пуск» → ALICE → «Загрузить компоненты ИИ».\n\
             Скрипт скачает llama.cpp и модель в {}.",
            alice_ai::default_root().display()
        )
    })?;
    // Подчищаем серверы, оставшиеся от прошлых запусков: они держат VRAM, а
    // иногда и каналы вывода родителя. Живые (у кого родитель жив) не трогаем.
    alice_ai::stop_stale_servers(&runtime);
    // Отдельно проверяем, что модели действительно скачаны: без них
    // llama-server запустится, но работать не сможет.
    let installed = alice_ai::builtin_catalog()
        .into_iter()
        .filter(|spec| runtime.is_installed(spec))
        .count();
    if installed == 0 {
        return Err(format!(
            "модель ИИ не установлена.\n\n\
             Что сделать: меню «Пуск» → ALICE → «Загрузить компоненты ИИ».\n\
             Модель скачается в {}.",
            runtime.models().display()
        ));
    }
    let ai = alice_ai::LocalAi::new(runtime, resources_profile(profile));
    let prepared = ai
        .prepare(&alice_ai::Requirements {
            needs_tools: true,
            min_context: 4096,
            ..Default::default()
        })
        .map_err(|error| format!("модель не подготовлена: {error}"))?;
    Ok(PreparedServer { prepared, profile })
}

/// Сгенерировать ответ на уже загруженной модели.
///
/// Модель получает инструменты и может их вызвать: открыть программу,
/// открыть ссылку, найти файл, посмотреть на экран и поработать в уже
/// открытом приложении. Действие выполняется до ответа, поэтому ALICE
/// действительно делает, а не говорит «не могу».
fn generate(
    server: &PreparedServer,
    text: &str,
    confirm: Option<Arc<dyn alice_ai::tools::Confirmer>>,
) -> Result<(String, Vec<String>), String> {
    alice_runtime::agent::run_agent_with(server.prepared.server.provider(), text, confirm)
}

/// Прогреть синтез речи в фоне.
///
/// Первый вызов Silero поднимает Python-воркер и грузит torch с моделью
/// (несколько секунд). Без прогрева голос отставал от текста: ответ уже
/// на экране, а звук появлялся позже.
fn warm_speech() {
    std::thread::Builder::new()
        .name("alice-tts-warm".into())
        .spawn(|| {
            let Ok(platform) = alice_platform::Platform::current() else {
                return;
            };
            if !platform.silero_available() {
                return;
            }
            // Короткая фраза: нужен сам факт загрузки модели, а не звук.
            let request = alice_platform::SpeechRequest::new("а".to_string());
            let _ = platform.speech().synthesize(&request);
        })
        .ok();
}

/// Подготовленная фраза: звук и пауза после него.
struct PreparedSpeech {
    wav: Vec<u8>,
    pause_ms: u32,
}

/// Озвучить ответ, не блокируя кадр интерфейса.
///
/// Синтез следующей фразы идёт параллельно проигрыванию текущей: пауза
/// между фразами — это заданная пауза, а не время синтеза. Поколение
/// отменяет старую очередь, поэтому два ответа не накладываются.
fn speak_async(text: String) {
    let generation = SPEECH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    SPEECH_ACTIVE.store(true, Ordering::SeqCst);
    let prefs = speech_prefs();
    let spawned = std::thread::Builder::new()
        .name("alice-tts".into())
        .spawn(move || {
            let Ok(platform) = alice_platform::Platform::current() else {
                if SPEECH_GENERATION.load(Ordering::SeqCst) == generation {
                    SPEECH_ACTIVE.store(false, Ordering::SeqCst);
                }
                return;
            };
            let (service, _fallback) = platform.speech_owned();
            let playback = Arc::clone(&service);
            // Новый ответ не должен накладываться на старый.
            let _ = playback.stop();

            let phrases = alice_voice::text::ssml_chunks(&text, prefs.speed, prefs.pitch);
            if phrases.is_empty() {
                if SPEECH_GENERATION.load(Ordering::SeqCst) == generation {
                    SPEECH_ACTIVE.store(false, Ordering::SeqCst);
                }
                return;
            }

            let (sender, receiver) = mpsc::sync_channel::<PreparedSpeech>(2);
            let producer = std::thread::Builder::new()
                .name("alice-tts-synth".into())
                .spawn(move || {
                    for phrase in phrases {
                        if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let mut request = alice_platform::SpeechRequest::new(phrase.text.clone());
                        request.voice = Some(prefs.voice.clone());
                        request.volume = prefs.volume;
                        request.ssml = true;
                        let Ok(wav) = service.synthesize(&request) else {
                            continue;
                        };
                        if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let wav =
                            alice_voice::trim_silence(&wav, alice_voice::pcm::DEFAULT_SILENCE_DBFS);
                        let extra = u32::from(phrase.pause_after_ms)
                            .saturating_sub(u32::from(alice_voice::text::SENTENCE_PAUSE_MS));
                        let prepared = PreparedSpeech {
                            wav,
                            pause_ms: u32::from(prefs.pause_ms) + extra,
                        };
                        if sender.send(prepared).is_err() {
                            break;
                        }
                    }
                })
                .ok();

            loop {
                if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                    break;
                }
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(prepared) => {
                        if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let guard = lock_playback();
                        if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let played = playback.play(&prepared.wav);
                        drop(guard);
                        if played.is_err() {
                            break;
                        }
                        if SPEECH_GENERATION.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        if prepared.pause_ms > 0 {
                            std::thread::sleep(Duration::from_millis(u64::from(prepared.pause_ms)));
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if let Some(producer) = producer {
                let _ = producer.join();
            }
            if SPEECH_GENERATION.load(Ordering::SeqCst) == generation {
                SPEECH_ACTIVE.store(false, Ordering::SeqCst);
            }
        });
    if spawned.is_err() {
        SPEECH_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Разбить текст на фразы для озвучки (используется в тестах).
///
/// Границы задаёт `alice_voice::segment`: конец предложения и абзац, без
/// разрыва по `:` и `;`.
#[cfg(test)]
fn split_for_speech(text: &str) -> Vec<String> {
    alice_voice::text::ssml_chunks(text, 95, -5)
        .into_iter()
        .map(|phrase| phrase.text)
        .collect()
}

/// Быстрые команды, которым не нужна языковая модель.
///
/// Время, запуск известной программы и открытие ссылки известны заранее:
/// выполнять их через 4B-модель значит ждать 10-15 секунд на пустом месте.
fn fast_command(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    let lower = lower.trim_end_matches(['.', '!', '?']).trim().to_string();
    match lower.as_str() {
        "который час" | "сколько времени" | "сколько сейчас времени" =>
        {
            return Some(format!("Сейчас {}.", fast_clock("%TIME%", clock_minutes)));
        }
        "какое сегодня число" | "какая сегодня дата" | "какая дата" | "сегодняшняя дата" =>
        {
            return Some(format!(
                "Сегодня {}.",
                fast_clock("%DATE%", |text| text.to_string())
            ));
        }
        "what time is it" | "what's the time" | "time" => {
            return Some(format!("Сейчас {}", fast_clock("%TIME%", clock_minutes)));
        }
        "what is the date" | "what's the date" | "today's date" | "date" => {
            return Some(format!(
                "Сегодня {}",
                fast_clock("%DATE%", |text| text.to_string())
            ));
        }
        "что в буфере" | "что скопировано" | "что в буфере обмена" | "clipboard" =>
        {
            return Some(clipboard_reply());
        }
        "сделай скриншот" | "скриншот" | "скрин" | "screenshot" => {
            return Some(screenshot_reply());
        }
        _ => {}
    }

    // Музыка и звук - это одна клавиша, модель здесь не нужна.
    if let Some((key, action)) = media_command(&lower) {
        return Some(press_keys(key, 1, action));
    }
    if let Some((key, steps, action)) = volume_command(&lower) {
        return Some(press_keys(key, steps, action));
    }

    // «открой сайт youtube.com» / «открой страницу ...»
    if let Some(rest) = lower
        .strip_prefix("открой сайт ")
        .or_else(|| lower.strip_prefix("открой страницу "))
        .or_else(|| lower.strip_prefix("open site "))
        .or_else(|| lower.strip_prefix("open page "))
    {
        let url = rest.trim();
        if url.contains('.') && !url.contains(' ') {
            return Some(fast_url(url));
        }
        if let Some(site) = known_site(url) {
            return Some(match fast_launch(site) {
                Ok(()) => format!("Открываю {url}."),
                Err(reason) => format!("Не удалось открыть {url}: {reason}"),
            });
        }
    }

    // «открой калькулятор» / «запусти блокнот»
    let rest = lower
        .strip_prefix("открой ")
        .or_else(|| lower.strip_prefix("запусти "))
        .or_else(|| lower.strip_prefix("open "))?
        .trim();
    if rest.contains('.') && !rest.contains(' ') && !rest.contains('\\') {
        return Some(fast_url(rest));
    }
    if let Some(site) = known_site(rest) {
        return Some(match fast_launch(site) {
            Ok(()) => format!("Открываю {rest}."),
            Err(reason) => format!("Не удалось открыть {rest}: {reason}"),
        });
    }
    if is_known_app(rest) {
        return Some(fast_app(rest));
    }
    if let Some(folder) = known_folder(rest) {
        return Some(fast_folder(rest, folder));
    }
    if let Some(name) = rest
        .strip_prefix("файл ")
        .or_else(|| rest.strip_prefix("file "))
    {
        return Some(open_file_reply(name.trim()));
    }
    None
}

/// Известные сайты по разговорному названию.
///
/// Без этой таблицы «открой ютуб» уходило в модель, а та не знала адреса.
/// Здесь только открытие страницы: браузер выбирает сама Windows, поэтому
/// сайт открывается вкладкой в уже открытом браузере, а не вторым окном.
fn known_site(name: &str) -> Option<&'static str> {
    Some(match name.trim() {
        "ютуб" | "ю тубе" | "youtube" => "https://www.youtube.com",
        "вк" | "вконтакте" | "vk" => "https://vk.com",
        "гугл" | "google" => "https://www.google.com",
        "яндекс" | "yandex" => "https://ya.ru",
        "почта" | "gmail" | "джимейл" => "https://mail.google.com",
        "телеграм" | "телеграмм" | "telegram" => "https://web.telegram.org",
        "википедия" | "wikipedia" => "https://ru.wikipedia.org",
        "кинопоиск" => "https://www.kinopoisk.ru",
        "озон" | "ozon" => "https://www.ozon.ru",
        "вайлдберриз" | "wildberries" => "https://www.wildberries.ru",
        _ => return None,
    })
}

/// Программы, которые можно запустить без модели.
fn is_known_app(name: &str) -> bool {
    matches!(
        name,
        "калькулятор"
            | "calculator"
            | "блокнот"
            | "notepad"
            | "проводник"
            | "explorer"
            | "браузер"
            | "browser"
            | "paint"
            | "пейнт"
            | "рисование"
            | "настройки"
            | "settings"
            | "диспетчер задач"
            | "task manager"
            | "терминал"
            | "terminal"
            | "word"
            | "ворд"
            | "excel"
            | "эксель"
    )
}

fn fast_app(name: &str) -> String {
    let resolved = alice_tools::base::resolve_app_name(name);
    match fast_launch(&resolved) {
        Ok(()) => format!("Открываю {name}."),
        Err(reason) => format!("Не удалось открыть {name}: {reason}"),
    }
}

fn fast_url(url: &str) -> String {
    let target = if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    match fast_launch(&target) {
        Ok(()) => format!("Открываю {url}."),
        Err(reason) => format!("Не удалось открыть {url}: {reason}"),
    }
}

/// Запустить программу или ссылку без окна консоли.
fn fast_launch(target: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd")
            .args(["/C", "start", "", target])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("только Windows".to_string())
    }
}

/// Часы: `cmd /C echo %TIME%` даёт локальное время без лишних зависимостей.
fn fast_clock(pattern: &str, pick: impl Fn(&str) -> String) -> String {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(output) = std::process::Command::new("cmd")
            .args(["/C", &format!("echo {pattern}")])
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return pick(trimmed);
                }
            }
        }
    }
    "не удалось узнать".to_string()
}

fn clock_minutes(text: &str) -> String {
    let mut parts = text.split(':');
    match (parts.next(), parts.next()) {
        (Some(hour), Some(minute)) => format!("{hour}:{minute}"),
        _ => text.to_string(),
    }
}

/// Медиа-команды: (виртуальная клавиша Windows, что делаем).
fn media_command(name: &str) -> Option<(u16, &'static str)> {
    Some(match name {
        "пауза" | "продолжи" | "играй" | "плей" | "play" | "pause" | "resume" => {
            (0xB3, "Пауза / продолжить")
        }
        "следующий трек" | "дальше" | "следующая песня" | "next track" | "next" => {
            (0xB0, "Следующий трек")
        }
        "предыдущий трек" | "назад трек" | "предыдущая песня" | "previous track" | "previous" => {
            (0xB1, "Предыдущий трек")
        }
        "выключи звук" | "без звука" | "mute" => (0xAD, "Звук выключен"),
        _ => return None,
    })
}

/// Громкость: (клавиша, сколько раз нажать, что делаем).
fn volume_command(name: &str) -> Option<(u16, usize, &'static str)> {
    Some(match name {
        "тише" | "сделай тише" | "убавь звук" | "volume down" => {
            (0xAE, 6, "Тише")
        }
        "громче" | "сделай громче" | "прибавь звук" | "volume up" => {
            (0xAF, 6, "Громче")
        }
        _ => return None,
    })
}

/// Папка пользователя, которую можно открыть одной командой.
fn known_folder(name: &str) -> Option<&'static str> {
    Some(match name {
        "загрузки" | "загрузка" | "downloads" => "Downloads",
        "документы" | "documents" => "Documents",
        "картинки" | "изображения" | "pictures" => "Pictures",
        "музыка" | "music" => "Music",
        "видео" | "videos" => "Videos",
        "рабочий стол" | "desktop" => "Desktop",
        _ => return None,
    })
}

fn fast_folder(name: &str, folder: &str) -> String {
    let Some(profile) = std::env::var_os("USERPROFILE") else {
        return "Не удалось определить папку пользователя".to_string();
    };
    let path = std::path::Path::new(&profile).join(folder);
    match fast_launch(&path.to_string_lossy()) {
        Ok(()) => format!("Открываю папку «{name}»."),
        Err(reason) => format!("Не удалось открыть «{name}»: {reason}"),
    }
}

/// Нажать клавишу (или несколько раз) без окна консоли.
fn press_keys(key: u16, times: usize, action: &str) -> String {
    let platform = match alice_platform::Platform::current() {
        Ok(platform) => platform,
        Err(error) => return format!("Не удалось: {error}"),
    };
    for _ in 0..times {
        if let Err(error) = platform
            .input()
            .perform(&alice_platform::InputAction::KeyPress { key })
        {
            return format!("Не удалось: {error}");
        }
    }
    format!("{action}: готово.")
}

/// Настройки интерфейса, которые переживают перезапуск.
struct SavedSettings {
    voice_on: Option<bool>,
    voice_name: Option<String>,
    voice_volume: Option<f32>,
    voice_pause_ms: Option<u16>,
    voice_speed: Option<u16>,
    voice_pitch: Option<i16>,
    profile: Option<String>,
    quality: Option<Quality>,
    tab: Option<Tab>,
}

impl SavedSettings {
    fn load() -> Option<Self> {
        let text = std::fs::read_to_string(settings_path()).ok()?;
        Some(Self::parse(&text))
    }

    /// Разобрать сохранённые настройки. Неизвестные ключи игнорируются:
    /// файл может быть от другой версии.
    fn parse(text: &str) -> Self {
        let mut saved = Self {
            voice_on: None,
            voice_name: None,
            voice_volume: None,
            voice_pause_ms: None,
            voice_speed: None,
            voice_pitch: None,
            profile: None,
            quality: None,
            tab: None,
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "voice" => {
                    saved.voice_on = Some(value == "1" || value.eq_ignore_ascii_case("true"))
                }
                "profile" if !value.is_empty() => saved.profile = Some(value.to_string()),
                "quality" => saved.quality = Quality::from_key(value),
                "tab" => saved.tab = tab_from_key(value),
                "voice_name" if !value.is_empty() => saved.voice_name = Some(value.to_string()),
                "volume" => saved.voice_volume = value.parse::<f32>().ok(),
                "pause_ms" => saved.voice_pause_ms = value.parse::<u16>().ok(),
                "speed" => saved.voice_speed = value.parse::<u16>().ok(),
                "pitch" => saved.voice_pitch = value.parse::<i16>().ok(),
                _ => {}
            }
        }
        saved
    }
}

/// Где лежат настройки интерфейса.
fn settings_path() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        std::path::Path::new(&dir)
            .join("ALICE")
            .join("ui-state.txt")
    } else {
        std::env::temp_dir().join("alice-ui-state.txt")
    }
}

fn tab_from_key(value: &str) -> Option<Tab> {
    Some(match value.trim() {
        "Home" => Tab::Home,
        "Chat" => Tab::Chat,
        "Vision" => Tab::Vision,
        "Memory" => Tab::Memory,
        "Files" => Tab::Files,
        "Projects" => Tab::Projects,
        "Skills" => Tab::Skills,
        "Scenarios" => Tab::Scenarios,
        "Abilities" => Tab::Abilities,
        "Settings" => Tab::Settings,
        "Journal" => Tab::Journal,
        _ => return None,
    })
}

impl AliceApp {
    fn apply_saved(&mut self, saved: SavedSettings) {
        if let Some(voice) = saved.voice_on {
            self.voice_on = voice;
        }
        if let Some(profile) = saved.profile {
            self.profile = match profile.as_str() {
                "Eco" => "Eco",
                "Performance" => "Performance",
                "Balanced" => "Balanced",
                _ => self.profile,
            };
        }
        if let Some(quality) = saved.quality {
            self.motion.quality = quality;
        }
        if let Some(tab) = saved.tab {
            self.tab = tab;
        }
        if let Some(name) = saved.voice_name {
            if matches!(name.as_str(), "xenia" | "kseniya" | "baya") {
                self.voice_name = name;
            }
        }
        if let Some(volume) = saved.voice_volume {
            if (0.3..=1.0).contains(&volume) {
                self.voice_volume = volume;
            }
        }
        if let Some(pause) = saved.voice_pause_ms {
            self.voice_pause_ms = pause.min(600);
        }
        if let Some(speed) = saved.voice_speed {
            if (85..=115).contains(&speed) {
                self.voice_speed = speed;
            }
        }
        if let Some(pitch) = saved.voice_pitch {
            if (-12..=6).contains(&pitch) {
                self.voice_pitch = pitch;
            }
        }
        self.sync_speech_prefs();
    }

    /// Передать настройки голоса потоку озвучки.
    fn sync_speech_prefs(&self) {
        set_speech_prefs(SpeechPrefs {
            voice: self.voice_name.clone(),
            volume: self.voice_volume,
            pause_ms: self.voice_pause_ms,
            speed: self.voice_speed,
            pitch: self.voice_pitch,
        });
    }

    fn settings_snapshot(&self) -> String {
        format!(
            "voice={}\nprofile={}\nquality={}\ntab={:?}\nvoice_name={}\nvolume={:.2}\npause_ms={}\nspeed={}\npitch={}\n",
            if self.voice_on { 1 } else { 0 },
            self.profile,
            self.motion.quality.key(),
            self.tab,
            self.voice_name,
            self.voice_volume,
            self.voice_pause_ms,
            self.voice_speed,
            self.voice_pitch
        )
    }

    /// Записать настройки, если они изменились.
    fn persist_settings(&mut self) {
        let snapshot = self.settings_snapshot();
        if snapshot == self.settings_saved {
            return;
        }
        self.settings_saved = snapshot.clone();
        let path = settings_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, snapshot);
    }

    /// Сработавшие напоминания: показать и озвучить.
    fn fire_reminders(&mut self) {
        let now = Instant::now();
        let mut due = Vec::new();
        self.reminders.retain(|(at, text)| {
            if *at <= now {
                due.push(text.clone());
                false
            } else {
                true
            }
        });
        for text in due {
            self.messages.push(Message {
                role: Role::Alice,
                text: format!("Напоминание: {text}"),
                at: Instant::now(),
            });
            self.log(format!("Напоминание: {text}"));
            self.state = if self.voice_on {
                CoreState::Speaking
            } else {
                CoreState::Success
            };
            if self.voice_on {
                speak_async(format!("Напоминание. {text}"));
            }
        }
    }
}

/// Разобрать «напомни через 5 минут позвонить маме».
fn parse_reminder(text: &str) -> Option<(Duration, String)> {
    const PREFIXES: [&str; 5] = [
        "напомни мне через ",
        "напомни через ",
        "напомни мне ",
        "напомни ",
        "remind me in ",
    ];
    let lower = text.trim().to_lowercase();
    let prefix = PREFIXES.iter().find(|prefix| lower.starts_with(**prefix))?;
    let skip = prefix.chars().count();
    let body: String = text.trim().chars().skip(skip).collect();
    let mut parts = body.split_whitespace();
    let count: u64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?.to_lowercase();
    let what = parts.collect::<Vec<_>>().join(" ");
    let seconds = match unit.as_str() {
        "секунду" | "секунды" | "секунд" | "сек" | "second" | "seconds" | "s" => {
            count
        }
        "минуту" | "минуты" | "минут" | "мин" | "minute" | "minutes" | "m" => {
            count * 60
        }
        "час" | "часа" | "часов" | "hour" | "hours" | "h" => count * 3600,
        _ => return None,
    };
    if seconds == 0 || seconds > 24 * 3600 {
        return None;
    }
    let what = if what.is_empty() {
        "время вышло".to_string()
    } else {
        what
    };
    Some((Duration::from_secs(seconds), what))
}

/// Просьба показать погоду.
fn is_weather_command(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let lower = lower.trim_end_matches(['.', '!', '?']).trim();
    matches!(
        lower,
        "какая погода"
            | "погода"
            | "погода сегодня"
            | "какая сегодня погода"
            | "what's the weather"
            | "what is the weather"
            | "weather"
    )
}

/// Погода через браузер и зрение: открыть страницу, дождаться, прочитать экран.
fn weather_answer() -> Answer {
    const PAGE: &str = "https://yandex.ru/pogoda";
    let action = format!("url.open: {PAGE}");
    if let Err(reason) = fast_launch(PAGE) {
        return Answer::Failed(format!("Не удалось открыть браузер: {reason}"));
    }
    // Браузеру нужно время на запуск и отрисовку, поэтому пробуем несколько
    // раз: сначала после 10 с, потом ещё дважды с паузой 4 с.
    let mut last_error = None;
    for attempt in 0..3 {
        let pause = if attempt == 0 { 10 } else { 4 };
        std::thread::sleep(Duration::from_secs(pause));
        match read_screen_temperature() {
            Ok(Some(temperature)) => {
                return Answer::Reply {
                    text: format!("На экране погода: {temperature}."),
                    actions: vec![action, "vision: прочитал текст с экрана".to_string()],
                }
            }
            Ok(None) => last_error = None,
            Err(error) => last_error = Some(error),
        }
    }
    match last_error {
        Some(error) => Answer::Failed(format!("Зрение не сработало: {error}")),
        None => Answer::Reply {
            text: "Открыл погоду, но температуру на экране не разобрал.".to_string(),
            actions: vec![
                action,
                "vision: текст распознан, температура не найдена".to_string(),
            ],
        },
    }
}

/// Снять основной экран и попробовать прочитать с него температуру.
fn read_screen_temperature() -> Result<Option<String>, String> {
    let platform = alice_platform::Platform::current().map_err(|error| error.to_string())?;
    let capture = platform
        .screen()
        .capture(&alice_platform::CaptureTarget::Primary)
        .map_err(|error| error.to_string())?;
    let ocr = platform
        .ocr()
        .recognize(&capture.pixels, capture.width, capture.height, Some("ru"))
        .map_err(|error| error.to_string())?;
    Ok(alice_platform::ocr::find_temperature(&ocr.text))
}

/// Скриншот всего экрана в «Изображения\ALICE».
fn screenshot_reply() -> String {
    let Ok(platform) = alice_platform::Platform::current() else {
        return "Платформа недоступна".to_string();
    };
    let Ok(capture) = platform
        .screen()
        .capture(&alice_platform::CaptureTarget::Primary)
    else {
        return "Не удалось снять экран".to_string();
    };
    let Some(profile) = std::env::var_os("USERPROFILE") else {
        return "Не нашёл папку пользователя".to_string();
    };
    let dir = std::path::Path::new(&profile)
        .join("Pictures")
        .join("ALICE");
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return format!("Не удалось создать папку: {error}");
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("screenshot-{stamp}.png"));
    match write_png_bgra(&path, &capture.pixels, capture.width, capture.height) {
        Ok(()) => format!("Скриншот сохранён: {}", path.display()),
        Err(error) => format!("Не удалось сохранить скриншот: {error}"),
    }
}

/// Записать снимок экрана (BGRA) в PNG.
fn write_png_bgra(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    let mut rgba = pixels.to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(&rgba)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Что лежит в буфере обмена.
fn clipboard_reply() -> String {
    let Ok(platform) = alice_platform::Platform::current() else {
        return "Платформа недоступна".to_string();
    };
    match platform.clipboard().get_text() {
        Ok(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return "Буфер обмена пуст.".to_string();
            }
            let short: String = trimmed.chars().take(400).collect();
            if trimmed.chars().count() > 400 {
                format!("В буфере обмена: {short}…")
            } else {
                format!("В буфере обмена: {short}")
            }
        }
        Err(error) => format!("Не удалось прочитать буфер: {error}"),
    }
}

/// Открыть файл по имени: поиск по папкам пользователя.
fn open_file_reply(query: &str) -> String {
    let query = query.trim();
    if query.is_empty() {
        return "Какой файл открыть?".to_string();
    }
    match find_file(query) {
        Some(path) => {
            let name = path
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| query.to_string());
            match fast_launch(&path.to_string_lossy()) {
                Ok(()) => format!("Открываю файл «{name}»."),
                Err(reason) => format!("Не удалось открыть «{name}»: {reason}"),
            }
        }
        None => format!("Не нашёл файл «{query}» в папках пользователя."),
    }
}

/// Поиск файла в привычных папках пользователя.
fn find_file(query: &str) -> Option<std::path::PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    let wanted = query.to_lowercase();
    for folder in [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Videos",
        "Music",
    ] {
        let base = std::path::Path::new(&profile).join(folder);
        if let Some(found) = search_dir(&base, &wanted, 0) {
            return Some(found);
        }
    }
    None
}

fn search_dir(dir: &std::path::Path, wanted: &str, depth: usize) -> Option<std::path::PathBuf> {
    if depth > 3 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    let mut partial = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            if !name.starts_with('.') {
                subdirs.push(path);
            }
            continue;
        }
        let stem = path
            .file_stem()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if stem == wanted || name == wanted {
            return Some(path);
        }
        if partial.is_none() && (stem.contains(wanted) || name.contains(wanted)) {
            partial = Some(path);
        }
    }
    for subdir in subdirs {
        if let Some(found) = search_dir(&subdir, wanted, depth + 1) {
            return Some(found);
        }
    }
    partial
}

fn stop_speech() {
    // Новое поколение: старый поток синтеза и проигрывания выходит сам,
    // поэтому очередь не продолжается после «замолчи».
    SPEECH_GENERATION.fetch_add(1, Ordering::SeqCst);
    SPEECH_ACTIVE.store(false, Ordering::SeqCst);
    if let Ok(platform) = alice_platform::Platform::current() {
        let _ = platform.speech().stop();
    }
}

/// Иконка окна и панели задач.
///
/// PNG встроен в бинарник, поэтому приложение не зависит от внешних файлов
/// и иконка есть даже при запуске из другой папки.
fn window_icon() -> egui::IconData {
    const PNG: &[u8] = include_bytes!("../../../assets/alice.png");
    match load_icon(PNG) {
        Some(icon) => icon,
        None => {
            // Без иконки окно всё равно откроется — это не критично.
            egui::IconData {
                rgba: Vec::new(),
                width: 0,
                height: 0,
            }
        }
    }
}

/// Разобрать PNG в RGBA для egui.
fn load_icon(bytes: &[u8]) -> Option<egui::IconData> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    buffer.truncate(info.buffer_size());
    // egui ждёт RGBA; PNG может быть RGB или градациями серого.
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    Some(egui::IconData {
        rgba: buffer,
        width: info.width,
        height: info.height,
    })
}

fn main() -> eframe::Result<()> {
    // Осведомлённость о DPI задаётся до создания окна: после система уже не
    // позволит её изменить, и координаты зрения разойдутся с пикселями на
    // мониторах с масштабом ≠ 100 %.
    alice_platform::prepare_process();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Окно открывается развёрнутым на весь экран: при 1360×860 на
            // большом мониторе интерфейс занимал угол, а глазам приходилось
            // искать элементы. Размер 1360×860 остаётся запасным на случай,
            // если окно вернут в обычное состояние.
            .with_maximized(true)
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([1100.0, 700.0])
            .with_title("ALICE")
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "ALICE",
        options,
        Box::new(|cc| Ok(Box::new(AliceApp::new(cc)))),
    )
}
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    use alice_ai::tools::Confirmer as _;
    use std::time::Duration;

    #[test]
    fn short_text_is_wrapped_in_ssml() {
        let phrases = split_for_speech("Привет!");
        assert_eq!(phrases.len(), 1);
        assert!(phrases[0].starts_with("<speak><prosody"));
        assert!(phrases[0].contains("Привет!"));
        assert!(phrases[0].ends_with("</prosody></speak>"));
    }

    #[test]
    fn short_sentences_are_merged_for_prosody() {
        let text = "Первое предложение. Второе предложение! Третье? И ещё одно.";
        let phrases = split_for_speech(text);
        assert_eq!(phrases.len(), 1, "фразы не склеены: {phrases:?}");
        assert!(phrases[0].contains("Третье"));
        assert!(phrases[0].contains("<break time=\"180ms\"/>"));
    }

    #[test]
    fn long_text_is_split_by_the_limit() {
        let text = "Предложение номер один. ".repeat(20);
        let phrases = split_for_speech(&text);
        assert!(phrases.len() > 1, "длинный текст не разбит: {phrases:?}");
        for phrase in &phrases {
            assert!(phrase.starts_with("<speak>"));
            let body = phrase
                .trim_start_matches("<speak><prosody")
                .split('>')
                .nth(1)
                .unwrap_or_default();
            assert!(
                body.chars().count() <= alice_voice::text::MAX_PHRASE_CHARS + 64,
                "фраза длиннее предела: {phrase}"
            );
        }
    }

    #[test]
    fn voice_settings_survive_a_restart() {
        let snapshot = "voice=1\nprofile=Balanced\nquality=balanced\ntab=Chat\n\
                        voice_name=kseniya\nvolume=0.80\npause_ms=200\nspeed=97\npitch=-6\n";
        let saved = SavedSettings::parse(snapshot);
        assert_eq!(saved.voice_name.as_deref(), Some("kseniya"));
        assert_eq!(saved.voice_volume, Some(0.8));
        assert_eq!(saved.voice_pause_ms, Some(200));
        assert_eq!(saved.voice_speed, Some(97));
        assert_eq!(saved.voice_pitch, Some(-6));
        assert_eq!(saved.tab, Some(Tab::Chat));
        assert_eq!(saved.voice_on, Some(true));
    }

    #[test]
    fn broken_voice_settings_are_ignored() {
        let saved =
            SavedSettings::parse("voice_name=\nvolume=abc\npause_ms=9999\nspeed=abc\npitch=x\n");
        assert!(saved.voice_name.is_none());
        assert!(saved.voice_volume.is_none());
        // Значение разбирается, но `apply_saved` ограничивает его 600 мс.
        assert_eq!(saved.voice_pause_ms, Some(9999));
        assert!(saved.voice_speed.is_none());
        assert!(saved.voice_pitch.is_none());
    }

    /// Подтверждение из окна: поток модели ждёт, пока пользователь не ответит.
    #[test]
    fn ui_confirmer_waits_for_the_user_answer() {
        let started = Instant::now();
        let (requests, questions) = mpsc::channel();
        let confirmer = Arc::new(UiConfirmer { requests });
        let request = alice_security::PermissionRequest {
            action: "ui.click".to_string(),
            required: vec!["input.control".to_string()],
            risk: alice_security::RiskClass::Significant,
            confirmed: false,
            dry_run: false,
        };
        let waiting = {
            let confirmer = Arc::clone(&confirmer);
            let request = request.clone();
            std::thread::spawn(move || confirmer.confirm(&request, "БУДЕТ клик по «OK»"))
        };
        let ask = questions
            .recv_timeout(Duration::from_secs(5))
            .expect("вопрос должен прийти в окно");
        assert_eq!(ask.action, "ui.click");
        assert_eq!(ask.description, "БУДЕТ клик по «OK»");
        ask.answer.send(true).expect("ответ доставлен");
        assert!(
            waiting.join().expect("поток подтверждения"),
            "согласие пользователя должно вернуться как true"
        );
        assert!(started.elapsed() < Duration::from_secs(5));

        // Отказ: второй вопрос и ответ «нет».
        let waiting = {
            let confirmer = Arc::clone(&confirmer);
            let request = request.clone();
            std::thread::spawn(move || confirmer.confirm(&request, "БУДЕТ клик"))
        };
        let ask = questions
            .recv_timeout(Duration::from_secs(5))
            .expect("вопрос");
        ask.answer.send(false).expect("ответ доставлен");
        assert!(!waiting.join().expect("поток подтверждения"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[cfg(test)]
mod fast_command_tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn time_command_answers_within_two_seconds() {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(fast_command("который час"));
        });
        let reply = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("ответ за 2 с")
            .expect("ответ");
        assert!(reply.starts_with("Сейчас"), "{reply}");
    }

    #[test]
    fn unknown_command_is_not_hijacked() {
        assert!(fast_command("расскажи про чёрные дыры").is_none());
        assert!(fast_command("сколько будет два плюс два").is_none());
    }

    #[test]
    fn known_apps_are_recognized_without_launching() {
        assert!(is_known_app("калькулятор"));
        assert!(is_known_app("блокнот"));
        assert!(!is_known_app("фотошоп"));
    }
}

#[cfg(test)]
mod fast_extra_tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn media_and_folder_commands_are_classified_within_a_second() {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let media = media_command("пауза").map(|(key, _)| key);
            let volume = volume_command("тише").map(|(key, steps, _)| (key, steps));
            let folder = known_folder("загрузки").map(str::to_string);
            let _ = tx.send((media, volume, folder));
        });
        let (media, volume, folder) = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("классификация за 1 с");
        assert_eq!(media, Some(0xB3));
        assert_eq!(volume, Some((0xAE, 6)));
        assert_eq!(folder.as_deref(), Some("Downloads"));
        assert!(media_command("расскажи анекдот").is_none());
        assert!(volume_command("громкость 50").is_none());
        assert!(known_folder("фотошоп").is_none());
    }

    #[test]
    fn reminder_is_parsed_without_model() {
        let (delay, what) =
            parse_reminder("напомни через 5 минут позвонить маме").expect("напоминание");
        assert_eq!(delay.as_secs(), 300);
        assert_eq!(what, "позвонить маме");
        assert_eq!(
            parse_reminder("напомни через 2 часа чай")
                .expect("напоминание")
                .0
                .as_secs(),
            7200
        );
        assert_eq!(
            parse_reminder("remind me in 30 seconds check the oven")
                .expect("напоминание")
                .1,
            "check the oven"
        );
        assert!(parse_reminder("напомни мне что-нибудь").is_none());
        assert_eq!(
            parse_reminder("напомни мне через 10 минут выключить плиту")
                .expect("напоминание")
                .0
                .as_secs(),
            600
        );
    }

    #[test]
    fn weather_commands_are_recognized() {
        assert!(is_weather_command("какая погода?"));
        assert!(is_weather_command("weather"));
        assert!(!is_weather_command("расскажи про погоду на Марсе"));
    }

    #[test]
    fn quality_and_tab_keys_round_trip() {
        for quality in [Quality::High, Quality::Balanced, Quality::Eco] {
            assert_eq!(Quality::from_key(quality.key()), Some(quality));
        }
        for tab in Tab::ALICE
            .iter()
            .chain(Tab::ACTIONS.iter())
            .chain(Tab::SETUP.iter())
        {
            assert_eq!(tab_from_key(&format!("{tab:?}")), Some(*tab));
        }
    }

    #[test]
    fn empty_file_query_asks_back_without_touching_the_disk() {
        assert_eq!(open_file_reply("  "), "Какой файл открыть?");
    }
}
