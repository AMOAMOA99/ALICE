//! Чтение метаданных GGUF: архитектура, число слоёв, токенизатор.
//!
//! Нужен не «на глаз», а по факту:
//!
//! * число слоёв — чтобы считать `-ngl` (сколько слоёв выгрузить на GPU) по
//!   реально свободной VRAM, а не по среднему «вес / 32»;
//! * словарь токенизатора — чтобы проверить, что draft-модель совместима с
//!   основной по токенам. Совпадение имён моделей этого не гарантирует:
//!   у Qwen3 и Qwen3.5 разные словари, и llama.cpp просто не построит
//!   draft-дерево.
//!
//! Формат GGUF описан в `ggml/include/gguf.h`: magic, версия, число тензоров,
//! число пар метаданных, пары (ключ, значение), затем описание тензоров.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// Метаданные GGUF, которые нужны для запуска.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufInfo {
    /// Архитектура (`qwen35`, `qwen3`, `qwen2`…).
    pub architecture: String,
    /// Число слоёв (блоков) модели.
    pub block_count: u32,
    /// Число токенов в словаре, если указано.
    pub vocab_size: Option<u32>,
    /// Число пар метаданных.
    pub metadata_pairs: u64,
    /// Геометрия KV-кэша: число KV-голов и размерность головы.
    ///
    /// Нужна, чтобы оценить занимаемый VRAM честно, а не «по среднему».
    pub kv_geometry: Option<KvGeometry>,
}

impl GgufInfo {
    /// Модели одного семейства делят словарь: архитектура и размер словаря
    /// должны совпадать, иначе draft-модель непригодна.
    pub fn shares_vocabulary(&self, other: &GgufInfo) -> bool {
        if self.architecture != other.architecture {
            return false;
        }
        match (self.vocab_size, other.vocab_size) {
            (Some(left), Some(right)) => left == right,
            // Если размер словаря не объявлен, судим по архитектуре:
            // это тот же токенизатор по построению.
            _ => true,
        }
    }
}

/// Геометрия KV-кэша, прочитанная из метаданных GGUF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvGeometry {
    /// Число слоёв (блоков) модели.
    pub layers: u32,
    /// Число голов KV (меньше числа голов внимания при GQA).
    pub kv_heads: u32,
    /// Размерность одной головы.
    pub head_dim: u32,
}

/// Ошибка чтения GGUF.
#[derive(Debug)]
pub enum GgufError {
    /// Файл не открылся.
    Io(std::io::Error),
    /// Это не GGUF (плохой magic) или файл обрезан.
    Format(String),
}

impl std::fmt::Display for GgufError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "ошибка чтения файла: {error}"),
            Self::Format(message) => write!(f, "некорректный GGUF: {message}"),
        }
    }
}

impl std::error::Error for GgufError {}

