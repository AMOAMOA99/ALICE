//! Минимальная обработка WAV для озвучки: обрезка тишины и плавные стыки.
//!
//! Модель добавляет тишину по краям каждого фрагмента. При озвучке по
//! предложениям эти «хвосты» складываются в слышимые паузы, поэтому
//! фрагменты обрезаются до первой и последней громкой точки (с запасом),
//! а к краям применяется короткий фейд, чтобы не было щелчков.
//!
//! Поддерживается только PCM16 — именно его отдаёт Silero. Для остальных
//! форматов данные возвращаются без изменений: молча портить звук нельзя.

/// Порог тишины по умолчанию, дБFS.
pub const DEFAULT_SILENCE_DBFS: f32 = -45.0;

/// Запас перед началом речи, мс.
pub const GUARD_HEAD_MS: u32 = 30;

/// Запас после последнего громкого сэмпла, мс.
///
/// Хвост Silero (~240 мс) — это естественное затухание фразы. Срезать его
/// полностью нельзя: речь обрывается, и голос звучит роботом.
pub const GUARD_TAIL_MS: u32 = 200;

/// Длина фейда, мс.
pub const FADE_MS: u32 = 5;

/// Сведения о WAV-файле.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    /// Частота дискретизации.
    pub sample_rate: u32,
    /// Число каналов.
    pub channels: u16,
    /// Разрядность.
    pub bits: u16,
    /// Смещение данных в файле.
    pub data_offset: usize,
    /// Длина данных в байтах.
    pub data_len: usize,
}

/// Разобрать заголовок WAV. Возвращает `None`, если это не PCM WAV.
pub fn wav_info(bytes: &[u8]) -> Option<WavInfo> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut position = 12usize;
    let mut info: Option<WavInfo> = None;
    while position.checked_add(8)? <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]) as usize;
        let body = position + 8;
        if id == b"fmt " && size >= 16 && body + 16 <= bytes.len() {
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            info = Some(WavInfo {
                sample_rate,
                channels,
                bits,
                data_offset: 0,
                data_len: 0,
            });
        } else if id == b"data" {
            if let Some(mut found) = info {
                found.data_offset = body;
                found.data_len = size.min(bytes.len().saturating_sub(body));
                return Some(found);
            }
        }
        position = body.checked_add(size)?;
        if size % 2 == 1 {
            position += 1;
        }
    }
    None
}

/// Длительность WAV в миллисекундах.
pub fn duration_ms(bytes: &[u8]) -> Option<u64> {
    let info = wav_info(bytes)?;
    let frame = usize::from(info.channels) * usize::from(info.bits / 8);
    if frame == 0 || info.sample_rate == 0 {
        return None;
    }
    Some((info.data_len as u64) * 1000 / (u64::from(info.sample_rate) * frame as u64))
}

/// Обрезать тишину по краям и сгладить стыки.
///
/// Возвращает новый WAV. Если формат не PCM16, данных нет или вокруг нет
/// тишины, возвращается исходный буфер.
pub fn trim_silence(wav: &[u8], threshold_dbfs: f32) -> Vec<u8> {
    let Some(info) = wav_info(wav) else {
        return wav.to_vec();
    };
    if info.bits != 16 || info.channels == 0 || info.data_len < 2 {
        return wav.to_vec();
    }
    let channels = usize::from(info.channels);
    let frame_bytes = channels * 2;
    let frames = info.data_len / frame_bytes;
    if frames == 0 {
        return wav.to_vec();
    }
    let threshold = (32768.0 * 10f32.powf(threshold_dbfs / 20.0)).round() as i32;
    let samples: Vec<i16> = (0..frames)
        .map(|frame| {
            let offset = info.data_offset + frame * frame_bytes;
            i16::from_le_bytes([wav[offset], wav[offset + 1]])
        })
        .collect();

    let head_guard = (u64::from(info.sample_rate) * u64::from(GUARD_HEAD_MS) / 1000) as usize;
    let tail_guard = (u64::from(info.sample_rate) * u64::from(GUARD_TAIL_MS) / 1000) as usize;
    let first = samples
        .iter()
        .position(|sample| i32::from(*sample).abs() > threshold);
    let last = samples
        .iter()
        .rposition(|sample| i32::from(*sample).abs() > threshold);
    let (Some(first), Some(last)) = (first, last) else {
        return wav.to_vec();
    };
    let start = first.saturating_sub(head_guard);
    let end = (last + tail_guard + 1).min(frames);
    if start == 0 && end == frames {
        return wav.to_vec();
    }

    let fade_frames =
        ((u64::from(info.sample_rate) * u64::from(FADE_MS) / 1000) as usize).min((end - start) / 2);
    let mut trimmed: Vec<i16> = samples[start..end].to_vec();
    if fade_frames > 0 {
        for index in 0..fade_frames {
            let factor = index as f32 / fade_frames as f32;
            let head = index * channels;
            let tail = (trimmed.len() - channels) - index * channels;
            for channel in 0..channels {
                trimmed[head + channel] = (f32::from(trimmed[head + channel]) * factor) as i16;
                trimmed[tail + channel] = (f32::from(trimmed[tail + channel]) * factor) as i16;
            }
        }
    }

    let mut data = Vec::with_capacity(trimmed.len() * 2);
    for sample in &trimmed {
        data.extend_from_slice(&sample.to_le_bytes());
    }
    let mut output = Vec::with_capacity(wav.len().min(info.data_offset) + data.len());
    output.extend_from_slice(&wav[..info.data_offset]);
    output.extend_from_slice(&data);
    let data_len = data.len() as u32;
    let riff_len = (output.len() - 8) as u32;
    if output.len() < 8 {
        return wav.to_vec();
    }
    output[4..8].copy_from_slice(&riff_len.to_le_bytes());
    let size_offset = info.data_offset - 4;
    output[size_offset..size_offset + 4].copy_from_slice(&data_len.to_le_bytes());
    output
}

