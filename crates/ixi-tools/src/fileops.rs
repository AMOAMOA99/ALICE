//! Файловый менеджер: безопасные операции над деревом файлов.
//!
//! Движок на одной стандартной библиотеке: без новых зависимостей, без
//! `unsafe` и без обращений к ОС вне `std::fs`. Он отвечает за то, что в
//! вашем плане названо «Файловый менеджер на естественном языке»: список,
//! информация, копирование, перенос, переименование, создание каталога,
//! корзина и отмена.
//!
//! # Гарантии
//!
//! * **Путь после `canonicalize`.** Проверка «внутри разрешённого корня»
//!   выполняется над настоящим путём (символические ссылки и junction
//!   раскрыты), а не над строкой. Лексическая проверка `..` пропускала
//!   выход наружу через ссылку внутри корня.
//! * **Ссылки не обходятся.** Рекурсивные обходы и копирование пропускают
//!   символические ссылки и junction и честно сообщают о них.
//! * **Постоянного удаления нет.** «Удалить» — это перенос в корзину IXI с
//!   журналом. Перезаписанный файл тоже уходит в корзину. Единственное
//!   место, где исходник стирается, — перенос между дисками, и только после
//!   проверенной копии.
//! * **Каждое изменение отменяемо.** Операция пишет запись в журнал
//!   `ops/<id>.json`; [`undo`] читает её и возвращает всё, как было.
//! * **Журнал не доверяется.** Перед отменой цели заново проверяются на
//!   вхождение в разрешённые корни: подправленный журнал не уведёт запись
//!   за их пределы.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// Наибольшее число записей в одном ответе списка.
pub const MAX_LIST: usize = 500;
/// Предел числа записей, просматриваемых при подсчёте каталога.
const MAX_WALK_ENTRIES: usize = 100_000;
/// Предел числа источников в одной операции.
pub const MAX_ITEMS: usize = 200;
/// Объём, начиная с которого операция требует предпросмотра, байт.
pub const PREVIEW_BYTES: u64 = 500 * 1024 * 1024;

// ─── границы: разрешённые корни ────────────────────────────────────────────

/// Разрешённые корни. Пути сверяются только после `canonicalize`.
#[derive(Clone, Debug, Default)]
pub struct Jail {
    roots: Vec<PathBuf>,
}

impl Jail {
    /// Корни приводятся к настоящим путям; недоступные отбрасываются.
    pub fn new(roots: &[PathBuf]) -> Self {
        let mut canonical: Vec<PathBuf> = roots
            .iter()
            .filter_map(|root| fs::canonicalize(root).ok())
            .collect();
        canonical.sort();
        canonical.dedup();
        Self { roots: canonical }
    }

    /// Нет ни одного доступного корня.
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Путь равен одному из корней.
    pub fn is_root(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| root == path)
    }

    /// Настоящий путь лежит внутри корня (сравнение по компонентам).
    pub fn contains(&self, canonical: &Path) -> bool {
        self.roots.iter().any(|root| canonical.starts_with(root))
    }

    /// Абсолютный путь без обращения к диску: относительный считается от
    /// первого корня, `..` запрещены.
    pub fn absolute(&self, raw: &str) -> Result<PathBuf, String> {
        let text = raw.trim();
        if text.is_empty() {
            return Err("путь пуст".to_string());
        }
        if text.chars().any(char::is_control) {
            return Err("в пути есть управляющие символы".to_string());
        }
        let candidate = Path::new(text);
        if candidate
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err("«..» в пути запрещены".to_string());
        }
        if candidate.is_absolute() {
            return Ok(candidate.to_path_buf());
        }
        let first = self
            .roots
            .first()
            .ok_or_else(|| "нет разрешённых корней".to_string())?;
        Ok(first.join(candidate))
    }

    fn require_inside(&self, canonical: &Path) -> Result<(), String> {
        if self.is_empty() {
            return Err("нет разрешённых корней".to_string());
        }
        if self.contains(canonical) {
            Ok(())
        } else {
            Err("путь вне разрешённых каталогов".to_string())
        }
    }

    /// Существующий путь: настоящий и внутри корня.
    pub fn resolve_existing(&self, raw: &str) -> Result<PathBuf, String> {
        let absolute = self.absolute(raw)?;
        let canonical = fs::canonicalize(&absolute)
            .map_err(|error| format!("путь «{raw}» недоступен: {error}"))?;
        self.require_inside(&canonical)?;
        Ok(canonical)
    }

    /// Новый путь: родитель существует и внутри корня, имя безопасно.
    pub fn resolve_new(&self, raw: &str) -> Result<PathBuf, String> {
        let absolute = self.absolute(raw)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| "у пути нет имени".to_string())?;
        check_name(name)?;
        let parent = absolute
            .parent()
            .ok_or_else(|| "у пути нет каталога".to_string())?;
        let parent = fs::canonicalize(parent)
            .map_err(|error| format!("каталог назначения недоступен: {error}"))?;
        self.require_inside(&parent)?;
        Ok(parent.join(name))
    }
}

/// Имя файла, допустимое на любой системе проекта.
pub fn check_name(name: &OsStr) -> Result<(), String> {
    let text = name
        .to_str()
        .ok_or_else(|| "имя не в Unicode".to_string())?;
    if text.is_empty() || text == "." || text == ".." {
        return Err("недопустимое имя".to_string());
    }
    if text
        .chars()
        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err(format!("в имени «{text}» есть запрещённые символы"));
    }
    if text.ends_with('.') || text.ends_with(' ') {
        return Err(format!(
            "имя «{text}» не может кончаться точкой или пробелом"
        ));
    }
    let stem = text.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(format!("имя «{text}» зарезервировано системой"));
    }
    Ok(())
}

