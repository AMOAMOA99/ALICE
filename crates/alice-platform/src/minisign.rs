//! Проверка подписей [minisign](https://jedisct1.github.io/minisign/).
//!
//! Формат minisign прост и проверяется целиком:
//!
//! * файл подписи начинается со строки `untrusted comment:` — её можно
//!   менять, она ни на что не влияет;
//! * следующая строка — base64(`Ed`/`ED` + 8 байт идентификатора ключа +
//!   64 байта подписи Ed25519);
//! * строка `trusted comment:` и ещё одна подпись, которая покрывает первую
//!   подпись вместе с комментарием. Комментарий, в отличие от первого,
//!   подделывать нельзя.
//!
//! Режим `Ed` подписывает сами байты файла, `ED` — их BLAKE2b-512. Поддержаны
//! оба: minisign выбирает режим сам, и отказ от одного из них означал бы, что
//! часть настоящих релизов «не подписана».
//!
//! Проверка построена так, чтобы отказ был безопасным: любая непонятная
//! строка, чужой идентификатор ключа или несовпадение подписи — ошибка, а не
//! «наверное, всё в порядке».

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use ring::signature::{self, UnparsedPublicKey};

use crate::blake2b::blake2b_512;

/// Длина подписи Ed25519.
const SIGNATURE_BYTES: usize = 64;
/// Длина открытого ключа Ed25519.
const KEY_BYTES: usize = 32;
/// Длина идентификатора ключа minisign.
const KEY_ID_BYTES: usize = 8;

/// Почему подпись не принята.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureError {
    /// Файл не является minisign-подписью или ключом.
    Format(String),
    /// Подпись сделана другим ключом, чем вшитый в ALICE.
    WrongKey,
    /// Подпись не сходится с содержимым.
    Mismatch,
}

impl std::fmt::Display for SignatureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Format(reason) => write!(formatter, "некорректная подпись minisign: {reason}"),
            Self::WrongKey => write!(formatter, "подпись сделана другим ключом"),
            Self::Mismatch => write!(
                formatter,
                "подпись не совпадает с содержимым: файл изменён или подпись чужая"
            ),
        }
    }
}

impl std::error::Error for SignatureError {}

/// Открытый ключ minisign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    key_id: [u8; KEY_ID_BYTES],
    key: [u8; KEY_BYTES],
}

impl PublicKey {
    /// Разобрать ключ из файла (или из одной base64-строки).
    ///
    /// Строка `untrusted comment:` пропускается: она не подписана и не несёт
    /// смысла.
    pub fn parse(text: &str) -> Result<Self, SignatureError> {
        let payload = payload_line(text, "untrusted comment:")
            .ok_or_else(|| SignatureError::Format("нет строки с ключом".to_string()))?;
        let bytes = decode(payload, "ключ")?;
        if bytes.len() != 2 + KEY_ID_BYTES + KEY_BYTES {
            return Err(SignatureError::Format(format!(
                "длина ключа {} байт вместо {}",
                bytes.len(),
                2 + KEY_ID_BYTES + KEY_BYTES
            )));
        }
        // Режим подписи (`Ed`/`ED`) задаётся в файле подписи, а не в ключе:
        // один ключ подписывает и с предварительным хешем, и без него. Здесь
        // проверяется только, что поле вообще узнаваемо.
        algorithm(&bytes)?;
        let mut key_id = [0u8; KEY_ID_BYTES];
        key_id.copy_from_slice(&bytes[2..2 + KEY_ID_BYTES]);
        let mut key = [0u8; KEY_BYTES];
        key.copy_from_slice(&bytes[2 + KEY_ID_BYTES..]);
        Ok(Self { key_id, key })
    }