/// Во сколько раз растягивать речь по умолчанию: 1.02 — на 2 % медленнее.
///
/// Замедление сильнее 5 % делает голос старее и добавляет хрипцу: режем
/// только самые заметные «провалы» темпа, а не перестраиваем речь.
pub const DEFAULT_STRETCH: f32 = 1.02;

/// Шаг синтеза, мс (половина окна — перекрытие 50 %).
const STRETCH_HOP_MS: u32 = 15;

/// Растянуть речь по времени, не меняя высоту голоса.
///
/// Это не ресемплинг: `rate` у Silero меняет и темп, и тембр (голос «тяжелеет»),
/// поэтому темп правится после синтеза методом WSOLA — перекрытием похожих
/// участков сигнала. Обрабатывается только моно PCM16 (выход Silero); остальное
/// возвращается без изменений.
///
/// `factor` — во сколько раз длиннее станет звук: `1.08` = на 8 % медленнее.
pub fn stretch_wav(wav: &[u8], factor: f32) -> Vec<u8> {
    let Some(info) = wav_info(wav) else {
        return wav.to_vec();
    };
    if info.bits != 16 || info.channels != 1 || info.data_len < 128 {
        return wav.to_vec();
    }
    if !(0.5..=2.0).contains(&factor) || (factor - 1.0).abs() < 0.005 {
        return wav.to_vec();
    }
    let samples: Vec<i16> = (0..info.data_len / 2)
        .map(|index| {
            let offset = info.data_offset + index * 2;
            i16::from_le_bytes([wav[offset], wav[offset + 1]])
        })
        .collect();
    let stretched = wsola(&samples, info.sample_rate, factor);
    write_pcm16(wav, &info, &stretched)
}

/// Сдвинуть высоту голоса, сохранив длительность.
///
/// Сначала сигнал читается быстрее или медленнее (меняются и тон, и форманты),
/// затем WSOLA возвращает прежнюю длину. Плюс делает тембр моложе и звонче,
/// минус — старше и ниже. Только моно PCM16; остальное — без изменений.
pub fn pitch_wav(wav: &[u8], semitones: f32) -> Vec<u8> {
    let Some(info) = wav_info(wav) else {
        return wav.to_vec();
    };
    if info.bits != 16 || info.channels != 1 || info.data_len < 128 {
        return wav.to_vec();
    }
    if !(-12.0..=12.0).contains(&semitones) || semitones.abs() < 0.05 {
        return wav.to_vec();
    }
    let samples: Vec<i16> = (0..info.data_len / 2)
        .map(|index| {
            let offset = info.data_offset + index * 2;
            i16::from_le_bytes([wav[offset], wav[offset + 1]])
        })
        .collect();
    let ratio = 2f32.powf(semitones / 12.0);
    let resampled_len = ((samples.len() as f32) / ratio).round().max(2.0) as usize;
    let mut resampled = Vec::with_capacity(resampled_len);
    for index in 0..resampled_len {
        let position = index as f32 * ratio;
        let base = position.floor() as usize;
        let fraction = position - base as f32;
        let first = f32::from(samples[base.min(samples.len() - 1)]);
        let second = f32::from(samples[(base + 1).min(samples.len() - 1)]);
        resampled.push((first + (second - first) * fraction).clamp(-32768.0, 32767.0) as i16);
    }
    let factor = samples.len() as f32 / resampled_len as f32;
    let restored = wsola(&resampled, info.sample_rate, factor);
    write_pcm16(wav, &info, &restored)
}