/// Обычная запись: не ссылка и не junction. Путь строится от настоящего
/// каталога, поэтому у обычной записи `canonicalize` возвращает его же.
pub(crate) fn is_plain(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_symlink() => {}
        _ => return false,
    }
    fs::canonicalize(path).is_ok_and(|real| real == path)
}

/// Путь для человека: без префикса `\\?\`, который `canonicalize` добавляет на Windows.
pub fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => text.into_owned(),
    }
}

// ─── время ─────────────────────────────────────────────────────────────────

fn modified_ms(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis())
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Дата и время UTC вида `2026-11-07 14:30` (алгоритм Хиннанта).
pub fn format_ms(ms: u128) -> String {
    let total_minutes = i64::try_from(ms / 60_000).unwrap_or(0);
    let days = total_minutes.div_euclid(1440);
    let minute_of_day = total_minutes.rem_euclid(1440);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        minute_of_day / 60,
        minute_of_day % 60
    )
}

/// Размер для человека: `1.5 МБ`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["Б", "КБ", "МБ", "ГБ"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} Б")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// ─── список и сведения ─────────────────────────────────────────────────────

/// Ключ сортировки списка.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    /// По имени.
    Name,
    /// По размеру.
    Size,
    /// По времени изменения.
    Modified,
    /// По расширению.
    Extension,
}

impl SortKey {
    /// Разобрать из аргумента; пусто — по имени.
    pub fn parse(text: Option<&str>) -> Result<Self, String> {
        match text.map(str::trim) {
            None | Some("" | "name") => Ok(Self::Name),
            Some("size") => Ok(Self::Size),
            Some("modified") => Ok(Self::Modified),
            Some("ext") => Ok(Self::Extension),
            Some(other) => Err(format!(
                "неизвестная сортировка «{other}»: name, size, modified, ext"
            )),
        }
    }
}

/// Запись каталога.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Имя.
    pub name: String,
    /// Каталог ли.
    pub is_dir: bool,
    /// Размер файла, байт.
    pub size: u64,
    /// Время изменения, мс Unix.
    pub modified_ms: u128,
    /// Символическая ссылка (не раскрывается).
    pub link: bool,
}

/// Содержимое каталога: каталоги первыми, затем по ключу.
///
/// Возвращает записи (не больше `limit`) и сколько подошло всего.
pub fn list_dir(
    dir: &Path,
    sort: SortKey,
    descending: bool,
    filter: Option<&str>,
    hidden: bool,
    limit: usize,
) -> Result<(Vec<Entry>, usize), String> {
    let needle = filter.map(str::to_lowercase);
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)
        .map_err(|error| format!("каталог не читается: {error}"))?
        .flatten()
    {
        let name = item.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        if needle
            .as_ref()
            .is_some_and(|needle| !name.to_lowercase().contains(needle))
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        let link = meta.file_type().is_symlink();
        entries.push(Entry {
            is_dir: !link && meta.is_dir(),
            size: if link || meta.is_dir() { 0 } else { meta.len() },
            modified_ms: modified_ms(&meta),
            link,
            name,
        });
    }
    let extension = |entry: &Entry| {
        Path::new(&entry.name)
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let ordering = match sort {
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Modified => a.modified_ms.cmp(&b.modified_ms),
                SortKey::Extension => extension(a).cmp(&extension(b)),
            };
            let ordering = if descending {
                ordering.reverse()
            } else {
                ordering
            };
            ordering.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        })
    });
    let total = entries.len();
    entries.truncate(limit.clamp(1, MAX_LIST));
    Ok((entries, total))
}

/// Итог подсчёта файла или каталога.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Файлов.
    pub files: u64,
    /// Каталогов (без самого корня подсчёта).
    pub dirs: u64,
    /// Суммарный размер файлов, байт.
    pub bytes: u64,
    /// Пропущено ссылок и junction.
    pub links: u64,
    /// Подсчёт оборван по пределу записей.
    pub truncated: bool,
}

/// Посчитать файл или каталог без перехода по ссылкам. `path` — настоящий путь.
pub fn tally(path: &Path) -> Tally {
    let mut out = Tally::default();
    let Ok(meta) = fs::symlink_metadata(path) else {
        return out;
    };
    // Обход строится от настоящего пути: так проверка на ссылки дешёвая.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = real.as_path();
    if !meta.is_dir() {
        out.files = 1;
        out.bytes = meta.len();
        return out;
    }
    let mut stack = vec![path.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                out.truncated = true;
                return out;
            }
            let child = dir.join(entry.file_name());
            if !is_plain(&child) {
                out.links += 1;
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.is_dir() {
                out.dirs += 1;
                stack.push(child);
            } else {
                out.files += 1;
                out.bytes = out.bytes.saturating_add(meta.len());
            }
        }
    }
    out
}

/// Безопасный обход для поиска по имени: без ссылок, с пределами.
pub fn find_by_name(
    root: &Path,
    pattern: &str,
    max_depth: u8,
    max_results: usize,
) -> Result<Vec<PathBuf>, String> {
    if pattern.trim().is_empty() {
        return Err("шаблон поиска пуст".to_string());
    }
    let needle = pattern.to_lowercase();
    let mut results = Vec::new();
    let real =
        fs::canonicalize(root).map_err(|error| format!("корень поиска недоступен: {error}"))?;
    let mut stack = vec![(real, 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > max_depth || results.len() >= max_results {
            continue;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            continue; // недоступные каталоги пропускаем честно
        };
        for entry in read.flatten() {
            let path = dir.join(entry.file_name());
            if !is_plain(&path) {
                continue;
            }
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if entry
                .file_name()
                .to_string_lossy()
                .to_lowercase()
                .contains(&needle)
            {
                results.push(path);
                if results.len() >= max_results {
                    break;
                }
            }
        }
    }
    Ok(results)
}

// ─── план копирования и переноса ───────────────────────────────────────────

/// Вид операции над источниками.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    /// Копирование.
    Copy,
    /// Перенос.
    Move,
}

