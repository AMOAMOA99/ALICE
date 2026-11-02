//! Локальный runtime llama.cpp и загрузка модели (Шаг 12.2).
//!
//! Runtime не входит в репозиторий: бинарники и GGUF-файлы лежат в каталоге
//! данных пользователя. Перед запуском модель обязана пройти проверку ресурсов
//! через [`ixi_resources::ResourceManager`] — «загрузить и посмотреть, хватит
//! ли памяти» запрещено.

use crate::catalog::ModelSpec;
use crate::error::{AiError, Result};
use crate::gguf::{self, GgufInfo};
use crate::kv_cache;
use crate::openai::OpenAiCompatProvider;
use crate::provider::AiProvider;
use ixi_platform::job::ModelJob;
use ixi_resources::{
    ComponentBudget, ComponentState, LaunchPlan, Lease, LeaseRequest, Precision, Priority,
    ResourceManager, SystemSnapshot, VramArbiter, SPEECH_OWNER_PREFIX,
};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Скрыть окно консоли у дочернего процесса.
///
/// Без `CREATE_NO_WINDOW` рядом с IXI вспыхивает чёрное окно: для
/// пользователя это выглядит как сбой, хотя модель работает штатно.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

/// Имя переменной с путём к `llama-server`.
pub const SERVER_ENV: &str = "IXI_LLAMA_SERVER";
/// Имя переменной с каталогом моделей.
pub const MODELS_ENV: &str = "IXI_MODEL_DIR";

/// Где лежат runtime и модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRuntime {
    server: PathBuf,
    models: PathBuf,
}

impl LocalRuntime {
    /// Найти runtime: переменные окружения, затем каталог данных пользователя.
    pub fn discover() -> Result<Self> {
        Self::discover_with(|name| std::env::var(name).ok(), default_root())
    }

    /// Поиск с явно переданными источниками (проверяемо без окружения).
    pub fn discover_with(
        lookup: impl Fn(&str) -> Option<String>,
        default_root: PathBuf,
    ) -> Result<Self> {
        let server = match lookup(SERVER_ENV).filter(|value| !value.trim().is_empty()) {
            Some(value) => PathBuf::from(value),
            None => find_server(&default_root).ok_or_else(|| {
                AiError::unavailable(
                    "локальный runtime llama.cpp",
                    format!(
                        "llama-server не найден (искали в {}; путь можно задать в {SERVER_ENV})",
                        default_root.display()
                    ),
                )
            })?,
        };
        if !server.is_file() {
            return Err(AiError::unavailable(
                "локальный runtime llama.cpp",
                format!("файл {} не найден", server.display()),
            ));
        }
        let models = lookup(MODELS_ENV)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_root.join("models"));
        Ok(Self { server, models })
    }

    /// Явные пути (для тестов и нестандартной установки).
    pub fn with_paths(server: impl Into<PathBuf>, models: impl Into<PathBuf>) -> Self {
        Self {
            server: server.into(),
            models: models.into(),
        }
    }

    /// Путь к `llama-server`.
    pub fn server(&self) -> &Path {
        &self.server
    }

    /// Каталог моделей.
    pub fn models(&self) -> &Path {
        &self.models
    }

    /// Путь к файлу модели.
    pub fn model_path(&self, spec: &ModelSpec) -> PathBuf {
        self.models.join(spec.file)
    }

    /// Установлена ли модель (файл есть и не пустой).
    pub fn is_installed(&self, spec: &ModelSpec) -> bool {
        std::fs::metadata(self.model_path(spec))
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false)
    }

    /// Что лежит в runtime: движок, модели и лишние файлы.
    ///
    /// Проверяются не только наличие, но и содержимое: файл, начинающийся
    /// не с сигнатуры GGUF, — это не модель (например, страница ошибки,
    /// сохранённая вместо файла). Существования файла мало: обрезанный или
    /// чужой файл считается «установленным» только пока его не открыли.
    ///
    /// Чего проверка не обещает: целостности по размеру. Точного размера
    /// файла каталог не знает (в нём оценки RAM/VRAM, а не размер GGUF), и
    /// выдавать оценку за размер значило бы ловить несуществующие дефекты.
    pub fn inventory(&self) -> Inventory {
        let models = crate::catalog::builtin_catalog()
            .iter()
            .map(|spec| {
                let path = self.model_path(spec);
                let metadata = std::fs::metadata(&path).ok();
                let present = metadata.as_ref().is_some_and(|meta| meta.is_file());
                let bytes = metadata.as_ref().map(|meta| meta.len()).unwrap_or(0);
                ModelFile {
                    id: spec.id,
                    file: spec.file,
                    present,
                    bytes,
                    magic_ok: if present { gguf_magic(&path) } else { None },
                }
            })
            .collect();
        Inventory {
            server: self.server.is_file(),
            models,
            orphans: self.orphans(),
        }
    }

    /// Файлы GGUF, которых каталог не знает: занимают место и ничего не дают.
    fn orphans(&self) -> Vec<OrphanFile> {
        let known: std::collections::BTreeSet<&str> = crate::catalog::builtin_catalog()
            .iter()
            .map(|spec| spec.file)
            .collect();
        let mut orphans = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.models) else {
            return orphans;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if known.contains(name.as_str()) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if !name.to_lowercase().ends_with(".gguf") {
                continue;
            }
            orphans.push(OrphanFile {
                file: name,
                bytes: meta.len(),
            });
        }
        orphans.sort_by(|a, b| a.file.cmp(&b.file));
        orphans
    }

    /// Требовать наличия модели или честно сообщить, чего не хватает.
    pub fn require_model(&self, spec: &ModelSpec) -> Result<PathBuf> {
        let path = self.model_path(spec);
        if self.is_installed(spec) {
            return Ok(path);
        }
        Err(AiError::unavailable(
            format!("модель '{}'", spec.id),
            format!(
                "файл {} не найден; положите GGUF в {} (лицензия {})",
                path.display(),
                self.models.display(),
                spec.license
            ),
        ))
    }
}

/// Состояние одного файла модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFile {
    /// Идентификатор из каталога.
    pub id: &'static str,
    /// Имя файла.
    pub file: &'static str,
    /// Есть ли файл на диске.
    pub present: bool,
    /// Размер в байтах.
    pub bytes: u64,
    /// Сигнатура GGUF совпала? `None` — файла нет или он не читается.
    pub magic_ok: Option<bool>,
}

/// Файл, которого нет в каталоге.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanFile {
    /// Имя файла.
    pub file: String,
    /// Размер в байтах.
    pub bytes: u64,
}

/// Инвентарь runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    /// `llama-server` найден.
    pub server: bool,
    /// Модели каталога.
    pub models: Vec<ModelFile>,
    /// Лишние файлы.
    pub orphans: Vec<OrphanFile>,
}

/// Сигнатура GGUF в начале файла.
///
/// `None` — прочитать не удалось или файл короче сигнатуры: «не знаю», а не
/// «повреждён». Утверждать повреждение по ошибке чтения нельзя.
fn gguf_magic(path: &Path) -> Option<bool> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).ok()?;
    Some(&magic == b"GGUF")
}

/// Имя держателя VRAM для языковой модели.
///
/// Журнал арбитра не знает, что такое модель, — он знает только имена
/// держателей. Префикс отделяет диалоговую модель от синтеза речи, чтобы
/// `system_state` мог показать «какая модель загружена», не угадывая по
/// размеру лизы.
pub fn llm_owner(model_id: &str) -> String {
    format!("llm:{model_id}")
}

/// Идентификатор языковой модели из имени держателя VRAM.
///
/// `None` — держатель не языковая модель (`tts:qwen3` и т. п.).
pub fn llm_model_id(owner: &str) -> Option<&str> {
    owner.strip_prefix("llm:").filter(|id| !id.is_empty())
}

/// Каталог данных по умолчанию.
///
/// Путь считает [`ixi_platform::data_dir`] — единственное место, где известно,
/// где лежат данные пользователя. Своя сборка пути здесь означала бы, что
/// переезд каталога придётся повторять здесь же.
pub fn default_root() -> PathBuf {
    ixi_platform::data_dir::data_dir().join("runtime")
}

