//! Локальный runtime llama.cpp и загрузка модели (Шаг 12.2).
//!
//! Runtime не входит в репозиторий: бинарники и GGUF-файлы лежат в каталоге
//! данных пользователя. Перед запуском модель обязана пройти проверку ресурсов
//! через [`alice_resources::ResourceManager`] — «загрузить и посмотреть, хватит
//! ли памяти» запрещено.

use crate::catalog::ModelSpec;
use crate::error::{AiError, Result};
use crate::job::ModelJob;
use crate::openai::OpenAiCompatProvider;
use crate::provider::AiProvider;
use alice_resources::{ComponentBudget, LaunchPlan, Precision, ResourceManager, SystemSnapshot};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Скрыть окно консоли у дочернего процесса.
///
/// Без `CREATE_NO_WINDOW` рядом с ALICE вспыхивает чёрное окно: для
/// пользователя это выглядит как сбой, хотя модель работает штатно.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

/// Имя переменной с путём к `llama-server`.
pub const SERVER_ENV: &str = "ALICE_LLAMA_SERVER";
/// Имя переменной с каталогом моделей.
pub const MODELS_ENV: &str = "ALICE_MODEL_DIR";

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

/// Каталог данных по умолчанию.
pub fn default_root() -> PathBuf {
    #[cfg(windows)]
    {
        match std::env::var("LOCALAPPDATA") {
            Ok(value) => PathBuf::from(value).join("ALICE").join("runtime"),
            Err(_) => std::env::temp_dir().join("alice-runtime"),
        }
    }
    #[cfg(not(windows))]
    {
        match std::env::var("HOME") {
            Ok(value) => PathBuf::from(value)
                .join(".local")
                .join("share")
                .join("alice")
                .join("runtime"),
            Err(_) => std::env::temp_dir().join("alice-runtime"),
        }
    }
}

fn find_server(root: &Path) -> Option<PathBuf> {
    let candidates = [
        root.join("llama-server.exe"),
        root.join("vulkan").join("llama-server.exe"),
        root.join("cuda").join("llama-server.exe"),
        root.join("cpu").join("llama-server.exe"),
        root.join("bin").join("llama-server"),
        root.join("llama-server"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

/// Бюджет ресурсов для модели.
///
/// Если GPU нет или модель в него не помещается, запуск планируется на CPU:
/// VRAM в бюджете не запрашивается (иначе диспетчер ресурсов обязан отказать),
/// а RAM учитывает весь вес модели.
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
        vram_bytes: if fits_vram { spec.vram_bytes } else { 0 },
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

/// Завершить `llama-server`, оставшиеся от прошлых запусков.
///
/// Убиваем только те процессы, чей родитель уже мёртв: живой родитель - это
/// работающая ALICE (или идущий тест), и её сервер трогать нельзя. Возвращает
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

/// Запущенный `llama-server`.
pub struct LlamaServer {
    child: Child,
    port: u16,
    provider: OpenAiCompatProvider,
    model: String,
    /// Задание, которое завершит сервер вместе с процессом ALICE.
    _job: Option<ModelJob>,
}

impl LlamaServer {
    /// Проверить ресурсы и запустить сервер с моделью.
    pub fn start(
        runtime: &LocalRuntime,
        spec: &ModelSpec,
        snapshot: &SystemSnapshot,
        manager: &ResourceManager,
        startup_timeout: Duration,
    ) -> Result<Self> {
        let model_path = runtime.require_model(spec)?;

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
        let use_gpu = fits_vram(spec, snapshot);
        let context = context_limit(spec);

        let mut command = Command::new(runtime.server());
        hide_console(&mut command);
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
            .arg(if use_gpu { "99" } else { "0" })
            .arg("-np")
            .arg("1")
            .arg("--jinja")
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
            _job: None,
        };
        // Ставим сервер в задание до ожидания готовности: если ALICE закроют,
        // ожидающий процесс тоже умрёт.
        server._job = ModelJob::attach(&server.child);
        server.wait_ready(startup_timeout)?;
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

/// Потолок контекста по умолчанию: 8192 токена.
///
/// Агентский запрос — это системная инструкция, реплика пользователя и ответы
/// инструментов; 32k контекста не нужны, а KV-кэш такого размера занимает
/// несколько гигабайт VRAM. Без этого потолка резидентная LLM не оставляет
/// места локальному TTS, и голосовой диалог физически невозможен на 12 ГБ.
const DEFAULT_CONTEXT_CAP: usize = 8192;

/// Контекст модели с учётом потолка (`ALICE_LLM_CONTEXT` переопределяет).
fn context_limit(spec: &ModelSpec) -> usize {
    let cap = std::env::var("ALICE_LLM_CONTEXT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 2048)
        .unwrap_or(DEFAULT_CONTEXT_CAP);
    spec.context.min(cap)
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
    use alice_resources::{GpuInfo, Profile, SystemSnapshot};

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
        let spec = find("qwen2.5-1.5b-instruct-q4").expect("модель");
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

    #[test]
    fn resource_check_blocks_loading_a_model_that_does_not_fit() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        std::fs::create_dir_all(runtime.models()).expect("каталог");
        let spec = find("qwen2.5-7b-instruct-q4").expect("модель");
        std::fs::write(runtime.model_path(&spec), b"gguf").expect("файл");
        std::fs::write(runtime.server(), b"binary").expect("сервер");

        let snapshot = snapshot(Some(512 * 1024 * 1024), 1024 * 1024 * 1024);
        let manager = ResourceManager::with_profile(Profile::Eco);
        let error = match LlamaServer::start(
            &runtime,
            &spec,
            &snapshot,
            &manager,
            Duration::from_secs(1),
        ) {
            Ok(_) => panic!("модель не должна была запуститься"),
            Err(error) => error,
        };
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error.to_string().contains("диспетчер ресурсов"));
    }

    #[test]
    fn budget_declares_approximate_memory_and_validates() {
        let spec = find("qwen2.5-1.5b-instruct-q4").expect("модель");

        // С GPU: модель помещается в VRAM, RAM нужна только runtime.
        let gpu = snapshot(Some(12 * 1024 * 1024 * 1024), 32 * 1024 * 1024 * 1024);
        let with_gpu = budget_for(&spec, &gpu);
        assert_eq!(with_gpu.ram_precision, Precision::Approximate);
        assert_eq!(with_gpu.vram_bytes, spec.vram_bytes);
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
}