/// Что делать, если назначение уже существует.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Пропустить такой источник.
    Skip,
    /// Дать копии свободное имя `имя (2).ext`.
    Rename,
    /// Заменить: прежнее назначение уходит в корзину.
    Overwrite,
}

impl Conflict {
    /// Разобрать из аргумента; пусто — пропускать.
    pub fn parse(text: Option<&str>) -> Result<Self, String> {
        match text.map(str::trim) {
            None | Some("" | "skip") => Ok(Self::Skip),
            Some("rename") => Ok(Self::Rename),
            Some("overwrite") => Ok(Self::Overwrite),
            Some(other) => Err(format!(
                "неизвестная политика «{other}»: skip, rename, overwrite"
            )),
        }
    }
}

/// Один источник операции.
#[derive(Clone, Debug)]
pub struct Item {
    /// Откуда.
    pub from: PathBuf,
    /// Куда.
    pub to: PathBuf,
    /// Каталог ли источник.
    pub is_dir: bool,
    /// Сколько файлов затронет.
    pub files: u64,
    /// Сколько байт затронет.
    pub bytes: u64,
    /// Назначение уже существует (будет заменено).
    pub replaces: bool,
}

/// План операции: что будет сделано и что пропущено.
#[derive(Clone, Debug)]
pub struct Plan {
    /// Вид операции.
    pub kind: OpKind,
    /// Источники, которые будут обработаны.
    pub items: Vec<Item>,
    /// Пропущенное с причиной.
    pub skipped: Vec<String>,
}

impl Plan {
    /// Всего файлов.
    pub fn files(&self) -> u64 {
        self.items.iter().map(|item| item.files).sum()
    }

    /// Всего байт.
    pub fn bytes(&self) -> u64 {
        self.items.iter().map(|item| item.bytes).sum()
    }

    /// Сколько назначений будет заменено.
    pub fn replacements(&self) -> usize {
        self.items.iter().filter(|item| item.replaces).count()
    }

    /// Нужен ли предпросмотр: несколько источников, каталог, замена или
    /// большой объём. Одиночный файл без замены выполняется сразу: он
    /// отменяется одной командой.
    pub fn needs_preview(&self) -> bool {
        self.items.len() > 1
            || self.replacements() > 0
            || self.items.iter().any(|item| item.is_dir)
            || self.bytes() > PREVIEW_BYTES
    }

    /// Текст предпросмотра.
    pub fn describe(&self, verb: &str) -> String {
        let mut text = format!(
            "{verb}: {} объектов, файлов {}, {}",
            self.items.len(),
            self.files(),
            human_size(self.bytes())
        );
        for item in self.items.iter().take(20) {
            text.push_str(&format!(
                "\n  {} → {}{}",
                shown(&item.from),
                shown(&item.to),
                if item.replaces {
                    "  (заменит существующее; оно уйдёт в корзину)"
                } else {
                    ""
                }
            ));
        }
        if self.items.len() > 20 {
            text.push_str(&format!("\n  … и ещё {}", self.items.len() - 20));
        }
        for note in self.skipped.iter().take(10) {
            text.push_str(&format!("\n  пропущено: {note}"));
        }
        text
    }
}