fn write_pcm16(original: &[u8], info: &WavInfo, samples: &[i16]) -> Vec<u8> {
    let mut data = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        data.extend_from_slice(&sample.to_le_bytes());
    }
    let mut output = Vec::with_capacity(info.data_offset + data.len());
    output.extend_from_slice(&original[..info.data_offset]);
    output.extend_from_slice(&data);
    let riff_len = (output.len() - 8) as u32;
    let data_len = data.len() as u32;
    output[4..8].copy_from_slice(&riff_len.to_le_bytes());
    let size_offset = info.data_offset - 4;
    output[size_offset..size_offset + 4].copy_from_slice(&data_len.to_le_bytes());
    output
}

fn wsola(input: &[i16], sample_rate: u32, factor: f32) -> Vec<i16> {
    let hop = ((sample_rate as f32 * STRETCH_HOP_MS as f32 / 1000.0).round() as usize).max(16);
    let window = hop * 2;
    if input.len() <= window * 2 {
        return input.to_vec();
    }
    let hop_in = ((hop as f32) / factor).round().max(1.0) as usize;
    let search = ((sample_rate as f32 * 0.010).round() as usize).max(4);
    let max_start = input.len() - window;
    let target_len = ((input.len() as f32) * factor).round() as usize;
    let mut accumulator = vec![0f32; target_len + window];
    let mut weight = vec![0f32; target_len + window];
    let window_fn: Vec<f32> = (0..window)
        .map(|index| (((index as f32) + 0.5) * std::f32::consts::PI / window as f32).sin())
        .collect();

    let mut previous = 0usize;
    let mut output_pos = 0usize;
    let mut frame = 0usize;
    while output_pos < target_len {
        let nominal = ((frame as f32) * (hop_in as f32)).round() as usize;
        if nominal > max_start {
            break;
        }
        let start = if frame == 0 {
            0
        } else {
            let target = (previous + hop).min(max_start);
            best_shift(input, nominal, target, window, search, max_start)
        };
        for index in 0..window {
            let value = f32::from(input[start + index]) * window_fn[index];
            accumulator[output_pos + index] += value;
            weight[output_pos + index] += window_fn[index] * window_fn[index];
        }
        previous = start;
        output_pos += hop;
        frame += 1;
    }

    let mut result: Vec<i16> = (0..target_len)
        .map(|index| {
            if weight[index] > 1e-4 {
                (accumulator[index] / weight[index]).clamp(-32768.0, 32767.0) as i16
            } else {
                0
            }
        })
        .collect();
    let fade = ((sample_rate as f32 * FADE_MS as f32 / 1000.0) as usize).min(target_len / 4);
    let last = result.len();
    for offset in 0..fade {
        let factor = offset as f32 / fade as f32;
        result[last - 1 - offset] = (f32::from(result[last - 1 - offset]) * factor) as i16;
    }
    result
}

/// Положение самого похожего участка вокруг `nominal`.
fn best_shift(
    input: &[i16],
    nominal: usize,
    target: usize,
    window: usize,
    search: usize,
    max_start: usize,
) -> usize {
    let low = nominal.saturating_sub(search);
    let high = (nominal + search).min(max_start);
    let mut best = nominal.min(high);
    let mut best_score = i64::MIN;
    let mut start = low;
    while start <= high {
        let score = correlation(
            &input[start..start + window],
            &input[target..target + window],
        );
        if score > best_score {
            best_score = score;
            best = start;
        }
        start += 4;
    }
    let refine_low = best.saturating_sub(4).max(low);
    let refine_high = (best + 4).min(high);
    for start in refine_low..=refine_high {
        let score = correlation(
            &input[start..start + window],
            &input[target..target + window],
        );
        if score > best_score {
            best_score = score;
            best = start;
        }
    }
    best
}