impl From<std::io::Error> for GgufError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Прочитать метаданные GGUF-файла.
///
/// Читаются только пары метаданных и описание тензоров — веса не трогаются,
/// поэтому файл в 5 ГБ читается за миллисекунды.
pub fn read_gguf_info(path: &Path) -> Result<GgufInfo, GgufError> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);

    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(GgufError::Format("не magic GGUF".to_string()));
    }

    let _version = read_u32(&mut reader)?;
    let tensor_count = read_u64(&mut reader)?;
    let metadata_count = read_u64(&mut reader)?;

    let mut metadata: BTreeMap<String, MetaValue> = BTreeMap::new();
    for _ in 0..metadata_count {
        let key = read_string(&mut reader)?;
        let value = read_value(&mut reader)?;
        metadata.insert(key, value);
    }

    // Описание тензоров: имя, размерности, тип, смещение.
    let mut max_block: i64 = -1;
    for _ in 0..tensor_count {
        let name = read_string(&mut reader)?;
        let n_dims = read_u32(&mut reader)?;
        for _ in 0..n_dims {
            let _ = read_u64(&mut reader)?;
        }
        let _ = read_u32(&mut reader)?; // тип
        let _ = read_u64(&mut reader)?; // смещение
        if let Some(rest) = name.strip_prefix("blk.") {
            if let Some(index) = rest
                .split('.')
                .next()
                .and_then(|part| part.parse::<i64>().ok())
            {
                max_block = max_block.max(index);
            }
        }
    }

    let architecture = match metadata.get("general.architecture") {
        Some(MetaValue::String(value)) => value.clone(),
        _ => String::new(),
    };

    // Размер словаря: у разных сборок ключ называется по-разному.
    let vocab_size = [
        "tokenizer.ggml.tokens.length",
        "tokenizer.ggml.tokens.count",
    ]
    .iter()
    .find_map(|key| match metadata.get(*key) {
        Some(MetaValue::U32(value)) => Some(*value),
        Some(MetaValue::U64(value)) => Some(*value as u32),
        _ => None,
    })
    .or_else(|| {
        // Запасной путь: посчитать имена токенов в метаданных.
        match metadata.get("tokenizer.ggml.tokens") {
            Some(MetaValue::Array(items)) => Some(items.len() as u32),
            _ => None,
        }
    });

    let block_count = if max_block >= 0 {
        max_block as u32 + 1
    } else {
        0
    };
    let kv_geometry = read_kv_geometry(&metadata, &architecture, block_count);

    Ok(GgufInfo {
        architecture,
        block_count,
        vocab_size,
        metadata_pairs: metadata_count,
        kv_geometry,
    })
}

/// Прочитать геометрию KV-кэша из метаданных.
///
/// Ключи зависят от архитектуры и пишутся с её префиксом:
/// `qwen3.attention.head_count_kv`, `qwen3.attention.head_count`,
/// `qwen3.embedding_length`. Размерность головы берётся из
/// `attention.key_length`, если он объявлен, иначе считается как
/// `embedding_length / head_count`.
///
/// Если хотя бы одного из этих чисел нет, геометрия неизвестна: выдумывать
/// её по «типичной GQA-конфигурации» значило бы считать VRAM по вранью.
fn read_kv_geometry(
    metadata: &BTreeMap<String, MetaValue>,
    architecture: &str,
    block_count: u32,
) -> Option<KvGeometry> {
    if architecture.is_empty() {
        return None;
    }
    let kv_heads = read_u32_meta(metadata, &format!("{architecture}.attention.head_count_kv"))?;
    let head_count = read_u32_meta(metadata, &format!("{architecture}.attention.head_count"))?;
    let embedding_length = read_u32_meta(metadata, &format!("{architecture}.embedding_length"))?;
    // Размерность головы: явный `attention.key_length`, иначе —
    // `embedding_length / head_count`. Нулевое число голов даёт `None`
    // (деления на ноль нет), и геометрия остаётся неизвестной.
    let head_dim = read_u32_meta(metadata, &format!("{architecture}.attention.key_length"))
        .or_else(|| embedding_length.checked_div(head_count))?;

    if kv_heads == 0 || head_dim == 0 || block_count == 0 {
        return None;
    }
    Some(KvGeometry {
        layers: block_count,
        kv_heads,
        head_dim,
    })
}

/// Прочитать беззнаковое 32-битное значение метаданных по ключу.
fn read_u32_meta(metadata: &BTreeMap<String, MetaValue>, key: &str) -> Option<u32> {
    match metadata.get(key) {
        Some(MetaValue::U32(value)) => Some(*value),
        Some(MetaValue::U64(value)) => Some(*value as u32),
        Some(MetaValue::I32(value)) if *value >= 0 => Some(*value as u32),
        Some(MetaValue::I64(value)) if *value >= 0 => Some(*value as u32),
        _ => None,
    }
}