    /// Идентификатор ключа в hex — для журнала и сообщений об ошибке.
    pub fn key_id(&self) -> String {
        self.key_id
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// Подпись minisign вместе с доверенным комментарием.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    prehashed: bool,
    key_id: [u8; KEY_ID_BYTES],
    signature: [u8; SIGNATURE_BYTES],
    trusted_comment: String,
    global: [u8; SIGNATURE_BYTES],
}

impl Signature {
    /// Разобрать файл `.minisig`.
    pub fn parse(text: &str) -> Result<Self, SignatureError> {
        let mut lines = text
            .lines()
            .map(|line| line.trim_end_matches(['\r', '\n']))
            .filter(|line| {
                !line.trim().is_empty() && !line.trim_start().starts_with("untrusted comment:")
            });
        let signature_line = lines
            .next()
            .ok_or_else(|| SignatureError::Format("нет строки с подписью".to_string()))?;
        let trusted_line = lines
            .next()
            .ok_or_else(|| SignatureError::Format("нет строки trusted comment".to_string()))?;
        let global_line = lines
            .next()
            .ok_or_else(|| SignatureError::Format("нет общей подписи комментария".to_string()))?;

        let bytes = decode(signature_line, "подпись")?;
        if bytes.len() != 2 + KEY_ID_BYTES + SIGNATURE_BYTES {
            return Err(SignatureError::Format(format!(
                "длина подписи {} байт вместо {}",
                bytes.len(),
                2 + KEY_ID_BYTES + SIGNATURE_BYTES
            )));
        }
        let prehashed = algorithm(&bytes)?;
        let mut key_id = [0u8; KEY_ID_BYTES];
        key_id.copy_from_slice(&bytes[2..2 + KEY_ID_BYTES]);
        let mut signature = [0u8; SIGNATURE_BYTES];
        signature.copy_from_slice(&bytes[2 + KEY_ID_BYTES..]);

        // Отделяется ровно один пробел-разделитель: остальное — часть
        // комментария, и именно эти байты подписаны общей подписью.
        let rest = trusted_line
            .strip_prefix("trusted comment:")
            .ok_or_else(|| SignatureError::Format("нет строки trusted comment".to_string()))?;
        let trusted_comment = rest.strip_prefix(' ').unwrap_or(rest).to_string();

        let global_bytes = decode(global_line, "общая подпись")?;
        if global_bytes.len() != SIGNATURE_BYTES {
            return Err(SignatureError::Format(format!(
                "длина общей подписи {} байт вместо {SIGNATURE_BYTES}",
                global_bytes.len()
            )));
        }
        let mut global = [0u8; SIGNATURE_BYTES];
        global.copy_from_slice(&global_bytes);

        Ok(Self {
            prehashed,
            key_id,
            signature,
            trusted_comment,
            global,
        })
    }

    /// Доверенный комментарий (подписан вместе с подписью).
    pub fn trusted_comment(&self) -> &str {
        &self.trusted_comment
    }

    /// Проверить подпись по открытому ключу.
    ///
    /// `data` — содержимое файла, а не хеш: режим подписи выбирает сама
    /// подпись. Хеш нужен только для `ED` и считается здесь же.
    pub fn verify(&self, key: &PublicKey, data: &[u8]) -> Result<(), SignatureError> {
        if self.key_id != key.key_id {
            return Err(SignatureError::WrongKey);
        }
        let message = if self.prehashed {
            blake2b_512(data).to_vec()
        } else {
            data.to_vec()
        };
        verify_ed25519(&key.key, &message, &self.signature)?;

        // Вторая подпись покрывает первую подпись и доверенный комментарий:
        // без неё комментарий можно подменить, не тронув файл.
        let mut signed_comment = Vec::with_capacity(SIGNATURE_BYTES + self.trusted_comment.len());
        signed_comment.extend_from_slice(&self.signature);
        signed_comment.extend_from_slice(self.trusted_comment.as_bytes());
        verify_ed25519(&key.key, &signed_comment, &self.global)
    }

    /// Проверить подпись по тексту ключа.
    pub fn verify_with_key_text(&self, key_text: &str, data: &[u8]) -> Result<(), SignatureError> {
        let key = PublicKey::parse(key_text)?;
        self.verify(&key, data)
    }
}

/// Декодировать строку base64.
fn decode(line: &str, what: &str) -> Result<Vec<u8>, SignatureError> {
    BASE64
        .decode(line.trim())
        .map_err(|error| SignatureError::Format(format!("{what}: base64 — {error}")))
}

/// Проверить режим подписи и вернуть `true` для `ED` (с предварительным хешем).
fn algorithm(bytes: &[u8]) -> Result<bool, SignatureError> {
    match (bytes.first(), bytes.get(1)) {
        (Some(b'E'), Some(b'd')) => Ok(false),
        (Some(b'E'), Some(b'D')) => Ok(true),
        _ => Err(SignatureError::Format(
            "неизвестный алгоритм (ожидался Ed или ED)".to_string(),
        )),
    }
}

/// Первая строка, не являющаяся комментарием.
fn payload_line<'a>(text: &'a str, comment_prefix: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with(comment_prefix))
}

