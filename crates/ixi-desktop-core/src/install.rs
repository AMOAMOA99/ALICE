//! Прогресс загрузки компонентов ИИ.
//!
//! Установщик (`scripts/fetch_runtime.ps1`) запускается отдельным процессом
//! без окна: загрузка на несколько гигабайт не должна умирать вместе с
//! ответом на команду. Значит, единственный способ узнать, что происходит, —
//! файл состояния, который установщик пишет рядом с компонентами. Здесь этот
//! файл читается и превращается в то, что может показать панель.
//!
//! Файл — чужая запись, а не наше состояние. Он может отсутствовать, может
//! устареть (процесс убили) и может быть недописанным — поэтому установщик
//! пишет его атомарно, а здесь разобраны все три случая. Молчаливое «идёт
//! загрузка» вместо любого из них — это полоса, которая стоит на месте, и
//! человек, который не знает, ждать ему или начинать заново.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Имя файла состояния в каталоге компонентов.
pub const STATUS_FILE: &str = "install-status.json";

/// Сколько тишины установщика считается нормой.
///
/// Пока идёт загрузка, состояние пишется раз в секунду; между этапами — один
/// раз на этап. Две минуты молчания — это не медленная сеть, а убитый
/// процесс или уснувшая машина. Замершая полоса на 40 % хуже, чем честное
/// «загрузка прервалась, скачанное осталось».
const STALL_AFTER: u64 = 120;

/// Сколько показывать итог, прежде чем убрать его с глаз.
///
/// «Загрузка завершена» — новость на несколько минут, а не постоянная строка
/// в мастере. Дальше о том же говорит сама панель: модели на месте или их нет.
const RESULT_TTL: u64 = 300;

/// Файл состояния, как его пишет установщик.
#[derive(Debug, Clone, Deserialize)]
struct StatusFile {
    #[serde(default)]
    state: String,
    #[serde(default)]
    stage: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    downloaded: u64,
    #[serde(default)]
    total: u64,
    /// Время записи, секунды с 1970-го. Unix-время, а не строка даты: его
    /// нельзя перепутать с часовым поясом.
    #[serde(default)]
    updated: u64,
    #[serde(default)]
    message: String,
}

/// Что видно про загрузку компонентов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadView {
    /// `running`, `stalled`, `done` или `failed`.
    pub state: &'static str,
    /// Этап установщика: «Модель qwen3.5-9b», «Vosk (распознавание речи)».
    pub stage: String,
    /// Имя скачиваемого файла.
    pub file: String,
    /// Сколько уже скачано, байт.
    pub downloaded: u64,
    /// Сколько всего, байт. `0` — размер неизвестен.
    pub total: u64,
    /// Доля скачанного, проценты. `None` — размер неизвестен, и врать числом
    /// нельзя.
    pub percent: Option<u8>,
    /// Что сказал установщик: причина ошибки или итог.
    pub message: String,
}

/// Прочитать состояние загрузки из каталога компонентов.
///
/// `None` — загрузки не было, она уже не новость (прошло больше
/// [`RESULT_TTL`]) или файл не читается.
pub fn download(root: &Path) -> Option<DownloadView> {
    download_at(root, now_secs())
}

