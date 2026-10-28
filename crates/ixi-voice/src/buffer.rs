//! Буферизация звука: нарезка на кадры и предыстория перед началом речи.

use std::collections::VecDeque;

use crate::error::{Result, VoiceError};

/// Режет поток PCM на кадры фиксированной длины.
///
/// Микрофон отдаёт порции произвольного размера; VAD и распознавание ожидают
/// кадры постоянной длины. Разделитель хранит остаток между вызовами, поэтому
/// ни один отсчёт не теряется и не дублируется.
#[derive(Clone, Debug)]
pub struct FrameSplitter {
    frame_len: usize,
    buffer: Vec<i16>,
}

impl FrameSplitter {
    /// Новый разделитель. Длина кадра — в отсчётах.
    pub fn new(frame_len: usize) -> Result<Self> {
        if frame_len == 0 {
            return Err(VoiceError::Invalid(
                "длина кадра должна быть больше нуля".into(),
            ));
        }
        Ok(Self {
            frame_len,
            buffer: Vec::with_capacity(frame_len * 2),
        })
    }

    /// Длина кадра в отсчётах.
    pub fn frame_len(&self) -> usize {
        self.frame_len
    }

    /// Добавить звук и получить все полные кадры.
    pub fn push(&mut self, samples: &[i16], out: &mut Vec<Vec<i16>>) {
        self.buffer.extend_from_slice(samples);
        while self.buffer.len() >= self.frame_len {
            out.push(self.buffer.drain(..self.frame_len).collect());
        }
    }

    /// Забрать неполный последний кадр (при завершении записи).
    pub fn finish(&mut self) -> Option<Vec<i16>> {
        if self.buffer.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut self.buffer))
    }
}

/// Кольцевой буфер предыстории.
///
/// Нужен, чтобы не потерять первые слоги: VAD замечает речь через 200 мс после
/// её начала, и без предыстории распознаватель получил бы обрезанную фразу.
#[derive(Clone, Debug)]
pub struct PreRoll {
    capacity: usize,
    data: VecDeque<i16>,
}

impl PreRoll {
    /// Буфер на `capacity` отсчётов (например, 500 мс).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            data: VecDeque::with_capacity(capacity),
        }
    }

    /// Добавить звук, вытесняя самое старое.
    pub fn push(&mut self, samples: &[i16]) {
        if self.capacity == 0 {
            return;
        }
        self.data.extend(samples.iter().copied());
        while self.data.len() > self.capacity {
            self.data.pop_front();
        }
    }

    /// Сколько отсчётов сейчас хранится.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Буфер пуст?
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Забрать всё содержимое по порядку и очистить буфер.
    pub fn take_all(&mut self) -> Vec<i16> {
        self.data.drain(..).collect()
    }

    /// Очистить.
    pub fn clear(&mut self) {
        self.data.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_keeps_remainder_between_calls() {
        let mut splitter = FrameSplitter::new(4).expect("разделитель");
        let mut frames = Vec::new();
        splitter.push(&[1, 2, 3], &mut frames);
        assert!(frames.is_empty());
        splitter.push(&[4, 5, 6, 7, 8, 9], &mut frames);
        assert_eq!(frames, vec![vec![1, 2, 3, 4], vec![5, 6, 7, 8]]);
        assert_eq!(splitter.finish(), Some(vec![9]));

        splitter.push(&[10, 11, 12, 13], &mut frames);
        assert_eq!(frames[2], vec![10, 11, 12, 13]);
    }

    #[test]
    fn splitter_rejects_zero_frame() {
        assert!(FrameSplitter::new(0).is_err());
    }

    #[test]
    fn preroll_keeps_only_the_tail() {
        let mut preroll = PreRoll::new(5);
        preroll.push(&[1, 2, 3]);
        assert_eq!(preroll.len(), 3);
        preroll.push(&[4, 5, 6, 7]);
        assert_eq!(preroll.take_all(), vec![3, 4, 5, 6, 7]);
        assert!(preroll.is_empty());

        let mut empty = PreRoll::new(0);
        empty.push(&[1, 2, 3]);
        assert!(empty.is_empty());
    }
}
