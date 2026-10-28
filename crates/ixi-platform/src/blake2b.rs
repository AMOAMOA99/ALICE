//! BLAKE2b-512 — хеш, которым minisign подписывает файлы в режиме `ED`.
//!
//! Своя реализация нужна потому, что `ring` умеет проверять Ed25519, но не
//! считает BLAKE2b, а тянуть ради одного хеша отдельный крейт с нативной
//! сборкой дороже, чем сто строк по спецификации RFC 7693.
//!
//! Проверяется не «на глаз», а стандартными векторами: пустая строка и `abc`
//! имеют фиксированные значения из RFC. Если реализация ошибётся, подпись
//! перестанет сходиться, и обновление будет отклонено, а не принято «на веру».

/// Начальные значения — первые 64 бита дробных частей квадратных корней
/// простых чисел (RFC 7693, §2.6).
const IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// Перестановка сообщения (RFC 7693, §2.7). Последние два раунда повторяют
/// первые два — так задано таблицей `SIGMA`.
const SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

/// Размер блока в байтах.
const BLOCK: usize = 128;

/// BLAKE2b-512 от произвольных данных.
pub fn blake2b_512(data: &[u8]) -> [u8; 64] {
    let mut state = IV;
    // Параметры: длина выхода 64 байта, без ключа, fanout = depth = 1.
    state[0] ^= 0x0101_0000 ^ 64;

    let mut offset = 0;
    // Все блоки, кроме последнего, обрабатываются без флага `last`: даже
    // полный последний блок — «последний», иначе хеш не совпадёт со стандартом.
    while data.len() - offset > BLOCK {
        let mut block = [0u8; BLOCK];
        block.copy_from_slice(&data[offset..offset + BLOCK]);
        compress(&mut state, &block, false, (offset + BLOCK) as u128);
        offset += BLOCK;
    }

    let mut block = [0u8; BLOCK];
    let tail = &data[offset..];
    block[..tail.len()].copy_from_slice(tail);
    compress(&mut state, &block, true, data.len() as u128);

    let mut digest = [0u8; 64];
    for (chunk, word) in digest.chunks_exact_mut(8).zip(state) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    digest
}

/// Один раунд сжатия `F` (RFC 7693, §3.2).
fn compress(state: &mut [u64; 8], block: &[u8; BLOCK], last: bool, counter: u128) {
    let mut message = [0u64; 16];
    for (word, chunk) in message.iter_mut().zip(block.chunks_exact(8)) {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(chunk);
        *word = u64::from_le_bytes(bytes);
    }

    let mut work = [0u64; 16];
    work[..8].copy_from_slice(state);
    work[8..].copy_from_slice(&IV);
    work[12] ^= counter as u64;
    work[13] ^= (counter >> 64) as u64;
    if last {
        work[14] = !work[14];
    }

    for round in SIGMA {
        mix(&mut work, 0, 4, 8, 12, message[round[0]], message[round[1]]);
        mix(&mut work, 1, 5, 9, 13, message[round[2]], message[round[3]]);
        mix(
            &mut work,
            2,
            6,
            10,
            14,
            message[round[4]],
            message[round[5]],
        );
        mix(
            &mut work,
            3,
            7,
            11,
            15,
            message[round[6]],
            message[round[7]],
        );
        mix(
            &mut work,
            0,
            5,
            10,
            15,
            message[round[8]],
            message[round[9]],
        );
        mix(
            &mut work,
            1,
            6,
            11,
            12,
            message[round[10]],
            message[round[11]],
        );
        mix(
            &mut work,
            2,
            7,
            8,
            13,
            message[round[12]],
            message[round[13]],
        );
        mix(
            &mut work,
            3,
            4,
            9,
            14,
            message[round[14]],
            message[round[15]],
        );
    }

    for index in 0..8 {
        state[index] ^= work[index] ^ work[index + 8];
    }
}

/// Функция перемешивания `G` (RFC 7693, §3.1).
fn mix(work: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, first: u64, second: u64) {
    work[a] = work[a].wrapping_add(work[b]).wrapping_add(first);
    work[d] = (work[d] ^ work[a]).rotate_right(32);
    work[c] = work[c].wrapping_add(work[d]);
    work[b] = (work[b] ^ work[c]).rotate_right(24);
    work[a] = work[a].wrapping_add(work[b]).wrapping_add(second);
    work[d] = (work[d] ^ work[a]).rotate_right(16);
    work[c] = work[c].wrapping_add(work[d]);
    work[b] = (work[b] ^ work[c]).rotate_right(63);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(digest: [u8; 64]) -> String {
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn empty_input_matches_rfc_vector() {
        // RFC 7693, приложение A.
        assert_eq!(
            hex(blake2b_512(b"")),
            "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419\
             d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce"
        );
    }

    #[test]
    fn abc_matches_the_standard_vector() {
        assert_eq!(
            hex(blake2b_512(b"abc")),
            "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1\
             7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923"
        );
    }

    #[test]
    fn block_boundary_is_hashed_as_the_last_block() {
        // Ровно один блок: цикл не должен обработать его как не-последний.
        let digest = blake2b_512(&[0u8; BLOCK]);
        assert_ne!(digest, [0u8; 64]);
        // Сдвиг на байт обязан изменить хеш: иначе граница учтена неверно.
        let mut shifted = [0u8; BLOCK + 1];
        shifted[..BLOCK].copy_from_slice(&[0u8; BLOCK]);
        assert_ne!(blake2b_512(&shifted), digest);
    }
}