/// Значение метаданных GGUF.
#[derive(Debug, Clone, PartialEq)]
pub enum MetaValue {
    /// Беззнаковое 32-битное.
    U32(u32),
    /// Беззнаковое 64-битное.
    U64(u64),
    /// Знаковое 32-битное.
    I32(i32),
    /// Знаковое 64-битное.
    I64(i64),
    /// Число с плавающей точкой (32 бита).
    F32(f32),
    /// Число с плавающей точкой (64 бита).
    F64(f64),
    /// Логическое значение.
    Bool(bool),
    /// Строка.
    String(String),
    /// Массив значений.
    Array(Vec<MetaValue>),
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, GgufError> {
    let mut buffer = [0u8; 4];
    reader.read_exact(&mut buffer)?;
    Ok(u32::from_le_bytes(buffer))
}

fn read_u16<R: Read>(reader: &mut R) -> Result<u16, GgufError> {
    let mut buffer = [0u8; 2];
    reader.read_exact(&mut buffer)?;
    Ok(u16::from_le_bytes(buffer))
}

fn read_u8<R: Read>(reader: &mut R) -> Result<u8, GgufError> {
    let mut buffer = [0u8; 1];
    reader.read_exact(&mut buffer)?;
    Ok(buffer[0])
}

fn read_i8<R: Read>(reader: &mut R) -> Result<i8, GgufError> {
    Ok(read_u8(reader)? as i8)
}

fn read_i16<R: Read>(reader: &mut R) -> Result<i16, GgufError> {
    Ok(read_u16(reader)? as i16)
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, GgufError> {
    let mut buffer = [0u8; 8];
    reader.read_exact(&mut buffer)?;
    Ok(u64::from_le_bytes(buffer))
}

fn read_i32<R: Read>(reader: &mut R) -> Result<i32, GgufError> {
    Ok(read_u32(reader)? as i32)
}

fn read_i64<R: Read>(reader: &mut R) -> Result<i64, GgufError> {
    Ok(read_u64(reader)? as i64)
}

fn read_f32<R: Read>(reader: &mut R) -> Result<f32, GgufError> {
    Ok(f32::from_le_bytes(read_u32(reader)?.to_le_bytes()))
}

fn read_f64<R: Read>(reader: &mut R) -> Result<f64, GgufError> {
    Ok(f64::from_le_bytes(read_u64(reader)?.to_le_bytes()))
}

/// Логическое значение.
///
/// В GGUF `bool` занимает **один байт**, а не четыре: `gguf.h` объявляет
/// `GGUF_TYPE_BOOL` как однобайтовый тип. Чтение четырёх байт сдвигает
/// разбор потока метаданных на три байта, и после первой такой пары
/// дальнейшие ключи читаются как мусор — вплоть до попытки выделить
/// гигабайты памяти под «длину строки».
fn read_bool<R: Read>(reader: &mut R) -> Result<bool, GgufError> {
    Ok(read_u8(reader)? != 0)
}

/// Максимальная длина строки в метаданных GGUF (16 МиБ).
///
/// Это не «смешной запас», а граница, за которой файл считается битым:
/// без неё испорченная длина приводит к попытке выделить гигабайты памяти
/// и обрыву процесса вместо понятной ошибки.
const MAX_STRING_LEN: u64 = 16 * 1024 * 1024;

fn read_string<R: Read>(reader: &mut R) -> Result<String, GgufError> {
    let length = read_u64(reader)?;
    if length > MAX_STRING_LEN {
        return Err(GgufError::Format(format!(
            "неправдоподобная длина строки {length}"
        )));
    }
    let mut buffer = vec![0u8; length as usize];
    reader.read_exact(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

/// Значение метаданных по типу GGUF.
///
/// Нумерация типов (ggml/include/gguf.h):
/// 0 — uint8, 1 — int8, 2 — uint16, 3 — int16, 4 — uint32, 5 — int32,
/// 6 — float32, 7 — bool, 8 — string, 9 — array, 10 — uint64, 11 — int64,
/// 12 — float64.
fn read_value<R: Read>(reader: &mut R) -> Result<MetaValue, GgufError> {
    let vtype = read_u32(reader)?;
    read_typed_value(reader, vtype)
}

fn read_array<R: Read>(reader: &mut R) -> Result<Vec<MetaValue>, GgufError> {
    let vtype = read_u32(reader)?;
    let length = read_u64(reader)? as usize;
    // Массив строк токенизатора бывает длинным, но не безразмерным.
    if length > 1_000_000 {
        return Err(GgufError::Format(format!(
            "неправдоподобная длина массива {length}"
        )));
    }
    let mut items = Vec::with_capacity(length.min(1024));
    for _ in 0..length {
        items.push(read_typed_value(reader, vtype)?);
    }
    Ok(items)
}

fn read_typed_value<R: Read>(reader: &mut R, vtype: u32) -> Result<MetaValue, GgufError> {
    Ok(match vtype {
        0 => MetaValue::U32(read_u8(reader)? as u32),
        1 => MetaValue::I32(read_i8(reader)? as i32),
        2 => MetaValue::U32(read_u16(reader)? as u32),
        3 => MetaValue::I32(read_i16(reader)? as i32),
        4 => MetaValue::U32(read_u32(reader)?),
        5 => MetaValue::I32(read_i32(reader)?),
        6 => MetaValue::F32(read_f32(reader)?),
        7 => MetaValue::Bool(read_bool(reader)?),
        8 => MetaValue::String(read_string(reader)?),
        9 => MetaValue::Array(read_array(reader)?),
        10 => MetaValue::U64(read_u64(reader)?),
        11 => MetaValue::I64(read_i64(reader)?),
        12 => MetaValue::F64(read_f64(reader)?),
        other => {
            return Err(GgufError::Format(format!(
                "неизвестный тип значения {other}"
            )))
        }
    })
}

/// Записать минимальный валидный GGUF: заголовок, метаданные, описание
/// тензоров. Нужен в тестах, чтобы проверить разбор настоящего формата,
/// а не «файла с именем gguf».
pub fn write_test_gguf(
    path: &Path,
    architecture: &str,
    _blocks: u32,
    vocab: u32,
) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = File::create(path)?;
    file.write_all(b"GGUF")?;
    file.write_all(&3u32.to_le_bytes())?; // версия
    file.write_all(&0u64.to_le_bytes())?; // число тензоров
    file.write_all(&2u64.to_le_bytes())?; // число пар метаданных

    // general.architecture
    file.write_all(&("general.architecture".len() as u64).to_le_bytes())?;
    file.write_all(b"general.architecture")?;
    file.write_all(&8u32.to_le_bytes())?; // тип: строка
    file.write_all(&(architecture.len() as u64).to_le_bytes())?;
    file.write_all(architecture.as_bytes())?;

    // tokenizer.ggml.tokens.length
    file.write_all(&("tokenizer.ggml.tokens.length".len() as u64).to_le_bytes())?;
    file.write_all(b"tokenizer.ggml.tokens.length")?;
    file.write_all(&4u32.to_le_bytes())?; // тип: uint32
    file.write_all(&vocab.to_le_bytes())?;

    Ok(())
}

/// Записать GGUF с логической парой метаданных — как в моделях Qwen3.
#[cfg(test)]
fn write_test_gguf_with_bool(
    path: &Path,
    architecture: &str,
    _blocks: u32,
    vocab: u32,
) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = File::create(path)?;
    file.write_all(b"GGUF")?;
    file.write_all(&3u32.to_le_bytes())?;
    file.write_all(&0u64.to_le_bytes())?; // тензоры
    file.write_all(&3u64.to_le_bytes())?; // пары метаданных

    file.write_all(&("general.architecture".len() as u64).to_le_bytes())?;
    file.write_all(b"general.architecture")?;
    file.write_all(&8u32.to_le_bytes())?;
    file.write_all(&(architecture.len() as u64).to_le_bytes())?;
    file.write_all(architecture.as_bytes())?;

    file.write_all(&("tokenizer.ggml.tokens.length".len() as u64).to_le_bytes())?;
    file.write_all(b"tokenizer.ggml.tokens.length")?;
    file.write_all(&4u32.to_le_bytes())?;
    file.write_all(&vocab.to_le_bytes())?;

    // Логическая пара: тип 7, значение — ОДИН байт.
    file.write_all(&("tokenizer.ggml.add_bos_token".len() as u64).to_le_bytes())?;
    file.write_all(b"tokenizer.ggml.add_bos_token")?;
    file.write_all(&7u32.to_le_bytes())?;
    file.write_all(&[0u8])?;

    Ok(())
}

/// Записать GGUF с заведомо неправдоподобной длиной строки.
#[cfg(test)]
fn write_test_gguf_with_huge_string(path: &Path) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = File::create(path)?;
    file.write_all(b"GGUF")?;
    file.write_all(&3u32.to_le_bytes())?;
    file.write_all(&0u64.to_le_bytes())?;
    file.write_all(&1u64.to_le_bytes())?;

    file.write_all(&12u64.to_le_bytes())?; // длина ключа
    file.write_all(b"general.arch")?;
    file.write_all(&8u32.to_le_bytes())?; // тип значения: строка
    file.write_all(&(u64::MAX / 4).to_le_bytes())?; // длина строки — мусор
    Ok(())
}

/// Записать GGUF с архитектурой, словарём, геометрией KV и слоями.
///
/// Нужен тестам чтения метаданных: без настоящих ключей
/// `attention.head_count_kv` геометрия KV была бы «неизвестна», и оценка
/// VRAM молча обнулилась бы.
#[cfg(test)]
fn write_test_gguf_with_kv(
    path: &Path,
    architecture: &str,
    blocks: u32,
    vocab: u32,
    kv_heads: u32,
    head_count: u32,
    embedding_length: u32,
) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = File::create(path)?;
    file.write_all(b"GGUF")?;
    file.write_all(&3u32.to_le_bytes())?; // версия
    file.write_all(&(blocks as u64).to_le_bytes())?; // число тензоров
    file.write_all(&5u64.to_le_bytes())?; // число пар метаданных