fn unique_name(dir: &Path, name: &str) -> PathBuf {
    let (stem, extension) = match name.rfind('.') {
        Some(index) if index > 0 => (&name[..index], &name[index..]),
        _ => (name, ""),
    };
    for number in 2..10_000 {
        let candidate = dir.join(format!("{stem} ({number}){extension}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    dir.join(format!("{stem} (copy){extension}"))
}

/// Составить план копирования или переноса. Диск не меняется.
///
/// Чтение источника проверяется по `read`, изменение (перенос, назначение) — по
/// `write`. Корзина IXI недоступна как источник и как назначение.
pub fn plan_transfer(
    read: &Jail,
    write: &Jail,
    store: &Store,
    kind: OpKind,
    sources: &[String],
    dest_dir: &str,
    conflict: Conflict,
) -> Result<Plan, String> {
    if sources.is_empty() {
        return Err("не указаны источники".to_string());
    }
    if sources.len() > MAX_ITEMS {
        return Err(format!(
            "за одну операцию — не больше {MAX_ITEMS} источников"
        ));
    }
    let dest = write.resolve_existing(dest_dir)?;
    if !dest.is_dir() {
        return Err("назначение должно быть каталогом".to_string());
    }
    if store.protects(&dest) {
        return Err("корзина IXI недоступна как назначение".to_string());
    }
    let mut plan = Plan {
        kind,
        items: Vec::new(),
        skipped: Vec::new(),
    };
    for raw in sources {
        // Ссылка как источник не раскрывается: иначе «перенести ссылку»
        // перенесло бы то, на что она указывает.
        let absolute = match kind {
            OpKind::Copy => read.absolute(raw)?,
            OpKind::Move => write.absolute(raw)?,
        };
        if fs::symlink_metadata(&absolute).is_ok_and(|meta| meta.file_type().is_symlink()) {
            plan.skipped.push(format!(
                "{raw}: символические ссылки не копируются и не переносятся"
            ));
            continue;
        }
        let from = match kind {
            OpKind::Copy => read.resolve_existing(raw)?,
            OpKind::Move => write.resolve_existing(raw)?,
        };
        if store.protects(&from) {
            return Err("корзина IXI недоступна как источник".to_string());
        }
        if kind == OpKind::Move && (write.is_root(&from) || read.is_root(&from)) {
            return Err(format!(
                "«{raw}» — разрешённый корень, его нельзя переносить"
            ));
        }
        let is_dir = from.is_dir();
        if is_dir && dest.starts_with(&from) {
            plan.skipped
                .push(format!("{raw}: нельзя поместить каталог в самого себя"));
            continue;
        }
        let name = from
            .file_name()
            .ok_or_else(|| format!("у «{raw}» нет имени"))?;
        check_name(name)?;
        let mut to = dest.join(name);
        if to == from {
            plan.skipped
                .push(format!("{raw}: источник и назначение совпадают"));
            continue;
        }
        let exists = fs::symlink_metadata(&to).is_ok();
        let mut replaces = false;
        if exists {
            match conflict {
                Conflict::Skip => {
                    plan.skipped
                        .push(format!("{raw}: уже существует (conflict=skip)"));
                    continue;
                }
                Conflict::Rename => to = unique_name(&dest, &name.to_string_lossy()),
                Conflict::Overwrite => {
                    let target_is_dir = fs::symlink_metadata(&to).is_ok_and(|meta| meta.is_dir());
                    if target_is_dir != is_dir {
                        plan.skipped
                            .push(format!("{raw}: тип назначения (файл/каталог) не совпадает"));
                        continue;
                    }
                    replaces = true;
                }
            }
        }
        let counted = tally(&from);
        plan.items.push(Item {
            from,
            to,
            is_dir,
            files: counted.files,
            bytes: counted.bytes,
            replaces,
        });
    }
    Ok(plan)
}

// ─── корзина и журнал ──────────────────────────────────────────────────────

static OP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Корзина IXI и журнал операций. Лежит в каталоге данных приложения.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Хранилище в каталоге `root` (создаётся при первой записи).
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Корень корзины.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Путь принадлежит корзине (по строке и по настоящему пути).
    pub fn protects(&self, path: &Path) -> bool {
        if path.starts_with(&self.root) {
            return true;
        }
        fs::canonicalize(&self.root).is_ok_and(|real| path.starts_with(real))
    }

    /// Новый идентификатор операции: время + счётчик, порядок = хронология.
    pub fn new_op_id(&self) -> String {
        let count = OP_COUNTER.fetch_add(1, Ordering::SeqCst) % 10_000;
        format!("{:014}-{count:04}", now_ms())
    }

    fn ops_dir(&self) -> PathBuf {
        self.root.join("ops")
    }

    fn items_dir(&self) -> PathBuf {
        self.root.join("items")
    }

    /// Убрать путь в корзину; возвращает его место в корзине.
    pub fn trash(&self, op_id: &str, number: usize, path: &Path) -> Result<PathBuf, String> {
        let name = path
            .file_name()
            .ok_or_else(|| "у пути нет имени".to_string())?;
        let holder = self.items_dir().join(op_id).join(number.to_string());
        fs::create_dir_all(&holder).map_err(|error| format!("корзина недоступна: {error}"))?;
        let target = holder.join(name);
        move_path(path, &target)?;
        Ok(target)
    }

    /// Записать журнал операции.
    pub fn write_op(&self, record: &Value) -> Result<(), String> {
        let id = record
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "в записи журнала нет id".to_string())?;
        fs::create_dir_all(self.ops_dir())
            .map_err(|error| format!("журнал недоступен: {error}"))?;
        let text = serde_json::to_string_pretty(record)
            .map_err(|error| format!("журнал не сериализован: {error}"))?;
        fs::write(self.ops_dir().join(format!("{id}.json")), text)
            .map_err(|error| format!("журнал не записан: {error}"))
    }

    fn read_op(&self, id: &str) -> Result<Value, String> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit() || c == '-') {
            return Err("неверный идентификатор операции".to_string());
        }
        let text = fs::read_to_string(self.ops_dir().join(format!("{id}.json")))
            .map_err(|error| format!("операция {id} не найдена: {error}"))?;
        serde_json::from_str(&text).map_err(|error| format!("журнал {id} повреждён: {error}"))
    }

    /// Последние операции, новые первыми.
    pub fn list_ops(&self, limit: usize) -> Vec<Value> {
        let Ok(read) = fs::read_dir(self.ops_dir()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".json").map(str::to_string)
            })
            .collect();
        names.sort();
        names.reverse();
        names
            .into_iter()
            .take(limit.clamp(1, 100))
            .filter_map(|id| self.read_op(&id).ok())
            .collect()
    }
}

// ─── выполнение ────────────────────────────────────────────────────────────

/// Итог выполненной операции.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Идентификатор операции в журнале (пуст, если ничего не сделано).
    pub op_id: String,
    /// Сколько источников обработано.
    pub done: usize,
    /// Сколько файлов затронуто.
    pub files: u64,
    /// Сколько байт затронуто.
    pub bytes: u64,
    /// Ошибки по источникам.
    pub failed: Vec<String>,
}

/// Скопировать файл или каталог. Назначение не должно существовать.
fn copy_path(from: &Path, to: &Path) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(from).map_err(|error| format!("источник недоступен: {error}"))?;
    if meta.is_dir() {
        let result = copy_dir(from, to);
        if result.is_err() {
            // Назначения до копирования не было: убираем только свой остаток.
            let _ = fs::remove_dir_all(to);
        }
        result
    } else {
        fs::copy(from, to).map(|_| ()).map_err(|error| {
            let _ = fs::remove_file(to);
            format!("копирование не удалось: {error}")
        })
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir(to).map_err(|error| format!("каталог не создан: {error}"))?;
    for entry in fs::read_dir(from)
        .map_err(|error| format!("каталог не читается: {error}"))?
        .flatten()
    {
        let source = from.join(entry.file_name());
        if !is_plain(&source) {
            continue; // ссылки не копируются: итог сверяется и сообщается
        }
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir(&source, &target)?;
        } else {
            fs::copy(&source, &target)
                .map_err(|error| format!("файл {} не скопирован: {error}", shown(&source)))?;
        }
    }
    Ok(())
}