/// То же, но с явным «сейчас»: проверка устаревания не должна зависеть от
/// часов машины, на которой гоняют тесты.
fn download_at(root: &Path, now: u64) -> Option<DownloadView> {
    let raw = std::fs::read_to_string(root.join(STATUS_FILE)).ok()?;
    // Метка порядка байтов: установщик пишет без неё, но файл может достаться
    // и от другого инструмента, а JSON с BOM не разбирается.
    let status: StatusFile = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;

    // Незнакомое состояние — это не «готово»: новая версия установщика не
    // должна выглядеть как законченная загрузка на старой оболочке.
    let state = match status.state.as_str() {
        "done" => "done",
        "failed" => "failed",
        _ => "running",
    };

    // Часы могли уйти вперёд: время записи из будущего — это свежая запись,
    // а не повод объявить загрузку прерванной.
    let age = now.saturating_sub(status.updated);
    if state != "running" && age > RESULT_TTL {
        return None;
    }
    let state = if state == "running" && age > STALL_AFTER {
        "stalled"
    } else {
        state
    };

    let percent = (status.total > 0).then(|| {
        let share = status.downloaded.saturating_mul(100) / status.total;
        share.min(100) as u8
    });

    Some(DownloadView {
        state,
        stage: status.stage,
        file: status.file,
        downloaded: status.downloaded,
        total: status.total,
        percent,
        message: status.message,
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    /// Запись установщика в том виде, в каком её видел настоящий скрипт.
    fn record(state: &str, downloaded: u64, total: u64, updated: u64) -> String {
        format!(
            r#"{{"state":"{state}","stage":"Модель тест","file":"Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf","downloaded":{downloaded},"total":{total},"updated":{updated},"message":""}}"#
        )
    }

    fn root_with(contents: &str) -> tempfile::TempDir {
        let temp = tempfile::tempdir().expect("временный каталог");
        std::fs::write(temp.path().join(STATUS_FILE), contents).expect("файл состояния");
        temp
    }

    /// Файла нет — загрузки нет. Это не ошибка: до первой загрузки его и не
    /// должно быть.
    #[test]
    fn no_status_file_means_no_download() {
        let temp = tempfile::tempdir().expect("временный каталог");
        assert!(download_at(temp.path(), 1_000).is_none());
    }

    /// Идущая загрузка показывает свою долю — и в байтах, и в процентах.
    #[test]
    fn a_running_download_reports_its_share() {
        let temp = root_with(&record("running", 1024, 4096, 1_000));
        let view = download_at(temp.path(), 1_010).expect("загрузка идёт");
        assert_eq!(view.state, "running");
        assert_eq!(view.percent, Some(25));
        assert_eq!(view.downloaded, 1024);
        assert_eq!(view.total, 4096);
        assert_eq!(view.stage, "Модель тест");
        assert_eq!(view.file, "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf");
    }

    /// Размер неизвестен — процента нет. Ноль вместо него выглядел бы как
    /// «ничего не скачано», хотя файл уже растёт.
    #[test]
    fn an_unknown_total_has_no_percentage() {
        let temp = root_with(&record("running", 2048, 0, 1_000));
        let view = download_at(temp.path(), 1_010).expect("загрузка идёт");
        assert_eq!(view.percent, None);
        assert_eq!(view.downloaded, 2048);
    }

    /// Две минуты тишины — загрузка прервалась, а не «медленно идёт».
    #[test]
    fn silence_is_called_stalled_not_slow() {
        let temp = root_with(&record("running", 1024, 4096, 1_000));
        assert_eq!(
            download_at(temp.path(), 1_000 + STALL_AFTER - 1)
                .expect("ещё идёт")
                .state,
            "running"
        );
        assert_eq!(
            download_at(temp.path(), 1_000 + STALL_AFTER + 1)
                .expect("прервалась")
                .state,
            "stalled"
        );
    }

    /// Итог виден какое-то время, потом уходит: «загрузка завершена» через
    /// час — это неправда о текущем моменте.
    #[test]
    fn a_finished_download_is_shown_for_a_while() {
        let temp = root_with(&record("done", 4096, 4096, 1_000));
        let view = download_at(temp.path(), 1_060).expect("итог свежий");
        assert_eq!(view.state, "done");
        assert_eq!(view.percent, Some(100));
        assert!(download_at(temp.path(), 1_000 + RESULT_TTL + 1).is_none());
    }

    /// Недописанный файл не превращается в «загрузка идёт»: половина JSON —
    /// это не состояние.
    #[test]
    fn a_broken_status_file_is_ignored() {
        let temp = root_with(r#"{"state":"run"#);
        assert!(download_at(temp.path(), 1_000).is_none());
    }

    /// Время записи из будущего — свежая запись, а не повод объявить обрыв:
    /// часы машины могли уйти вперёд.
    #[test]
    fn a_timestamp_from_the_future_is_not_stale() {
        let temp = root_with(&record("running", 1024, 4096, 5_000));
        let view = download_at(temp.path(), 1_000).expect("загрузка идёт");
        assert_eq!(view.state, "running");
    }

    /// Незнакомое состояние — не «готово»: новая версия установщика не должна
    /// выглядеть как законченная загрузка.
    #[test]
    fn an_unknown_state_is_not_shown_as_finished() {
        let temp = root_with(&record("preparing", 0, 0, 1_000));
        let view = download_at(temp.path(), 1_010).expect("что-то происходит");
        assert_eq!(view.state, "running");
        assert_eq!(view.percent, None);
    }

    /// Запись без необязательных полей читается: установщик старой версии не
    /// должен ломать панель.
    #[test]
    fn a_record_without_optional_fields_still_reads() {
        let temp = root_with(r#"{"state":"done"}"#);
        let view = download_at(temp.path(), 0).expect("итог");
        assert_eq!(view.state, "done");
        assert_eq!(view.stage, "");
        assert_eq!(view.downloaded, 0);
    }
}