/// Найти runtime: по приоритету бэкендов.
///
/// CUDA важнее Vulkan: на NVIDIA Vulkan-бэкенд llama.cpp медленнее в разы
/// (замерено 2026-10-25: prompt processing 9,7 tok/s на Vulkan против
/// 212 tok/s на CUDA для Qwen3.5-9B на RTX 3060). Поэтому `cuda` проверяется
/// первым, а `vulkan` остаётся запасным вариантом для машин без CUDA.
fn find_server(root: &Path) -> Option<PathBuf> {
    let candidates = [
        root.join("llama-server.exe"),
        root.join("cuda").join("llama-server.exe"),
        root.join("vulkan").join("llama-server.exe"),
        root.join("cpu").join("llama-server.exe"),
        root.join("bin").join("llama-server"),
        root.join("llama-server"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

/// Бюджет RAM и CPU для модели.
///
/// VRAM здесь **не запрашивается**: её учитывает [`ixi_resources::VramArbiter`],
/// у которого один журнал на процесс. Пока бюджет объявлял ещё и VRAM,
/// получалось два ответа на один вопрос — диспетчер ресурсов считал «свободно»
/// по драйверу (без учёта резерва под синтез речи), а `plan_offload` — с
/// резервом. Ответы расходились, и запуск мог быть одобрен одним и отклонён
/// другим. Теперь VRAM — у арбитра, RAM/диск/профиль — здесь.
pub fn budget_for(spec: &ModelSpec, snapshot: &SystemSnapshot) -> ComponentBudget {
    let fits_vram = snapshot
        .gpu
        .as_ref()
        .and_then(|gpu| gpu.vram_bytes)
        .is_some_and(|vram| spec.vram_bytes <= vram.saturating_sub(vram / 10));

    ComponentBudget {
        name: spec.id.to_string(),
        ram_bytes: if fits_vram {
            // На GPU модель живёт в VRAM; RAM нужна для runtime и буферов.
            spec.ram_bytes / 4
        } else {
            spec.ram_bytes
        },
        ram_precision: Precision::Approximate,
        vram_bytes: 0,
        vram_precision: Precision::Approximate,
        cpu_share_pct: if fits_vram { 25 } else { 75 },
        cold_start: Duration::from_secs(30),
        response_time: Duration::from_secs(2),
        unloadable: true,
        recoverable: true,
        holds_state: false,
        executing_critical: false,
    }
}

/// Помещается ли модель в VRAM (с запасом 10%).
pub fn fits_vram(spec: &ModelSpec, snapshot: &SystemSnapshot) -> bool {
    snapshot
        .gpu
        .as_ref()
        .and_then(|gpu| gpu.vram_bytes)
        .is_some_and(|vram| spec.vram_bytes <= vram.saturating_sub(vram / 10))
}

/// Сколько VRAM держать под синтез речи, когда его ещё нет в памяти.
///
/// Значение берётся из бюджета компонента (`ComponentBudget::tts`) — там же,
/// откуда его берёт лиза синтеза (`MeteredSpeech`). Одна цифра на оба места:
/// пока резерв и лиза считались по-разному, «свободно для модели» и «занято
/// синтезом» описывали разные миры.
///
/// Зачем резерв вообще нужен, если у синтеза есть лиза: лиза появляется только
/// при первой загрузке TTS, а `-ngl` выбирается раньше — до того, как модель
/// попадёт в память. Резерв оставляет место, чтобы голос мог загрузиться
/// позже; лиза удерживает его, когда он уже загружен.
///
/// Вычитается не всегда: если лиза синтеза уже есть, резерв учтён в ней, и
/// повторный вычет уменьшил бы бюджет вдвое (см. [`vram_budget`]).
///
/// Настраивается `IXI_TTS_VRAM_GB`.
///
/// Ноль и отрицательные значения игнорируются: «выключить голос» — это не
/// настройка памяти, а отсутствие TTS, и молча превращать резерв в ноль
/// значило бы разрешить LLM занять всю карту.
pub fn tts_vram_reserve() -> u64 {
    std::env::var("IXI_TTS_VRAM_GB")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| *value > 0.0)
        .map(|value| (value * 1024.0 * 1024.0 * 1024.0) as u64)
        .unwrap_or_else(|| ComponentBudget::tts().vram_bytes)
}

/// Решение о размещении модели по слоям между GPU и CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffloadPlan {
    /// Сколько слоёв выгрузить на GPU (`0` — целиком на CPU).
    pub gpu_layers: u32,
    /// Всего слоёв в модели.
    pub total_layers: u32,
    /// Свободная VRAM под модель, байт.
    pub vram_budget: u64,
}

impl OffloadPlan {
    /// Модель целиком на GPU.
    pub fn fully_on_gpu(total_layers: u32, vram_budget: u64) -> Self {
        Self {
            gpu_layers: total_layers,
            total_layers,
            vram_budget,
        }
    }

    /// Модель целиком на CPU (GPU не хватает даже на часть).
    pub fn fully_on_cpu(total_layers: u32, vram_budget: u64) -> Self {
        Self {
            gpu_layers: 0,
            total_layers,
            vram_budget,
        }
    }

    /// Человекочитаемое объяснение.
    pub fn explain(&self) -> String {
        if self.total_layers == 0 {
            // Число слоёв неизвестно (метаданные GGUF не прочитались).
            // `gpu_layers` при этом равен нулю: модель фактически пойдёт
            // целиком на CPU, и говорить «на GPU» было бы враньём.
            if self.gpu_layers == 0 {
                return format!(
                    "число слоёв неизвестно — модель целиком на CPU (бюджет VRAM {:.1} ГиБ)",
                    self.vram_budget as f64 / 1024.0 / 1024.0 / 1024.0
                );
            }
            return "число слоёв неизвестно — размещение на GPU по общей оценке".to_string();
        }
        if self.gpu_layers >= self.total_layers {
            return format!(
                "{} слоёв на GPU целиком (бюджет VRAM {:.1} ГиБ)",
                self.total_layers,
                self.vram_budget as f64 / 1024.0 / 1024.0 / 1024.0
            );
        }
        if self.gpu_layers == 0 {
            return format!(
                "VRAM не хватает ни на один слой — {} слоёв на CPU",
                self.total_layers
            );
        }
        format!(
            "{} из {} слоёв на GPU, остальные на CPU (бюджет VRAM {:.1} ГиБ)",
            self.gpu_layers,
            self.total_layers,
            self.vram_budget as f64 / 1024.0 / 1024.0 / 1024.0
        )
    }
}

/// Рассчитать размещение модели по слоям.
///
/// `budget` — сколько VRAM можно занять под модель. Считает его не драйвер,
/// а арбитр: [`vram_budget`] — иначе резерв под синтез речи вычитался бы
/// дважды (драйвер уже видит загруженную модель голоса, и резерв вычитался
/// поверх этого, уменьшая бюджет вдвое).
///
/// На каждый слой приходится примерно `1 / (число слоёв + 1)` от потребления
/// модели: последний слой — это вход и выход модели, они заметно тяжелее
/// среднего.
pub fn plan_offload(spec: &ModelSpec, info: Option<&GgufInfo>, budget: u64) -> OffloadPlan {
    let total_layers = info.map(|info| info.block_count).unwrap_or(0);
    if budget == 0 {
        // Видеокарты нет (или она занята целиком): модель идёт на CPU.
        return OffloadPlan::fully_on_cpu(total_layers, 0);
    }

    if total_layers == 0 {
        // Число слоёв неизвестно (метаданные GGUF не прочитались): решаем по
        // суммарной оценке потребления. Если модель помещается — отдаём ей
        // всю видеокарту. `gpu_layers = 0` означал бы «модель на CPU», то
        // есть медленный запуск в разы: llama.cpp сам разберётся, сколько
        // слоёв уместить, и снимет с GPU лишнее сам.
        return if spec.vram_bytes <= budget {
            OffloadPlan::fully_on_gpu(ALL_LAYERS, budget)
        } else {
            OffloadPlan::fully_on_cpu(0, budget)
        };
    }

    // Потолок: влезает ли модель целиком.
    if spec.vram_bytes <= budget {
        return OffloadPlan::fully_on_gpu(total_layers, budget);
    }

    // Частичное размещение: на каждый слой — доля от полного потребления.
    // Последний слой (вход/выход) тяжелее — закладываем его отдельно.
    let per_layer = spec.vram_bytes / (total_layers as u64 + 1);
    if per_layer == 0 {
        return OffloadPlan::fully_on_cpu(total_layers, budget);
    }
    let affordable = budget / per_layer;
    let gpu_layers = affordable.min(total_layers as u64) as u32;

    // Даже частичное размещение бесполезно, если в VRAM не влезает ничего
    // осмысленного: при менее чем четверти слоёв на GPU скорость падает
    // сильнее, чем просто оставить модель на CPU с быстрым декодером.
    if gpu_layers * 4 < total_layers {
        return OffloadPlan::fully_on_cpu(total_layers, budget);
    }
    OffloadPlan {
        gpu_layers,
        total_layers,
        vram_budget: budget,
    }
}

/// Сколько VRAM можно занять под модель.
///
/// Единая точка правды — журнал VRAM. Ключевое свойство: **вклад синтеза
/// речи учитывается ровно один раз**, поэтому бюджет не зависит от того,
/// резидентна ли модель голоса прямо сейчас.
///
/// * синтез уже держит лизу — его память уже стоит в VRAM, и снимок драйвера
///   её видит; дополнительный резерв не вычитается;
/// * лизы нет (модель голоса ещё не грузилась или была вытеснена) — резерв
///   вычитается, иначе под синтез просто не останется места.
///
/// `driver_used` — занятая VRAM по свежему снимку драйвера, включая наши
/// собственные резидентные модели. Арбитр сам разберёт, что из этого уже
/// учтено в лизах.
pub fn vram_budget(arbiter: &VramArbiter, driver_used: u64) -> u64 {
    let speech_held = arbiter.reserved_by_prefix(SPEECH_OWNER_PREFIX);
    let reserve = tts_vram_reserve().saturating_sub(speech_held);
    arbiter.available_for(driver_used).saturating_sub(reserve)
}

/// Сколько VRAM модель займёт при данном размещении по слоям.
///
/// Паспортный `spec.vram_bytes` — это «модель целиком на GPU». При частичной
/// выгрузке занимается только доля: на каждый слой приходится
/// `1 / (число слоёв + 1)` от полного потребления (последний слой тяжелее —
/// это вход и выход модели). Занижать нельзя: заниженная лиза пропустит
/// вторую модель в уже занятую память.
pub fn vram_for(spec: &ModelSpec, offload: &OffloadPlan) -> u64 {
    if offload.gpu_layers == 0 {
        return 0;
    }
    if offload.total_layers == 0 || offload.gpu_layers >= offload.total_layers {
        // Число слоёв неизвестно (`-ngl 999`) или модель целиком на GPU:
        // считаем по паспорту.
        return spec.vram_bytes;
    }
    let per_layer = spec.vram_bytes / (offload.total_layers as u64 + 1);
    per_layer * offload.gpu_layers as u64
}

/// Метаданные модели: архитектура, число слоёв, словарь.
///
/// Файл не читается целиком — только заголовок, поэтому проверка занимает
/// миллисекунды даже для 5-гигабайтной модели.
fn read_model_info(path: &Path) -> Option<GgufInfo> {
    gguf::read_gguf_info(path).ok()
}

/// Завершить `llama-server`, оставшиеся от прошлых запусков.
///
/// Убиваем только те процессы, чей родитель уже мёртв: живой родитель - это
/// работающая IXI (или идущий тест), и её сервер трогать нельзя. Возвращает
/// число завершённых процессов.
pub fn stop_stale_servers(runtime: &LocalRuntime) -> usize {
    let server = runtime.server();
    if !server.is_file() {
        return 0;
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut killed = 0;
    for process in system.processes().values() {
        let Some(exe) = process.exe() else {
            continue;
        };
        if exe != server {
            continue;
        }
        let orphan = process
            .parent()
            .map(|parent| system.process(parent).is_none())
            .unwrap_or(false);
        if orphan && process.kill() {
            killed += 1;
        }
    }
    killed
}

/// Убить процесс по идентификатору — для хука вытеснения.
///
/// Хук вытеснения получает только `Fn()`: он вызывается из чужого потока,
/// когда наша модель уже лишилась записи в журнале VRAM. Взять `&mut Child`
/// оттуда нельзя, поэтому процесс ищется по pid. Идентификатор может быть
/// переиспользован ОС, но окно между смертью сервера и переиспользованием
/// настолько мало, что проверять «тот ли это процесс» дороже, чем риск:
/// убийство чужого процесса по переиспользованному pid всё равно произойдёт
/// не в этом окне, а через минуты.
fn kill_by_pid(pid: u32) -> bool {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system
        .process(pid)
        .map(|process| process.kill())
        .unwrap_or(false)
}

/// Запущенный `llama-server`.
pub struct LlamaServer {
    child: Child,
    port: u16,
    provider: OpenAiCompatProvider,
    model: String,
    /// Имя держателя в журнале VRAM.
    vram_owner: String,
    /// Журнал VRAM, в котором записана эта модель.
    arbiter: &'static VramArbiter,
    /// Лиза VRAM: живёт, пока живёт сервер, и освобождается в `stop()`.
    ///
    /// Раньше здесь была только проверка «поместится ли» до запуска. Проверка
    /// ничего не резервировала: два запуска подряд видели одно и то же
    /// «свободно» и оба были согласны. Лиза — это запись, а не вопрос.
    lease: Option<Lease<'static>>,
    /// Идентификатор процесса для хука вытеснения.
    ///
    /// Хук регистрируется **до** запуска процесса (лиза берётся раньше, чем
    /// мы вообще знаем pid), поэтому pid передаётся через общую ячейку. Ноль
    /// означает «процесса ещё нет»: вытеснение в этот момент уже сняло запись
    /// из журнала, и запуск будет отменён проверкой после `spawn`.
    pid: Arc<AtomicU32>,
    /// Задание, которое завершит сервер вместе с процессом IXI.
    _job: Option<ModelJob>,
}

impl LlamaServer {
    /// Проверить ресурсы и запустить сервер с моделью.
    ///
    /// `arbiter` — журнал VRAM процесса (обычно
    /// [`ixi_resources::arbiter::shared`]): в нём эта модель и учитывается.
    /// Ссылка `'static` не случайна: журнал обязан жить дольше держателей,
    /// иначе лиза пережила бы свой счётчик.
    pub fn start(
        runtime: &LocalRuntime,
        spec: &ModelSpec,
        snapshot: &SystemSnapshot,
        manager: &ResourceManager,
        arbiter: &'static VramArbiter,
        startup_timeout: Duration,
    ) -> Result<Self> {
        let model_path = runtime.require_model(spec)?;

        // Предварительная проверка: RAM, профиль и диск. VRAM проверяет
        // арбитр ниже — у него одного журнал занятой памяти.
        let budget = budget_for(spec, snapshot);
        match manager.decide_launch(&budget, snapshot, &[]) {
            LaunchPlan::Approved { .. } => {}
            LaunchPlan::Denied { reason } => {
                return Err(AiError::unavailable(
                    format!("загрузка модели '{}'", spec.id),
                    format!("диспетчер ресурсов отклонил запуск: {reason}"),
                ));
            }
        }

        let port = free_port()?;
        let context = context_limit(spec);
        let threads = optimal_threads(snapshot.logical_cpus);
        let large = spec.parameters_b >= LARGE_MODEL_THRESHOLD_B;

        // Метаданные модели: число слоёв (для `-ngl`) и словарь (для draft).
        let model_info = read_model_info(&model_path);

        // План KV-кэша: тип квантования, флаги llama.cpp и оценка памяти.
        // Тип задаётся политикой (`kv_cache`), а не зашит в код: по умолчанию
        // q8_0 для крупных моделей, а q4_0 — только по явному указанию
        // IXI_LLM_KV_CACHE, потому что он экономит VRAM ценой качества.
        let kv_override = std::env::var(kv_cache::KV_CACHE_ENV).ok();
        let kv_plan = kv_cache::plan(
            spec.parameters_b,
            model_info.as_ref().and_then(|info| info.kv_geometry),
            context,
            kv_override.as_deref(),
        )
        .map_err(|reason| {
            AiError::unavailable(
                format!("KV-кэш модели '{}'", spec.id),
                format!("выбор типа квантования не удался: {reason}"),
            )
        })?;

        // Размещение по слоям: сколько VRAM реально свободно сейчас.
        //
        // Бюджет считает арбитр, а не драйвер: драйвер уже видит загруженную
        // модель синтеза речи, и если вычесть резерв поверх этого, он
        // посчитается дважды — 9B уезжала на CPU там, где помещалась целиком.
        let driver_used = snapshot
            .gpu
            .as_ref()
            .and_then(|gpu| gpu.used_vram_bytes)
            .unwrap_or(0);
        let offload = plan_offload(spec, model_info.as_ref(), vram_budget(arbiter, driver_used));
        let use_gpu = offload.gpu_layers > 0;

        // Лиза VRAM: сколько памяти модель займёт после загрузки. Считается по
        // тому же `offload`, а не по паспортному `vram_bytes` — при частичной
        // выгрузке модель занимает только долю.
        let vram_owner = llm_owner(spec.id);
        let vram_bytes = vram_for(spec, &offload);
        // Вытеснение обязано остановить процесс: журнал отдаёт память сразу,
        // и модель, продолжающая работать, заняла бы память, которой у неё
        // уже нет. Пока `pid` пуст, убивать нечего — это окно между выдачей
        // лизы и `spawn` закрывается проверкой ниже.
        let pid = Arc::new(AtomicU32::new(0));
        let hook_pid = Arc::clone(&pid);
        let lease = match arbiter.acquire(
            &LeaseRequest::new(vram_owner.clone(), Priority::Interactive, vram_bytes).on_evict(
                move || {
                    let pid = hook_pid.load(Ordering::SeqCst);
                    if pid != 0 {
                        kill_by_pid(pid);
                    }
                },
            ),
        ) {
            Ok(lease) => lease,
            Err(denied) => {
                return Err(AiError::unavailable(
                    format!("загрузка модели '{}'", spec.id),
                    format!("нет VRAM: {}", denied.reason),
                ));
            }
        };

        let mut command = Command::new(runtime.server());
        hide_console(&mut command);
        // Модель получает только системные переменные: токен GitHub и ключи
        // провайдеров остаются у IXI. llama-server не нужен ни один секрет.
        ixi_platform::env::apply(&mut command);
        command
            .arg("-m")
            .arg(&model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-c")
            .arg(context.to_string())
            .arg("-ngl")
            .arg(offload.gpu_layers.to_string())
            .arg("-np")
            .arg("1")
            .arg("-t")
            .arg(threads.to_string())
            .arg("-tb")
            .arg(threads.to_string())
            .arg("--jinja")
            // llama-server's auto reasoning extraction can put every Qwen3
            // generated token in hidden reasoning_content. User-facing local
            // answers must therefore run with reasoning explicitly off.
            .args(local_reasoning_args());

        // Flash Attention: радикально снижает VRAM для KV-кэша больших моделей
        // и ускоряет prompt processing.
        //
        // Включается при двух условиях: крупная модель (ради памяти) либо
        // квантованный KV-кэш (без него llama.cpp вообще не создаст
        // контекст: «quantized V cache requires flash_attn to be enabled»).
        if spec.parameters_b >= 4.0 || kv_plan.requires_flash_attention {
            command.arg("--flash-attn").arg("on");
        }

        // KV-кэш: тип выбирается по политике (`kv_cache`), а не жёстко
        // зашит в код. По умолчанию q8_0 для крупных моделей, f16 для
        // мелких; q4_0 — только по явному указанию IXI_LLM_KV_CACHE.
        //
        // Флаги именно `--cache-type-k` / `--cache-type-v`: общего флага
        // `--kv-cache-dtype` в llama.cpp не существует, и сервер с ним
        // не стартует.
        for (flag, value) in kv_plan.args() {
            command.arg(flag).arg(value);
        }

        // mlock: не давать ОС выгружать веса модели на диск (важно для 8B+).
        if !use_gpu && large {
            command.arg("--mlock");
        }

        // Speculative decoding: маленькая модель (draft) генерирует токены-кандидаты,
        // большая проверяет пачками.
        //
        // Включается только если это явно разрешено: замер 2026-10-25 на RTX 3060
        // показал, что для связки Qwen3.5-9B + Qwen3.5-4B выигрыша нет
        // (39,4 tok/s без draft против 38,5-40,3 с draft — разброс в пределах
        // шума), при этом draft отнимает 170-340 МБ VRAM. Причина: у обеих
        // моделей 32 слоя, то есть draft вдвое, а не втрое дешевле, и его
        // собственная генерация съедает всю экономию от проверки пачкой.
        // Флаг `IXI_LLM_SPEC_DRAFT=1` оставляет возможность включить вручную.
        if std::env::var("IXI_LLM_SPEC_DRAFT")
            .ok()
            .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        {
            if let Some(draft) = draft_model_for(spec, runtime, model_info.as_ref()) {
                command
                    .arg("-md")
                    .arg(&draft)
                    .arg("--spec-draft-n-max")
                    .arg("5")
                    .arg("-ngld")
                    .arg(if use_gpu { "99" } else { "0" });
            }
        }

        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = command.spawn().map_err(|error| {
            AiError::unavailable(
                "запуск llama-server",
                format!("{}: {error}", runtime.server().display()),
            )
        })?;

        let provider = match OpenAiCompatProvider::with_options(
            format!("http://127.0.0.1:{port}/v1"),
            spec.id,
            None,
            Duration::from_secs(120),
            context,
        ) {
            Ok(provider) => provider.with_id(format!("local:{}", spec.id)),
            Err(error) => {
                // Процесс уже запущен: не оставляем осиротевший runtime.
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };

        let mut server = Self {
            child,
            port,
            provider,
            model: spec.id.to_string(),
            vram_owner,
            arbiter,
            lease: Some(lease),
            pid,
            _job: None,
        };
        // pid нужен хуку вытеснения: до этого момента убивать было нечего.
        server.pid.store(server.child.id(), Ordering::SeqCst);
        // Лизу могли вытеснить, пока мы запускали процесс: тогда память уже
        // отдана, и загружаться нельзя. Проверка стоит до ожидания готовности,
        // чтобы не тратить секунды на модель, которую сейчас же придётся гасить.
        if server.is_evicted() {
            server.stop();
            return Err(AiError::unavailable(
                format!("загрузка модели '{}'", spec.id),
                "лизу VRAM вытеснили во время запуска: модель остановлена".to_string(),
            ));
        }
        // Ставим сервер в задание до ожидания готовности: если IXI закроют,
        // ожидающий процесс тоже умрёт.
        server._job = ModelJob::attach(&server.child);
        server.wait_ready(startup_timeout)?;
        // Модель ответила на `/health` — теперь она действительно держит VRAM.
        if let Some(lease) = &server.lease {
            lease.mark_loaded();
        }
        Ok(server)
    }

    fn wait_ready(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(AiError::unavailable(
                    format!("runtime модели '{}'", self.model),
                    format!("llama-server завершился с кодом {status}"),
                ));
            }
            if let Ok(availability) = self.provider.probe() {
                if availability.is_ready() {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                self.stop();
                return Err(AiError::Timeout {
                    what: format!("загрузка модели '{}'", self.model),
                    after: timeout,
                });
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Порт сервера.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Провайдер, смотрящий на этот сервер.
    pub fn provider(&self) -> &OpenAiCompatProvider {
        &self.provider
    }

    /// Идентификатор модели.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Остановить сервер (идемпотентно).
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // pid обнуляется до снятия лизы: хук вытеснения не должен искать
        // процесс, которого уже нет (и не должен попасть в переиспользованный
        // идентификатор).
        self.pid.store(0, Ordering::SeqCst);
        // VRAM возвращается в журнал только после того, как процесс умер:
        // иначе следующая загрузка увидит память занятой мёртвым сервером.
        self.lease = None;
    }

    /// Состояние модели в журнале VRAM: Cold / Warming / Loaded.
    ///
    /// `Warming` — лиза выдана, но `/health` ещё не ответил; `Loaded` — модель
    /// отвечает; `Cold` — сервера нет. Это то, что видит `system_state`.
    pub fn vram_state(&self) -> ComponentState {
        self.arbiter.state(&self.vram_owner)
    }

    /// Лизу вытеснили: журнал отдал эту память более важному компоненту.
    ///
    /// Вытеснение останавливает процесс через хук, поэтому эта проверка —
    /// не основной механизм, а страховка: она нужна между выдачей лизы и
    /// `spawn` (когда pid ещё нет) и на случай, если хук не смог убить
    /// процесс. Переиспользовать вытесненную модель нельзя.
    pub fn is_evicted(&self) -> bool {
        self.lease.is_some() && self.arbiter.state(&self.vram_owner) == ComponentState::Cold
    }

    /// Модель обслуживает запрос: пользователь ждёт ответа.
    ///
    /// Пока флаг стоит, вытеснить модель может только компонент более
    /// высокого приоритета — то есть никто: `Interactive` выше всех. Это не
    /// «запрет навсегда», а честное «сейчас я нужна».
    pub fn mark_serving(&self) {
        if let Some(lease) = &self.lease {
            lease.set_priority(Priority::Interactive);
        }
    }

    /// Запрос завершён: модель остаётся резидентной, но уступает активному.
    ///
    /// Без этого шага загруженная модель навсегда остаётся «интерактивной»:
    /// голос не может получить память обратно, хотя диалог давно закончился,
    /// а простаивающая 9B держит карту целиком.
    pub fn mark_idle(&self) {
        if let Some(lease) = &self.lease {
            lease.set_priority(Priority::Background);
        }
    }

    /// Сколько VRAM записано за этой моделью, байт.
    pub fn vram_bytes(&self) -> u64 {
        self.lease.as_ref().map(Lease::vram_bytes).unwrap_or(0)
    }

    /// Сервер жив: процесс не завершился и HTTP-порт отвечает.
    ///
    /// Нужен резидентному режиму: повторный запрос не должен поднимать модель
    /// заново, но и обращаться к умершему процессу нельзя.
    pub fn is_alive(&mut self) -> bool {
        if let Ok(Some(_)) = self.child.try_wait() {
            return false;
        }
        self.provider
            .probe()
            .map(|availability| availability.is_ready())
            .unwrap_or(false)
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Значение `-ngl`, означающее «выгрузить все слои на GPU».
///
/// Именно это передаёт llama.cpp, когда число слоёв неизвестно, но модель
/// по оценке помещается в VRAM: сервер сам решит, сколько слоёв уместить.
const ALL_LAYERS: u32 = 999;

/// Потолок контекста по умолчанию: 8192 токена.
///
/// Агентский запрос — это системная инструкция, реплика пользователя и ответы
/// инструментов; 32k контекста не нужны, а KV-кэш такого размера занимает
/// несколько гигабайт VRAM. Без этого потолка резидентная LLM не оставляет
/// места локальному TTS, и голосовой диалог физически невозможен на 12 ГБ.
const DEFAULT_CONTEXT_CAP: usize = 8192;

/// Потолок контекста для моделей от 8 млрд параметров.
///
/// KV-кэш растёт линейно по числу слоёв: у 8B/9B при 8k он занимает ~1,2 ГБ
/// в f16 и ~0,6 ГБ в q8_0 (крупные модели квантуются автоматически).
///
/// Раньше здесь стояло 4096: «диалоговому агенту хватает 4k». С универсальным
/// набором инструментов (21 схема: зрение, мышь, клавиатура, сеть, файлы) это
/// перестало быть правдой — живой прогон 2026-11-01 на 9B дал «требуется
/// ~2347 токенов при лимите 525». Промпт и схемы весят больше, чем экономит
/// половина KV-кэша, поэтому потолок тот же, что у малых моделей: 8192.
/// Это совпадает с измеренным потолком 27B (16384 не помещается).
const LARGE_MODEL_CONTEXT_CAP: usize = 8192;

/// Порог «большой» модели, для которого меняются параметры запуска.
///
/// Единственный источник истины — [`kv_cache::QUANTIZED_THRESHOLD_B`]: и
/// потолок контекста, и `--mlock`, и квантование KV-кэша включаются для
/// одних и тех же моделей. Два разных порога разъехались бы молча.
const LARGE_MODEL_THRESHOLD_B: f32 = kv_cache::QUANTIZED_THRESHOLD_B;

/// Не отдавать completion целиком в скрытый reasoning channel llama.cpp.
fn local_reasoning_args() -> [&'static str; 2] {
    ["--reasoning", "off"]
}

/// Контекст модели с учётом потолка (`IXI_LLM_CONTEXT` переопределяет).
fn context_limit(spec: &ModelSpec) -> usize {
    let cap = std::env::var("IXI_LLM_CONTEXT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 2048)
        .unwrap_or(if spec.parameters_b >= LARGE_MODEL_THRESHOLD_B {
            LARGE_MODEL_CONTEXT_CAP
        } else {
            DEFAULT_CONTEXT_CAP
        });
    spec.context.min(cap)
}

/// Оптимальное число CPU-потоков для prompt processing и генерации.
///
/// Лишние потоки конкурируют за память и ухудшают скорость, а слишком
/// немного — недогружают CPU. Ориентир: половина логических ядер (минимум 2,
/// максимум 8) — устойчивая скорость и без fought-ов с планировщиком.
fn optimal_threads(logical_cpus: usize) -> usize {
    let half = logical_cpus / 2;
    half.clamp(2, 8)
}

/// Draft-модель для speculative decoding.
///
/// Работает только внутри одного семейства (общий словарь и токенизатор):
/// Qwen3.5-4B → Qwen3.5-9B. Совпадение словарей
/// проверяется по самим файлам GGUF, а не по имени модели: у Qwen3 и Qwen3.5
/// словари разные, и llama.cpp просто не построит draft-дерево.
fn draft_model_for(
    spec: &ModelSpec,
    runtime: &LocalRuntime,
    model_info: Option<&GgufInfo>,
) -> Option<PathBuf> {
    let draft_id = match spec.id {
        "qwen3.5-9b-abliterated-q4" => "qwen3.5-4b-abliterated-q4",
        _ => return None,
    };
    let draft = crate::catalog::find(draft_id)?;
    let path = runtime.model_path(&draft);
    if !path.is_file() {
        return None;
    }
    // Проверка словаря по метаданным GGUF. Если метаданные основной модели
    // неизвестны — draft отключается: лучше без ускорения, чем сломанный
    // сервер (llama.cpp не сможет построить draft-дерево).
    match (model_info, read_model_info(&path)) {
        (Some(primary), Some(draft_info)) => {
            if !primary.shares_vocabulary(&draft_info) {
                return None;
            }
        }
        _ => return None,
    }
    Some(path)
}

fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|error| AiError::Io(format!("свободный порт: {error}")))?;
    let port = listener
        .local_addr()
        .map_err(|error| AiError::Io(format!("адрес порта: {error}")))?
        .port();
    drop(listener);
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find;
    use ixi_resources::{GpuInfo, Profile, SystemSnapshot};

    fn snapshot(vram: Option<u64>, ram: u64) -> SystemSnapshot {
        SystemSnapshot {
            os: "windows".into(),
            arch: "x86_64".into(),
            logical_cpus: 12,
            total_ram_bytes: ram * 2,
            available_ram_bytes: ram,
            disk_total_bytes: 0,
            disk_available_bytes: 0,
            gpu: vram.map(|vram_bytes| GpuInfo {
                name: "GPU".into(),
                vram_bytes: Some(vram_bytes),
                used_vram_bytes: None,
                utilization_pct: None,
            }),
            captured_at_millis: 0,
        }
    }

    /// Имя держателя и разбор имени — обратные операции.
    ///
    /// `system_state` узнаёт модель по префиксу; если бы формат был только в
    /// `system_state`, он разошёлся бы с тем, что пишет `llama-server`.
    #[test]
    fn llm_owner_round_trips_through_the_journal_name() {
        let owner = llm_owner("qwen3-4b-abliterated-q4");
        assert_eq!(owner, "llm:qwen3-4b-abliterated-q4");
        assert_eq!(
            llm_model_id(&owner),
            Some("qwen3-4b-abliterated-q4"),
            "модель должна читаться из имени держателя"
        );
        assert_eq!(llm_model_id("tts:qwen3"), None);
        assert_eq!(llm_model_id("llm:"), None, "пустое имя — не модель");
    }

    #[test]
    fn discovery_prefers_explicit_paths_and_rejects_missing_files() {
        let root = std::env::temp_dir();
        let error = LocalRuntime::discover_with(
            |name| match name {
                SERVER_ENV => Some("C:/does/not/exist/llama-server.exe".into()),
                _ => None,
            },
            root,
        )
        .expect_err("нет файла");
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error.to_string().contains("не найден"));
    }

    #[test]
    fn discovery_finds_server_in_known_layouts() {
        let root = tempfile::tempdir().expect("каталог");
        let vulkan = root.path().join("vulkan");
        std::fs::create_dir_all(&vulkan).expect("каталог");
        let server = vulkan.join("llama-server.exe");
        std::fs::write(&server, b"binary").expect("файл");

        let runtime =
            LocalRuntime::discover_with(|_| None, root.path().to_path_buf()).expect("обнаружение");
        assert_eq!(runtime.server(), server.as_path());
        assert_eq!(runtime.models(), root.path().join("models"));
    }

    #[test]
    fn model_installation_is_checked_before_launch() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        let spec = find("qwen2.5-1.5b-abliterated-q4").expect("модель");
        assert!(!runtime.is_installed(&spec));
        let error = runtime.require_model(&spec).expect_err("нет модели");
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error.to_string().contains("Apache-2.0"));

        std::fs::create_dir_all(runtime.models()).expect("каталог");
        std::fs::write(runtime.model_path(&spec), b"gguf").expect("файл");
        assert!(runtime.is_installed(&spec));
        assert_eq!(
            runtime.require_model(&spec).expect("модель"),
            runtime.model_path(&spec)
        );
    }

    /// RAM, профиль и диск проверяет диспетчер ресурсов — до всякого запуска.
    #[test]
    fn resource_check_blocks_loading_a_model_without_enough_ram() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen2.5-7b-abliterated-q4").expect("модель");
        std::fs::write(runtime.model_path(&spec), b"gguf").expect("файл");
        std::fs::write(runtime.server(), b"binary").expect("сервер");

        // 512 МБ VRAM и 1 ГБ RAM: 7B не влезает никуда.
        let snapshot = snapshot(Some(512 * 1024 * 1024), 1024 * 1024 * 1024);
        let manager = ResourceManager::with_profile(Profile::Eco);
        let error = match LlamaServer::start(
            &runtime,
            &spec,
            &snapshot,
            &manager,
            Box::leak(Box::new(VramArbiter::new(512 * 1024 * 1024))),
            Duration::from_secs(1),
        ) {
            Ok(_) => panic!("модель не должна была запуститься"),
            Err(error) => error,
        };
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error.to_string().contains("диспетчер ресурсов"), "{error}");
    }

    /// VRAM — не «помещается ли», а «свободна ли сейчас»: занятую память
    /// видит только журнал, а не снимок драйвера.
    ///
    /// Синтез речи уже держит 8 ГиБ и невытесняем: идёт озвучивание, и
    /// выгружать модель посреди фразы нельзя. Модель получает только то, что
    /// осталось, — раньше план считался по драйверу, где этой памяти ещё не
    /// было, и модель просила больше, чем есть.
    #[test]
    fn the_plan_respects_the_memory_held_by_another_holder() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen2.5-7b-abliterated-q4").expect("модель");
        std::fs::write(runtime.model_path(&spec), b"gguf").expect("файл");
        std::fs::write(runtime.server(), b"binary").expect("сервер");

        let snapshot = snapshot(Some(12 * 1024 * 1024 * 1024), 32 * 1024 * 1024 * 1024);
        let manager = ResourceManager::with_profile(Profile::Performance);
        let arbiter: &'static VramArbiter =
            Box::leak(Box::new(VramArbiter::new(12 * 1024 * 1024 * 1024)));
        // Синтез речи уже держит 8 ГиБ и невытесняем: идёт озвучивание, и
        // выгружать модель посреди фразы нельзя. Модели остаётся 4 ГиБ из 12.
        let _speech = arbiter
            .acquire(
                &LeaseRequest::new("tts:qwen3", Priority::Voice, 8 * 1024 * 1024 * 1024)
                    .not_evictable(),
            )
            .expect("VRAM достаточно");

        // Бюджет считается по журналу: 12 ГиБ минус 8 ГиБ синтеза.
        let budget = vram_budget(arbiter, 0);
        assert_eq!(budget, 4 * 1024 * 1024 * 1024, "бюджет: карта минус синтез");

        // Модель целиком не влезает — часть слоёв уходит на CPU, но лиза
        // остаётся в тех же 4 ГиБ, что и в журнале.
        let plan = plan_offload(&spec, Some(&info_with_layers(32)), budget);
        assert!(plan.gpu_layers < 32, "модель не должна целиком занять GPU");
        assert!(
            vram_for(&spec, &plan) <= 4 * 1024 * 1024 * 1024,
            "модель не должна просить больше, чем свободно: {}",
            vram_for(&spec, &plan)
        );

        // Запуск не отклоняется: модель размещается частично, а не запрещается.
        let error = match LlamaServer::start(
            &runtime,
            &spec,
            &snapshot,
            &manager,
            arbiter,
            Duration::from_secs(1),
        ) {
            Ok(_) => panic!("файл не является исполняемым"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("запуск llama-server"), "{error}");
    }

    /// Когда VRAM свободна, лиза выдаётся и запуск идёт дальше — до `spawn`.
    #[test]
    fn a_free_arbiter_lets_the_launch_reach_the_spawn() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen2.5-7b-abliterated-q4").expect("модель");
        std::fs::write(runtime.model_path(&spec), b"gguf").expect("файл");
        std::fs::write(runtime.server(), b"binary").expect("сервер");

        let snapshot = snapshot(Some(12 * 1024 * 1024 * 1024), 32 * 1024 * 1024 * 1024);
        let manager = ResourceManager::with_profile(Profile::Performance);
        let arbiter: &'static VramArbiter =
            Box::leak(Box::new(VramArbiter::new(12 * 1024 * 1024 * 1024)));

        let error = match LlamaServer::start(
            &runtime,
            &spec,
            &snapshot,
            &manager,
            arbiter,
            Duration::from_secs(1),
        ) {
            Ok(_) => panic!("файл не является исполняемым"),
            Err(error) => error,
        };
        // Дошли до запуска процесса: гейты ресурсов пройдены.
        assert!(error.to_string().contains("запуск llama-server"), "{error}");
        // Неудачный запуск не оставляет за собой занятую VRAM.
        assert_eq!(
            arbiter.reserved(),
            0,
            "лиза должна освободиться вместе с ошибкой"
        );
    }

    /// Лиза VRAM — запись, а не вопрос: вторая модель видит первую.
    #[test]
    fn a_second_model_does_not_see_the_first_ones_vram_as_free() {
        let arbiter = VramArbiter::new(12 * 1024 * 1024 * 1024);
        let first = arbiter
            .acquire(&LeaseRequest::new(
                "llm:a",
                Priority::Interactive,
                8 * 1024 * 1024 * 1024,
            ))
            .expect("первая модель помещается");
        // Вторая модель той же модели уже не помещается: 8 + 8 > 12.
        let denied = arbiter
            .acquire(&LeaseRequest::new(
                "llm:b",
                Priority::Interactive,
                8 * 1024 * 1024 * 1024,
            ))
            .expect_err("вторая модель не помещается");
        assert_eq!(denied.available_bytes, 4 * 1024 * 1024 * 1024);
        drop(first);
        assert!(
            arbiter
                .acquire(&LeaseRequest::new(
                    "llm:b",
                    Priority::Interactive,
                    8 * 1024 * 1024 * 1024
                ))
                .is_ok(),
            "после освобождения лиза снова выдаётся"
        );
    }

    #[test]
    fn vram_charge_follows_the_offload_plan() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // Целиком на GPU — паспортное потребление.
        let full = OffloadPlan::fully_on_gpu(32, 0);
        assert_eq!(vram_for(&spec, &full), spec.vram_bytes);
        // На CPU — ноль: VRAM модель не занимает.
        let cpu = OffloadPlan::fully_on_cpu(32, 0);
        assert_eq!(vram_for(&spec, &cpu), 0);
        // Половина слоёв — примерно половина памяти, и никогда больше паспорта.
        let half = OffloadPlan {
            gpu_layers: 16,
            total_layers: 32,
            vram_budget: 0,
        };
        let bytes = vram_for(&spec, &half);
        assert!(bytes > 0 && bytes < spec.vram_bytes, "{bytes}");
        assert!(
            bytes * 2 <= spec.vram_bytes,
            "доля не должна превышать паспорт"
        );
    }

    #[test]
    fn budget_declares_approximate_memory_and_validates() {
        let spec = find("qwen2.5-1.5b-abliterated-q4").expect("модель");
        // С GPU: модель помещается в VRAM, RAM нужна только runtime.
        let gpu = snapshot(Some(12 * 1024 * 1024 * 1024), 32 * 1024 * 1024 * 1024);
        let with_gpu = budget_for(&spec, &gpu);
        assert_eq!(with_gpu.ram_precision, Precision::Approximate);
        // VRAM в бюджете не объявляется: её ведёт арбитр, а не диспетчер.
        assert_eq!(with_gpu.vram_bytes, 0);
        assert_eq!(with_gpu.ram_bytes, spec.ram_bytes / 4);
        assert!(with_gpu.validate().is_ok());
        assert!(with_gpu.safe_to_unload());
        assert!(fits_vram(&spec, &gpu));

        // Без GPU: VRAM не запрашивается, весь вес модели — в RAM.
        let cpu = snapshot(None, 32 * 1024 * 1024 * 1024);
        let without_gpu = budget_for(&spec, &cpu);
        assert_eq!(without_gpu.vram_bytes, 0);
        assert_eq!(without_gpu.ram_bytes, spec.ram_bytes);
        assert!(without_gpu.validate().is_ok());
        assert!(!fits_vram(&spec, &cpu));
    }

    fn info_with_layers(layers: u32) -> GgufInfo {
        GgufInfo {
            architecture: "qwen35".into(),
            block_count: layers,
            vocab_size: Some(248_320),
            metadata_pairs: 100,
            kv_geometry: None,
        }
    }

    /// Ёмкость эталонной карты проекта (RTX 3060 12 ГиБ).
    const CARD: u64 = 12 * 1024 * 1024 * 1024;
    /// Чужой процесс на карте: 1,6 ГиБ.
    const FOREIGN: u64 = 1617 * 1024 * 1024;

    /// Лизу синтеза речи на указанное имя владельца.
    fn speech_lease(arbiter: &VramArbiter, bytes: u64) -> Lease<'_> {
        arbiter
            .acquire(&LeaseRequest::new("tts:qwen3", Priority::Voice, bytes))
            .expect("синтез помещается")
    }

    #[test]
    fn offload_places_the_whole_model_on_gpu_when_memory_allows() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // 12 ГиБ карта, ничего не занято: 12 - 4,8 (резерв под TTS) = 7,2 ГиБ,
        // потребление 9B — 6,2 ГиБ, значит влезает целиком.
        let budget = CARD - tts_vram_reserve();
        let plan = plan_offload(&spec, Some(&info_with_layers(32)), budget);
        assert_eq!(plan.gpu_layers, 32);
        assert!(plan.explain().contains("целиком"));
    }

    /// Резерв под синтез нужен, пока синтез не загрузился.
    ///
    /// Модель голоса ещё не в памяти — место под неё надо оставить заранее,
    /// иначе голос не запустится вовсе.
    #[test]
    fn the_speech_reserve_is_kept_while_speech_is_not_loaded() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        let arbiter = VramArbiter::new(CARD);
        let budget = vram_budget(&arbiter, FOREIGN);
        assert_eq!(
            budget,
            CARD - FOREIGN - tts_vram_reserve(),
            "резерв под синтез должен быть вычтен"
        );
        // 9B целиком не влезает — часть слоёв уходит на CPU.
        let plan = plan_offload(&spec, Some(&info_with_layers(32)), budget);
        assert!(plan.gpu_layers < 32, "модель не должна целиком занять GPU");
        assert!(plan.gpu_layers > 0, "часть слоёв обязана остаться на GPU");
        assert!(plan.explain().contains("CPU"));
    }

    /// Регрессия: резидентный синтез речи не должен съедать бюджет дважды.
    ///
    /// Модель синтеза уже стоит в VRAM, и драйвер её видит. Если поверх этого
    /// вычесть резерв ещё раз, бюджет для 9B уполовинится, и модель уедет на
    /// CPU там, где она помещается на 30 слоях из 32.
    #[test]
    fn a_resident_speech_model_is_counted_once() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        let tts = tts_vram_reserve();
        let arbiter = VramArbiter::new(CARD);
        let speech = speech_lease(&arbiter, tts);
        // Модель в памяти: драйвер её видит.
        speech.mark_loaded();

        let budget = vram_budget(&arbiter, FOREIGN + tts);
        assert_eq!(
            budget,
            CARD - FOREIGN - tts,
            "синтез посчитан ровно один раз: карта минус чужое и синтез"
        );

        let plan = plan_offload(&spec, Some(&info_with_layers(32)), budget);
        assert_eq!(
            plan.gpu_layers,
            30,
            "9B должна остаться на GPU почти целиком: {}",
            plan.explain()
        );
        assert!(plan.explain().contains("CPU"));
    }

    /// Главное свойство арифметики: бюджет не зависит от состояния синтеза.
    ///
    /// Три состояния — синтез не грузился, лиза взята (прогрев), модель в
    /// памяти — дают одну и ту же цифру. Иначе решение «влезает / не влезает»
    /// зависит от того, успел ли синтез загрузиться, а это не повод менять
    /// план размещения.
    #[test]
    fn the_budget_does_not_depend_on_the_speech_state() {
        let tts = tts_vram_reserve();

        // Синтеза нет: драйвер видит только чужие процессы, резерв вычитается.
        let cold = VramArbiter::new(CARD);
        let cold_budget = vram_budget(&cold, FOREIGN);

        // Лиза взята, модель ещё не в памяти: драйвер синтеза не видит.
        let warming = VramArbiter::new(CARD);
        let _warming_lease = speech_lease(&warming, tts);
        let warming_budget = vram_budget(&warming, FOREIGN);

        // Модель синтеза в памяти: драйвер её видит.
        let resident = VramArbiter::new(CARD);
        let speech = speech_lease(&resident, tts);
        speech.mark_loaded();
        let resident_budget = vram_budget(&resident, FOREIGN + tts);

        assert_eq!(
            cold_budget, warming_budget,
            "резерв не должен дублироваться на стадии прогрева"
        );
        assert_eq!(
            cold_budget, resident_budget,
            "резерв не должен дублироваться на резидентной модели"
        );
        assert_eq!(cold_budget, CARD - FOREIGN - tts);
    }

    /// Чужой процесс, занявший память после старта IXI, виден в бюджете.
    ///
    /// Снимок драйвера берётся в момент запуска модели, поэтому браузер,
    /// открытый позже, виден в нём — в отличие от «занятого при старте».
    #[test]
    fn foreign_usage_seen_now_is_taken_from_the_budget() {
        let arbiter = VramArbiter::new(CARD);
        let budget = vram_budget(&arbiter, 4 * 1024 * 1024 * 1024);
        assert_eq!(budget, CARD - 4 * 1024 * 1024 * 1024 - tts_vram_reserve());
    }

    #[test]
    fn offload_falls_back_to_cpu_without_gpu() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // Видеокарты нет — бюджета нет.
        let plan = plan_offload(&spec, Some(&info_with_layers(32)), 0);
        assert_eq!(plan.gpu_layers, 0);
    }

    /// Регрессия: неизвестное число слоёв не должно уводить модель на CPU.
    ///
    /// Число слоёв неизвестно, когда метаданные GGUF не прочитались. Если
    /// модель по оценке помещается в VRAM, надо отдать ей видеокарту целиком
    /// (`-ngl 999`), а не `0`: «0 слоёв на GPU» — это запуск на процессоре
    /// в разы медленнее.
    #[test]
    fn unknown_layer_count_still_uses_the_gpu_when_memory_allows() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // Метаданных нет: число слоёв неизвестно.
        let plan = plan_offload(&spec, None, CARD);
        assert!(
            plan.gpu_layers > 0,
            "модель не должна уходить на CPU из-за непрочитанных метаданных"
        );
        assert!(
            plan.explain().contains("GPU"),
            "объяснение должно говорить про GPU: {}",
            plan.explain()
        );
    }

    /// Регрессия: объяснение не должно врать о размещении.
    ///
    /// При неизвестном числе слоёв и нуле выгруженных слоёв модель идёт
    /// целиком на CPU — говорить «целиком на GPU» было бы враньём.
    #[test]
    fn explanation_does_not_claim_gpu_when_the_model_runs_on_cpu() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // Почти вся VRAM занята: модель не помещается даже по общей оценке.
        let plan = plan_offload(&spec, None, 1024 * 1024 * 1024);
        assert_eq!(plan.gpu_layers, 0);
        let text = plan.explain();
        assert!(text.contains("CPU"), "{text}");
        assert!(!text.contains("целиком на GPU"), "{text}");
    }

    #[test]
    fn offload_refuses_a_useless_partial_placement() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        // Почти вся VRAM занята: остаток меньше четверти слоёв —
        // частичное размещение замедлит модель сильнее, чем работа на CPU.
        let plan = plan_offload(&spec, Some(&info_with_layers(32)), 1024 * 1024 * 1024);
        assert_eq!(plan.gpu_layers, 0);
    }

    /// Порог «большой модели» один на всё: потолок контекста, `--mlock` и
    /// квантование KV-кэша должны включаться для одних и тех же моделей.
    #[test]
    fn large_model_threshold_is_shared_with_the_kv_cache_policy() {
        assert_eq!(LARGE_MODEL_THRESHOLD_B, kv_cache::QUANTIZED_THRESHOLD_B);
        // На пороге и выше — уже «большая»: 7B получает и q8_0, и потолок 4k.
        assert_eq!(
            kv_cache::choose_dtype(LARGE_MODEL_THRESHOLD_B, None),
            Ok(kv_cache::KvCacheDtype::Q8_0)
        );
        assert_eq!(
            kv_cache::choose_dtype(LARGE_MODEL_THRESHOLD_B - 0.1, None),
            Ok(kv_cache::KvCacheDtype::F16)
        );
    }

    /// Запуск крупной модели обязан получить флаги, которые llama.cpp
    /// действительно понимает, и Flash Attention вместе с ними.
    #[test]
    fn large_model_launch_args_are_valid_for_llama_cpp() {
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        let geometry = crate::gguf::KvGeometry {
            layers: 32,
            kv_heads: 8,
            head_dim: 128,
        };
        let plan = kv_cache::plan(
            spec.parameters_b,
            Some(geometry),
            context_limit(&spec),
            None,
        )
        .expect("план");

        // Квантованный V-кэш без Flash Attention llama.cpp не запустит.
        assert!(plan.requires_flash_attention, "нужен flash-attn");
        assert!(
            spec.parameters_b >= 4.0,
            "флаг --flash-attn ставится и по этому условию"
        );

        let args = plan.args();
        assert_eq!(args.len(), 2, "K и V задаются отдельными флагами");
        for (flag, _) in &args {
            assert!(
                *flag == "--cache-type-k" || *flag == "--cache-type-v",
                "llama.cpp не знает флага {flag}"
            );
        }
    }

    #[test]
    fn local_llama_server_exposes_generated_tokens_as_user_content() {
        assert_eq!(local_reasoning_args(), ["--reasoning", "off"]);
    }

    #[test]
    fn draft_model_is_rejected_when_vocabularies_differ() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        let draft = find("qwen3.5-4b-abliterated-q4").expect("модель");
        // Настоящий GGUF-заголовок: словарь читается из файла, а не из имени.
        crate::gguf::write_test_gguf(&runtime.model_path(&draft), "qwen35", 32, 248_320)
            .expect("файл");

        // Словаря разные — draft-модель отбрасывается.
        let mut foreign = info_with_layers(32);
        foreign.architecture = "qwen3".into();
        assert!(draft_model_for(&spec, &runtime, Some(&foreign)).is_none());

        // Словарь тот же — draft-модель подходит.
        assert!(draft_model_for(&spec, &runtime, Some(&info_with_layers(32))).is_some());
    }

    #[test]
    fn draft_model_is_skipped_when_metadata_are_unreadable() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen3.5-9b-abliterated-q4").expect("модель");
        let draft = find("qwen3.5-4b-abliterated-q4").expect("модель");
        // Битый файл: без метаданных совместимость не проверить.
        std::fs::write(runtime.model_path(&draft), b"not a gguf").expect("файл");
        assert!(draft_model_for(&spec, &runtime, Some(&info_with_layers(32))).is_none());
    }

    /// Настоящая модель начинается с сигнатуры GGUF — а страница ошибки нет.
    #[test]
    fn a_file_that_is_not_gguf_is_named_as_such() {
        let temp = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::with_paths(temp.path().join("server.exe"), temp.path().join("models"));
        std::fs::create_dir_all(runtime.models()).unwrap();
        let spec = crate::catalog::builtin_catalog().remove(0);
        std::fs::write(runtime.model_path(&spec), "<html>404 Not Found</html>").unwrap();

        let inventory = runtime.inventory();
        let entry = inventory
            .models
            .iter()
            .find(|model| model.id == spec.id)
            .unwrap();
        assert!(entry.present, "файл есть");
        assert_eq!(entry.magic_ok, Some(false), "но это не GGUF");
    }

    /// Обрезанный файл сигнатуру сохраняет: проверка честно говорит «GGUF»,
    /// а не притворяется, что размер сверен.
    #[test]
    fn a_truncated_file_still_starts_with_the_signature() {
        let temp = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::with_paths(temp.path().join("server.exe"), temp.path().join("models"));
        std::fs::create_dir_all(runtime.models()).unwrap();
        let spec = crate::catalog::builtin_catalog().remove(0);
        std::fs::write(runtime.model_path(&spec), b"GGUF").unwrap();

        let entry = runtime
            .inventory()
            .models
            .into_iter()
            .find(|model| model.id == spec.id)
            .unwrap();
        assert_eq!(entry.magic_ok, Some(true));
        assert_eq!(entry.bytes, 4);
    }

    /// Модели нет — «не знаю», а не «повреждена».
    #[test]
    fn a_missing_model_has_no_verdict() {
        let temp = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::with_paths(temp.path().join("server.exe"), temp.path().join("models"));
        let entry = runtime.inventory().models.into_iter().next().unwrap();
        assert!(!entry.present);
        assert_eq!(entry.magic_ok, None, "ошибка чтения — не приговор");
        assert_eq!(entry.bytes, 0);
    }

    /// Лишний GGUF виден, а файлы каталога — нет.
    #[test]
    fn only_unknown_gguf_files_are_orphans() {
        let temp = tempfile::tempdir().unwrap();
        let runtime =
            LocalRuntime::with_paths(temp.path().join("server.exe"), temp.path().join("models"));
        std::fs::create_dir_all(runtime.models()).unwrap();
        let spec = crate::catalog::builtin_catalog().remove(0);
        std::fs::write(runtime.model_path(&spec), b"GGUF").unwrap();
        std::fs::write(runtime.models().join("старая-модель.gguf"), b"GGUF....").unwrap();
        std::fs::write(runtime.models().join("заметка.txt"), "текст").unwrap();

        let orphans = runtime.inventory().orphans;
        assert_eq!(orphans.len(), 1, "{orphans:?}");
        assert_eq!(orphans[0].file, "старая-модель.gguf");
        assert_eq!(orphans[0].bytes, 8);
    }
}