/// Перенести файл или каталог: `rename`, а между дисками — проверенная
/// копия и затем удаление исходника.
fn move_path(from: &Path, to: &Path) -> Result<(), String> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let before = tally(from);
    if before.links > 0 || before.truncated {
        return Err(
            "перенос между дисками невозможен: в каталоге есть ссылки или он слишком велик"
                .to_string(),
        );
    }
    copy_path(from, to)?;
    let after = tally(to);
    if (after.files, after.dirs, after.bytes) != (before.files, before.dirs, before.bytes) {
        let _ = fs::remove_dir_all(to);
        let _ = fs::remove_file(to);
        return Err("копия не совпала с оригиналом; исходник не тронут".to_string());
    }
    if from.is_dir() {
        fs::remove_dir_all(from)
    } else {
        fs::remove_file(from)
    }
    .map_err(|error| format!("копия готова, но исходник не удалён: {error}"))
}

/// Выполнить план. Каждый источник обрабатывается отдельно: сбой одного не
/// отменяет остальные, а записывается в `failed`.
pub fn execute_transfer(store: &Store, plan: &Plan) -> Report {
    let op_id = store.new_op_id();
    let mut report = Report::default();
    let mut entries = Vec::new();
    for (number, item) in plan.items.iter().enumerate() {
        let mut backup: Option<PathBuf> = None;
        if item.replaces {
            match store.trash(&op_id, number, &item.to) {
                Ok(saved) => backup = Some(saved),
                Err(error) => {
                    report.failed.push(format!(
                        "{}: заменяемое не убрано в корзину: {error}",
                        shown(&item.from)
                    ));
                    continue;
                }
            }
        }
        let outcome = match plan.kind {
            OpKind::Copy => copy_path(&item.from, &item.to),
            OpKind::Move => move_path(&item.from, &item.to),
        };
        match outcome {
            Ok(()) => {
                report.done += 1;
                report.files += item.files;
                report.bytes += item.bytes;
                entries.push(json!({
                    "op": if plan.kind == OpKind::Copy { "copy" } else { "move" },
                    "from": item.from.to_string_lossy(),
                    "to": item.to.to_string_lossy(),
                    "backup": backup.as_ref().map(|path| path.to_string_lossy().into_owned()),
                    "dir": item.is_dir,
                }));
            }
            Err(error) => {
                if let Some(saved) = &backup {
                    // Возвращаем то, что убрали ради замены.
                    let _ = move_path(saved, &item.to);
                }
                report
                    .failed
                    .push(format!("{}: {error}", shown(&item.from)));
            }
        }
    }
    if !entries.is_empty() {
        let kind = if plan.kind == OpKind::Copy {
            "copy"
        } else {
            "move"
        };
        match write_record(store, &op_id, kind, entries) {
            Ok(()) => report.op_id = op_id,
            Err(error) => report
                .failed
                .push(format!("журнал: {error}; отмена этой операции недоступна")),
        }
    }
    report
}

fn write_record(store: &Store, op_id: &str, kind: &str, entries: Vec<Value>) -> Result<(), String> {
    store.write_op(&json!({
        "id": op_id,
        "kind": kind,
        "atMs": u64::try_from(now_ms()).unwrap_or(0),
        "entries": entries,
        "undone": false,
    }))
}

/// Убрать пути в корзину.
///
/// # Errors
/// Путь вне корней, корень, ссылка или сама корзина.
pub fn trash_paths(
    write: &Jail,
    store: &Store,
    raw: &[String],
) -> Result<(Plan, Vec<PathBuf>), String> {
    if raw.is_empty() {
        return Err("не указаны пути".to_string());
    }
    if raw.len() > MAX_ITEMS {
        return Err(format!("за одну операцию — не больше {MAX_ITEMS} путей"));
    }
    let mut plan = Plan {
        kind: OpKind::Move,
        items: Vec::new(),
        skipped: Vec::new(),
    };
    let mut paths = Vec::new();
    for text in raw {
        let absolute = write.absolute(text)?;
        if fs::symlink_metadata(&absolute).is_ok_and(|meta| meta.file_type().is_symlink()) {
            plan.skipped
                .push(format!("{text}: ссылки в корзину не убираются"));
            continue;
        }
        let path = write.resolve_existing(text)?;
        if write.is_root(&path) {
            return Err(format!("«{text}» — разрешённый корень, его нельзя убрать"));
        }
        if store.protects(&path) {
            return Err("корзина IXI не убирается в саму себя".to_string());
        }
        let counted = tally(&path);
        plan.items.push(Item {
            from: path.clone(),
            to: store.root().join("items"),
            is_dir: path.is_dir(),
            files: counted.files,
            bytes: counted.bytes,
            replaces: false,
        });
        paths.push(path);
    }
    Ok((plan, paths))
}

/// Выполнить уборку в корзину.
pub fn execute_trash(store: &Store, paths: &[PathBuf]) -> Report {
    let op_id = store.new_op_id();
    let mut report = Report::default();
    let mut entries = Vec::new();
    for (number, path) in paths.iter().enumerate() {
        let counted = tally(path);
        let is_dir = path.is_dir();
        match store.trash(&op_id, number, path) {
            Ok(saved) => {
                report.done += 1;
                report.files += counted.files;
                report.bytes += counted.bytes;
                entries.push(json!({
                    "op": "trash",
                    "from": path.to_string_lossy(),
                    "to": saved.to_string_lossy(),
                    "backup": Value::Null,
                    "dir": is_dir,
                }));
            }
            Err(error) => report.failed.push(format!("{}: {error}", shown(path))),
        }
    }
    if !entries.is_empty() {
        match write_record(store, &op_id, "trash", entries) {
            Ok(()) => report.op_id = op_id,
            Err(error) => report
                .failed
                .push(format!("журнал: {error}; отмена этой операции недоступна")),
        }
    }
    report
}