    let write_string_meta = |file: &mut File, key: &str, value: &str| -> std::io::Result<()> {
        file.write_all(&(key.len() as u64).to_le_bytes())?;
        file.write_all(key.as_bytes())?;
        file.write_all(&8u32.to_le_bytes())?; // тип: строка
        file.write_all(&(value.len() as u64).to_le_bytes())?;
        file.write_all(value.as_bytes())
    };
    let write_u32_meta = |file: &mut File, key: &str, value: u32| -> std::io::Result<()> {
        file.write_all(&(key.len() as u64).to_le_bytes())?;
        file.write_all(key.as_bytes())?;
        file.write_all(&4u32.to_le_bytes())?; // тип: uint32
        file.write_all(&value.to_le_bytes())
    };

    write_string_meta(&mut file, "general.architecture", architecture)?;
    write_u32_meta(&mut file, "tokenizer.ggml.tokens.length", vocab)?;
    write_u32_meta(
        &mut file,
        &format!("{architecture}.attention.head_count_kv"),
        kv_heads,
    )?;
    write_u32_meta(
        &mut file,
        &format!("{architecture}.attention.head_count"),
        head_count,
    )?;
    write_u32_meta(
        &mut file,
        &format!("{architecture}.embedding_length"),
        embedding_length,
    )?;