/// Проверить Ed25519-подпись.
fn verify_ed25519(
    key: &[u8; KEY_BYTES],
    message: &[u8],
    signature: &[u8; SIGNATURE_BYTES],
) -> Result<(), SignatureError> {
    UnparsedPublicKey::new(&signature::ED25519, &key[..])
        .verify(message, &signature[..])
        .map_err(|_| SignatureError::Mismatch)
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Настоящая пара Ed25519 для тестов подписи: подпись проверяется тем же
    //! кодом, что и в рабочей сборке, а не заглушкой «всё сошлось».

    use super::*;
    use ring::rand::{SecureRandom, SystemRandom};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    /// Случайная пара ключей.
    pub(crate) fn key_pair() -> Ed25519KeyPair {
        let mut seed = [0u8; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .expect("случайные байты");
        Ed25519KeyPair::from_seed_unchecked(&seed).expect("ключ")
    }

    /// Идентификатор ключа: в minisign он выводится из ключа, поэтому у двух
    /// разных пар он разный.
    fn key_id(pair: &Ed25519KeyPair) -> [u8; 8] {
        let mut id = [0u8; 8];
        id.copy_from_slice(&pair.public_key().as_ref()[..8]);
        id
    }

    /// Текст открытого ключа в формате minisign.
    pub(crate) fn public_key_text(pair: &Ed25519KeyPair) -> String {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"Ed");
        bytes.extend_from_slice(&key_id(pair));
        bytes.extend_from_slice(pair.public_key().as_ref());
        format!(
            "untrusted comment: minisign public key\n{}\n",
            BASE64.encode(bytes)
        )
    }

    /// Текст подписи в формате minisign.
    pub(crate) fn signature_text(
        pair: &Ed25519KeyPair,
        data: &[u8],
        prehashed: bool,
        trusted_comment: &str,
    ) -> String {
        let message = if prehashed {
            blake2b_512(data).to_vec()
        } else {
            data.to_vec()
        };
        let signature = pair.sign(&message);
        let mut payload = Vec::new();
        payload.extend_from_slice(if prehashed { b"ED" } else { b"Ed" });
        payload.extend_from_slice(&key_id(pair));
        payload.extend_from_slice(signature.as_ref());

        let mut signed_comment = Vec::new();
        signed_comment.extend_from_slice(signature.as_ref());
        signed_comment.extend_from_slice(trusted_comment.as_bytes());
        let global = pair.sign(&signed_comment);

        format!(
            "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            BASE64.encode(payload),
            BASE64.encode(global.as_ref())
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{key_pair, public_key_text, signature_text};
    use super::*;

    #[test]
    fn legacy_signature_is_accepted() {
        let pair = key_pair();
        let data = b"ALICE update payload";
        let key = PublicKey::parse(&public_key_text(&pair)).expect("ключ");
        let signature =
            Signature::parse(&signature_text(&pair, data, false, "timestamp:0")).expect("подпись");
        signature.verify(&key, data).expect("подпись верна");
        assert_eq!(signature.trusted_comment(), "timestamp:0");
    }

    #[test]
    fn prehashed_signature_is_accepted() {
        let pair = key_pair();
        let data = vec![9u8; 5000];
        let key = PublicKey::parse(&public_key_text(&pair)).expect("ключ");
        let signature =
            Signature::parse(&signature_text(&pair, &data, true, "timestamp:1")).expect("подпись");
        signature.verify(&key, &data).expect("подпись верна");
    }

    #[test]
    fn modified_file_is_rejected() {
        let pair = key_pair();
        let key = PublicKey::parse(&public_key_text(&pair)).expect("ключ");
        let signature =
            Signature::parse(&signature_text(&pair, b"original", false, "t")).expect("подпись");
        assert_eq!(
            signature.verify(&key, b"original!"),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn modified_trusted_comment_is_rejected() {
        let pair = key_pair();
        let key = PublicKey::parse(&public_key_text(&pair)).expect("ключ");
        let text = signature_text(&pair, b"payload", false, "timestamp:0");
        let forged = text.replace("timestamp:0", "timestamp:1");
        let signature = Signature::parse(&forged).expect("подпись");
        assert_eq!(
            signature.verify(&key, b"payload"),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn a_different_key_is_rejected() {
        let signer = key_pair();
        let other = key_pair();
        let key = PublicKey::parse(&public_key_text(&other)).expect("ключ");
        let signature =
            Signature::parse(&signature_text(&signer, b"payload", false, "t")).expect("подпись");
        assert_eq!(
            signature.verify(&key, b"payload"),
            Err(SignatureError::WrongKey)
        );
    }

    #[test]
    fn truncated_sig_file_is_a_format_error() {
        let error = Signature::parse("untrusted comment: x\n").unwrap_err();
        assert!(matches!(error, SignatureError::Format(_)));
    }
}