/// Создать каталог и записать операцию.
pub fn make_dir(write: &Jail, store: &Store, raw: &str) -> Result<(PathBuf, String), String> {
    let target = write.resolve_new(raw)?;
    if store.protects(&target) {
        return Err("в корзине IXI создавать нельзя".to_string());
    }
    fs::create_dir(&target).map_err(|error| format!("каталог не создан: {error}"))?;
    let op_id = store.new_op_id();
    write_record(
        store,
        &op_id,
        "mkdir",
        vec![
            json!({"op": "mkdir", "from": Value::Null, "to": target.to_string_lossy(), "backup": Value::Null, "dir": true}),
        ],
    )?;
    Ok((target, op_id))
}

/// Переименовать в пределах каталога; существующее имя не перезаписывается.
pub fn rename_path(
    write: &Jail,
    store: &Store,
    raw: &str,
    new_name: &str,
) -> Result<(PathBuf, PathBuf, String), String> {
    let absolute = write.absolute(raw)?;
    if fs::symlink_metadata(&absolute).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err("ссылки не переименовываются".to_string());
    }
    let from = write.resolve_existing(raw)?;
    if write.is_root(&from) || store.protects(&from) {
        return Err("этот путь переименовывать нельзя".to_string());
    }
    check_name(OsStr::new(new_name.trim()))?;
    let parent = from
        .parent()
        .ok_or_else(|| "у пути нет каталога".to_string())?;
    let to = parent.join(new_name.trim());
    if fs::symlink_metadata(&to).is_ok() {
        return Err(format!("«{}» уже существует", new_name.trim()));
    }
    fs::rename(&from, &to).map_err(|error| format!("переименование не удалось: {error}"))?;
    let op_id = store.new_op_id();
    write_record(
        store,
        &op_id,
        "move",
        vec![
            json!({"op": "move", "from": from.to_string_lossy(), "to": to.to_string_lossy(), "backup": Value::Null, "dir": to.is_dir()}),
        ],
    )?;
    Ok((from, to, op_id))
}

// ─── отмена ────────────────────────────────────────────────────────────────

fn text_field<'a>(entry: &'a Value, key: &str) -> Option<&'a str> {
    entry.get(key).and_then(Value::as_str)
}

/// Место записи проверено: родитель настоящий и внутри корней.
fn checked_target(write: &Jail, path: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(path);
    if candidate
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err("журнал содержит «..»".to_string());
    }
    let name = candidate
        .file_name()
        .ok_or_else(|| "в журнале путь без имени".to_string())?;
    let parent = candidate
        .parent()
        .ok_or_else(|| "в журнале путь без каталога".to_string())?;
    let real_parent = fs::canonicalize(parent)
        .map_err(|error| format!("каталог из журнала недоступен: {error}"))?;
    if !write.contains(&real_parent) {
        return Err("цель из журнала вне разрешённых каталогов".to_string());
    }
    Ok(real_parent.join(name))
}

/// Отменить операцию: последнюю не отменённую или по идентификатору.
///
/// Возвращает описание сделанного. Отмена копирования убирает копию в
/// корзину, а не стирает.
pub fn undo(write: &Jail, store: &Store, op_id: Option<&str>) -> Result<String, String> {
    let record = match op_id {
        Some(id) => store.read_op(id)?,
        None => store
            .list_ops(100)
            .into_iter()
            .find(|record| record.get("undone").and_then(Value::as_bool) != Some(true))
            .ok_or_else(|| "нет операций, которые можно отменить".to_string())?,
    };
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "в журнале нет id".to_string())?
        .to_string();
    if record.get("undone").and_then(Value::as_bool) == Some(true) {
        return Err(format!("операция {id} уже отменена"));
    }
    let entries = record
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| "в журнале нет записей".to_string())?;
    let undo_id = store.new_op_id();
    let mut restored = 0usize;
    let mut notes = Vec::new();
    for (number, entry) in entries.iter().enumerate().rev() {
        let kind = text_field(entry, "op").unwrap_or_default();
        let result = match kind {
            "mkdir" => {
                let to = checked_target(write, text_field(entry, "to").unwrap_or_default())?;
                fs::remove_dir(&to).map_err(|error| {
                    format!("каталог {} не пуст или недоступен: {error}", shown(&to))
                })
            }
            "copy" => undo_copy(write, store, &undo_id, number, entry),
            "move" => undo_move(write, store, entry),
            "trash" => undo_trash(write, store, entry),
            other => Err(format!("неизвестная запись журнала «{other}»")),
        };
        match result {
            Ok(()) => restored += 1,
            Err(error) => notes.push(error),
        }
    }
    if notes.is_empty() {
        let mut updated = record.clone();
        updated["undone"] = Value::Bool(true);
        store.write_op(&updated)?;
        Ok(format!("операция {id} отменена: {restored} записей"))
    } else {
        Err(format!(
            "операция {id} отменена частично ({restored} из {}): {}",
            entries.len(),
            notes.join("; ")
        ))
    }
}

fn undo_copy(
    write: &Jail,
    store: &Store,
    undo_id: &str,
    number: usize,
    entry: &Value,
) -> Result<(), String> {
    let to = checked_target(write, text_field(entry, "to").unwrap_or_default())?;
    if fs::symlink_metadata(&to).is_ok() {
        store.trash(undo_id, number, &to)?;
    }
    if let Some(backup) = text_field(entry, "backup") {
        restore_from_trash(write, store, backup, &to)?;
    }
    Ok(())
}