    // Тензоры нужны только ради номеров блоков: по ним считается число слоёв.
    for index in 0..blocks {
        let name = format!("blk.{index}.attn_norm.weight");
        file.write_all(&(name.len() as u64).to_le_bytes())?;
        file.write_all(name.as_bytes())?;
        file.write_all(&1u32.to_le_bytes())?; // размерностей
        file.write_all(&1u64.to_le_bytes())?; // размер
        file.write_all(&0u32.to_le_bytes())?; // тип
        file.write_all(&0u64.to_le_bytes())?; // смещение
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_file_is_reported_as_format_error() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("broken.gguf");
        std::fs::write(&path, b"NOTGGUF-xxxx").expect("файл");
        let error = read_gguf_info(&path).expect_err("не GGUF");
        assert!(matches!(error, GgufError::Format(_)));
    }

    #[test]
    fn truncated_file_is_reported_as_format_error() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("short.gguf");
        std::fs::write(&path, b"GGUF\x03\x00\x00\x00").expect("файл");
        let error = read_gguf_info(&path).expect_err("обрезан");
        assert!(matches!(error, GgufError::Io(_)));
    }

    #[test]
    fn architecture_and_vocabulary_are_read_from_metadata() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("model.gguf");
        write_test_gguf(&path, "qwen35", 32, 248_320).expect("запись");
        let info = read_gguf_info(&path).expect("разбор");
        assert_eq!(info.architecture, "qwen35");
        assert_eq!(info.vocab_size, Some(248_320));
    }

    /// Регрессия: `bool` в GGUF занимает один байт.
    ///
    /// Если читать четыре байта, поток метаданных сдвигается на три байта,
    /// и следующие ключи читаются как мусор. Именно так в моделях Qwen3
    /// ломался разбор: ключ `tokenizer.ggml.add_bos_token` — логический.
    #[test]
    fn boolean_metadata_is_one_byte_and_does_not_shift_the_stream() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("bool.gguf");
        write_test_gguf_with_bool(&path, "qwen3", 36, 151_936).expect("запись");
        let info = read_gguf_info(&path).expect("разбор");
        assert_eq!(info.architecture, "qwen3");
        assert_eq!(info.vocab_size, Some(151_936));
        assert_eq!(info.metadata_pairs, 3);
    }

    /// Регрессия: испорченная длина строки не должна приводить к попытке
    /// выделить гигабайты памяти (был обрыв процесса вместо ошибки).
    #[test]
    fn absurd_string_length_is_reported_instead_of_allocating() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("huge.gguf");
        write_test_gguf_with_huge_string(&path).expect("запись");
        let error = read_gguf_info(&path).expect_err("битая длина");
        match error {
            GgufError::Format(message) => {
                assert!(message.contains("длина строки"), "непонятно: {message}");
            }
            other => panic!("ожидался Format, получено {other:?}"),
        }
    }

    /// Геометрия KV читается из метаданных: без неё оценка VRAM молча
    /// обнулилась бы, и «экономия» была бы выдуманной.
    #[test]
    fn kv_geometry_is_read_from_metadata() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("model.gguf");
        // 36 слоёв, 8 KV-голов, 32 головы внимания, embedding 4096 → head_dim 128.
        write_test_gguf_with_kv(&path, "qwen3", 36, 151_936, 8, 32, 4096).expect("запись");
        let info = read_gguf_info(&path).expect("разбор");
        let geometry = info.kv_geometry.expect("геометрия");
        assert_eq!(geometry.layers, 36);
        assert_eq!(geometry.kv_heads, 8);
        assert_eq!(geometry.head_dim, 128);
    }

    /// Без метаданных геометрии — «неизвестно», а не догадка.
    #[test]
    fn kv_geometry_is_absent_without_metadata() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("model.gguf");
        write_test_gguf(&path, "qwen3", 36, 151_936).expect("запись");
        let info = read_gguf_info(&path).expect("разбор");
        assert!(info.kv_geometry.is_none());
    }

    #[test]
    fn models_of_the_same_family_share_the_vocabulary() {
        let dir = tempfile::tempdir().expect("каталог");
        let big = dir.path().join("big.gguf");
        let small = dir.path().join("small.gguf");
        let other = dir.path().join("other.gguf");
        write_test_gguf(&big, "qwen35", 32, 248_320).expect("запись");
        write_test_gguf(&small, "qwen35", 32, 248_320).expect("запись");
        write_test_gguf(&other, "qwen3", 36, 151_936).expect("запись");

        let big_info = read_gguf_info(&big).expect("разбор");
        let small_info = read_gguf_info(&small).expect("разбор");
        let other_info = read_gguf_info(&other).expect("разбор");

        assert!(big_info.shares_vocabulary(&small_info));
        assert!(!big_info.shares_vocabulary(&other_info));
    }
}