fn correlation(left: &[i16], right: &[i16]) -> i64 {
    left.iter()
        .zip(right)
        .step_by(2)
        .map(|(a, b)| i64::from(*a) * i64::from(*b))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Собрать WAV: тишина, тон, тишина.
    fn wav_with_silence(silence_frames: usize, tone_frames: usize) -> Vec<u8> {
        let sample_rate = 16_000u32;
        let mut data = Vec::new();
        for _ in 0..silence_frames {
            data.extend_from_slice(&0i16.to_le_bytes());
        }
        for index in 0..tone_frames {
            let value = if index % 2 == 0 { 8000i16 } else { -8000 };
            data.extend_from_slice(&value.to_le_bytes());
        }
        for _ in 0..silence_frames {
            data.extend_from_slice(&0i16.to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        wav
    }

    #[test]
    fn trims_leading_and_trailing_silence() {
        let wav = wav_with_silence(16_000, 8_000);
        let trimmed = trim_silence(&wav, DEFAULT_SILENCE_DBFS);
        assert!(trimmed.len() < wav.len());
        let before = duration_ms(&wav).unwrap_or(0);
        let after = duration_ms(&trimmed).unwrap_or(u64::MAX);
        assert!(after < before);
        // Запас 30 мс спереди и 200 мс сзади: примерно 500 + 230 мс.
        assert!((720..=740).contains(&after), "после обрезки: {after} мс");
    }

    #[test]
    fn keeps_wav_without_silence() {
        let wav = wav_with_silence(0, 8_000);
        let trimmed = trim_silence(&wav, DEFAULT_SILENCE_DBFS);
        assert_eq!(trimmed.len(), wav.len());
    }

    #[test]
    fn rejects_non_wav_without_panic() {
        assert!(wav_info(b"not a wav").is_none());
        assert_eq!(
            trim_silence(b"not a wav", DEFAULT_SILENCE_DBFS),
            b"not a wav"
        );
    }

    #[test]
    fn duration_matches_frames() {
        let wav = wav_with_silence(16_000, 16_000);
        assert_eq!(duration_ms(&wav), Some(3_000));
    }

    fn tone_wav(sample_rate: u32, seconds: f32) -> Vec<u8> {
        let frames = (sample_rate as f32 * seconds) as usize;
        let mut data = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * index as f32 / sample_rate as f32;
            let value = (phase.sin() * 9000.0) as i16;
            data.extend_from_slice(&value.to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        wav
    }

    fn zero_crossings(wav: &[u8]) -> usize {
        let info = wav_info(wav).unwrap();
        let samples: Vec<i16> = (0..info.data_len / 2)
            .map(|index| {
                let offset = info.data_offset + index * 2;
                i16::from_le_bytes([wav[offset], wav[offset + 1]])
            })
            .collect();
        samples
            .windows(2)
            .filter(|pair| (pair[0] >= 0) != (pair[1] >= 0))
            .count()
    }

    #[test]
    fn stretch_slows_down_without_changing_pitch() {
        let wav = tone_wav(16_000, 1.0);
        let stretched = stretch_wav(&wav, 1.08);
        let before = duration_ms(&wav).unwrap();
        let after = duration_ms(&stretched).unwrap();
        assert!(
            (1_070..=1_090).contains(&after),
            "длительность после растяжения: {after} мс (было {before})"
        );
        let crossings_before = zero_crossings(&wav);
        let crossings_after = zero_crossings(&stretched);
        let ratio = crossings_after as f32 / crossings_before as f32;
        // Тон 440 Гц остаётся 440 Гц: число переходов растёт вместе с длиной.
        assert!(
            (ratio - 1.08).abs() < 0.06,
            "высота тона изменилась: отношение переходов {ratio:.3}"
        );
    }

    #[test]
    fn stretch_keeps_silence_silent() {
        let wav = wav_with_silence(8_000, 0);
        let stretched = stretch_wav(&wav, 1.08);
        let info = wav_info(&stretched).unwrap();
        let data = &stretched[info.data_offset..info.data_offset + info.data_len];
        assert!(data.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn stretch_ignores_stereo_and_unity_factor() {
        let wav = tone_wav(16_000, 0.5);
        assert_eq!(stretch_wav(&wav, 1.0), wav);
        let mut stereo = wav.clone();
        stereo[22] = 2; // число каналов в fmt-блоке
        assert_eq!(stretch_wav(&stereo, 1.08), stereo);
    }

    #[test]
    fn pitch_shift_changes_height_not_duration() {
        let wav = tone_wav(16_000, 1.0);
        let before = duration_ms(&wav).unwrap();
        let lower = pitch_wav(&wav, -12.0);
        let higher = pitch_wav(&wav, 12.0);
        for shifted in [&lower, &higher] {
            let after = duration_ms(shifted).unwrap();
            assert!(
                (after as i64 - before as i64).abs() <= 5,
                "длительность изменилась: {after} против {before} мс"
            );
        }
        let base = zero_crossings(&wav) as f32;
        let low_ratio = zero_crossings(&lower) as f32 / base;
        let high_ratio = zero_crossings(&higher) as f32 / base;
        assert!(
            (low_ratio - 0.5).abs() < 0.1,
            "тон не понизился: {low_ratio:.3}"
        );
        assert!(
            (high_ratio - 2.0).abs() < 0.3,
            "тон не повысился: {high_ratio:.3}"
        );
    }
}