fn undo_move(write: &Jail, store: &Store, entry: &Value) -> Result<(), String> {
    let from = checked_target(write, text_field(entry, "from").unwrap_or_default())?;
    let to = checked_target(write, text_field(entry, "to").unwrap_or_default())?;
    if fs::symlink_metadata(&from).is_ok() {
        return Err(format!("{} уже занято: возвращать некуда", shown(&from)));
    }
    if fs::symlink_metadata(&to).is_err() {
        return Err(format!("{} не найдено: возвращать нечего", shown(&to)));
    }
    move_path(&to, &from)?;
    if let Some(backup) = text_field(entry, "backup") {
        restore_from_trash(write, store, backup, &to)?;
    }
    Ok(())
}

fn undo_trash(write: &Jail, store: &Store, entry: &Value) -> Result<(), String> {
    let from = checked_target(write, text_field(entry, "from").unwrap_or_default())?;
    if fs::symlink_metadata(&from).is_ok() {
        return Err(format!("{} уже занято: возвращать некуда", shown(&from)));
    }
    restore_from_trash(
        write,
        store,
        text_field(entry, "to").unwrap_or_default(),
        &from,
    )
}

fn restore_from_trash(
    _write: &Jail,
    store: &Store,
    saved: &str,
    target: &Path,
) -> Result<(), String> {
    let saved = PathBuf::from(saved);
    if saved
        .components()
        .any(|part| matches!(part, Component::ParentDir))
        || !store.protects(&saved)
    {
        return Err("путь корзины из журнала недопустим".to_string());
    }
    if fs::symlink_metadata(&saved).is_err() {
        return Err(format!("{} уже нет в корзине", shown(&saved)));
    }
    move_path(&saved, target)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        jail: Jail,
        store: Store,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        let store = Store::new(root.join("trash"));
        let jail = Jail::new(std::slice::from_ref(&work));
        Fixture {
            _dir: dir,
            root: work,
            jail,
            store,
        }
    }

    fn write(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
    }

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn jail_rejects_outside_traversal_and_bad_names() {
        let fx = fixture();
        assert!(fx.jail.resolve_existing(&s(&fx.root)).is_ok());
        let outside = fx.root.parent().unwrap();
        assert!(fx.jail.resolve_existing(&s(outside)).is_err());
        assert!(fx.jail.resolve_existing(&s(&fx.root.join("../x"))).is_err());
        assert!(fx.jail.resolve_new(&s(&fx.root.join("CON"))).is_err());
        assert!(fx.jail.resolve_new(&s(&fx.root.join("a:b"))).is_err());
        assert!(fx.jail.resolve_new(&s(&fx.root.join("ok.txt"))).is_ok());
        assert!(Jail::default().resolve_existing("x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_out_of_the_root_is_not_followed() {
        let fx = fixture();
        let secret = fx.root.parent().unwrap().join("secret");
        fs::create_dir(&secret).unwrap();
        write(&secret.join("key.txt"), "k");
        std::os::unix::fs::symlink(&secret, fx.root.join("door")).unwrap();
        assert!(fx
            .jail
            .resolve_existing(&s(&fx.root.join("door/key.txt")))
            .is_err());
        assert!(find_by_name(&fx.root, "key", 5, 10).unwrap().is_empty());
        assert_eq!(tally(&fx.root).links, 1);
    }

    #[test]
    fn listing_puts_directories_first_and_filters() {
        let fx = fixture();
        fs::create_dir(fx.root.join("zdir")).unwrap();
        write(&fx.root.join("b.txt"), "bb");
        write(&fx.root.join("a.txt"), "a");
        write(&fx.root.join(".hidden"), "h");
        let (entries, total) = list_dir(&fx.root, SortKey::Name, false, None, false, 50).unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["zdir", "a.txt", "b.txt"]);
        assert_eq!(total, 3);
        let (by_size, _) = list_dir(&fx.root, SortKey::Size, true, None, false, 50).unwrap();
        assert_eq!(by_size[1].name, "b.txt");
        let (found, _) = list_dir(&fx.root, SortKey::Name, false, Some("A.T"), false, 50).unwrap();
        assert_eq!(found.len(), 1);
        let (with_hidden, _) = list_dir(&fx.root, SortKey::Name, false, None, true, 50).unwrap();
        assert_eq!(with_hidden.len(), 4);
    }

    #[test]
    fn copy_then_undo_leaves_the_copy_in_the_trash() {
        let fx = fixture();
        write(&fx.root.join("a.txt"), "data");
        fs::create_dir(fx.root.join("dst")).unwrap();
        let plan = plan_transfer(
            &fx.jail,
            &fx.jail,
            &fx.store,
            OpKind::Copy,
            &[s(&fx.root.join("a.txt"))],
            &s(&fx.root.join("dst")),
            Conflict::Skip,
        )
        .unwrap();
        assert!(!plan.needs_preview());
        let report = execute_transfer(&fx.store, &plan);
        assert_eq!(report.done, 1);
        assert_eq!(
            fs::read_to_string(fx.root.join("dst/a.txt")).unwrap(),
            "data"
        );
        assert!(fx.root.join("a.txt").exists());
        undo(&fx.jail, &fx.store, None).unwrap();
        assert!(!fx.root.join("dst/a.txt").exists());
        assert!(undo(&fx.jail, &fx.store, Some(&report.op_id)).is_err());
    }

    #[test]
    fn move_directory_and_undo_restores_it() {
        let fx = fixture();
        let src = fx.root.join("proj");
        fs::create_dir(&src).unwrap();
        write(&src.join("f.txt"), "1");
        fs::create_dir(fx.root.join("dst")).unwrap();
        let plan = plan_transfer(
            &fx.jail,
            &fx.jail,
            &fx.store,
            OpKind::Move,
            &[s(&src)],
            &s(&fx.root.join("dst")),
            Conflict::Skip,
        )
        .unwrap();
        assert!(plan.needs_preview(), "каталог требует предпросмотра");
        let report = execute_transfer(&fx.store, &plan);
        assert_eq!(report.done, 1);
        assert!(!src.exists());
        assert!(fx.root.join("dst/proj/f.txt").exists());
        undo(&fx.jail, &fx.store, None).unwrap();
        assert!(src.join("f.txt").exists());
    }

    #[test]
    fn conflict_policies_skip_rename_overwrite() {
        let fx = fixture();
        write(&fx.root.join("a.txt"), "new");
        fs::create_dir(fx.root.join("dst")).unwrap();
        write(&fx.root.join("dst/a.txt"), "old");
        let go = |conflict| {
            plan_transfer(
                &fx.jail,
                &fx.jail,
                &fx.store,
                OpKind::Copy,
                &[s(&fx.root.join("a.txt"))],
                &s(&fx.root.join("dst")),
                conflict,
            )
            .unwrap()
        };
        let skip = go(Conflict::Skip);
        assert!(skip.items.is_empty() && skip.skipped.len() == 1);
        let rename = go(Conflict::Rename);
        assert!(rename.items[0].to.ends_with("a (2).txt"));
        let overwrite = go(Conflict::Overwrite);
        assert!(overwrite.needs_preview());
        let report = execute_transfer(&fx.store, &overwrite);
        assert_eq!(report.done, 1);
        assert_eq!(
            fs::read_to_string(fx.root.join("dst/a.txt")).unwrap(),
            "new"
        );
        undo(&fx.jail, &fx.store, None).unwrap();
        assert_eq!(
            fs::read_to_string(fx.root.join("dst/a.txt")).unwrap(),
            "old"
        );
    }

    #[test]
    fn directory_cannot_go_into_itself() {
        let fx = fixture();
        let dir = fx.root.join("d");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("inner")).unwrap();
        let plan = plan_transfer(
            &fx.jail,
            &fx.jail,
            &fx.store,
            OpKind::Copy,
            &[s(&dir)],
            &s(&dir.join("inner")),
            Conflict::Skip,
        )
        .unwrap();
        assert!(plan.items.is_empty());
        assert_eq!(plan.skipped.len(), 1);
    }

    #[test]
    fn roots_and_trash_are_protected() {
        let fx = fixture();
        let moved = plan_transfer(
            &fx.jail,
            &fx.jail,
            &fx.store,
            OpKind::Move,
            &[s(&fx.root)],
            &s(&fx.root),
            Conflict::Skip,
        );
        assert!(moved.is_err());
        assert!(trash_paths(&fx.jail, &fx.store, &[s(&fx.root)]).is_err());
    }

    #[test]
    fn trash_and_undo_round_trip() {
        let fx = fixture();
        let file = fx.root.join("gone.txt");
        write(&file, "bye");
        let (plan, paths) = trash_paths(&fx.jail, &fx.store, &[s(&file)]).unwrap();
        assert!(!plan.needs_preview());
        let report = execute_trash(&fx.store, &paths);
        assert_eq!(report.done, 1);
        assert!(!file.exists());
        undo(&fx.jail, &fx.store, None).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "bye");
    }

    #[test]
    fn mkdir_and_rename_are_undoable() {
        let fx = fixture();
        let (dir, _) = make_dir(&fx.jail, &fx.store, &s(&fx.root.join("new"))).unwrap();
        assert!(dir.is_dir());
        undo(&fx.jail, &fx.store, None).unwrap();
        assert!(!dir.exists());
        write(&fx.root.join("x.txt"), "x");
        let (_, to, _) =
            rename_path(&fx.jail, &fx.store, &s(&fx.root.join("x.txt")), "y.txt").unwrap();
        assert!(to.exists());
        assert!(rename_path(&fx.jail, &fx.store, &s(&to), "a/b").is_err());
        undo(&fx.jail, &fx.store, None).unwrap();
        assert!(fx.root.join("x.txt").exists());
    }

    #[test]
    fn tampered_journal_cannot_escape_the_roots() {
        let fx = fixture();
        let outside = fx.root.parent().unwrap().join("victim");
        fs::create_dir(&outside).unwrap();
        write(&outside.join("f.txt"), "v");
        let id = fx.store.new_op_id();
        fx.store
            .write_op(&json!({
                "id": id, "kind": "trash", "atMs": 0, "undone": false,
                "entries": [{"op": "trash", "from": s(&outside.join("f.txt")), "to": s(&fx.store.root().join("items/x")), "backup": null, "dir": false}],
            }))
            .unwrap();
        assert!(undo(&fx.jail, &fx.store, Some(&id)).is_err());
        assert!(outside.join("f.txt").exists());
    }

    #[test]
    fn name_rules_and_formatting() {
        for bad in [
            "", ".", "..", "a/b", "a:b", "x.", "x ", "NUL", "com1.txt", "lpt9",
        ] {
            assert!(check_name(OsStr::new(bad)).is_err(), "{bad:?}");
        }
        assert!(check_name(OsStr::new("отчёт 2026.docx")).is_ok());
        assert!(check_name(OsStr::new("com0")).is_ok());
        assert_eq!(format_ms(0), "1970-01-01 00:00");
        assert_eq!(format_ms(86_400_000 + 3_660_000), "1970-01-02 01:01");
        assert_eq!(human_size(512), "512 Б");
        assert_eq!(human_size(1536), "1.5 КБ");
    }
}
