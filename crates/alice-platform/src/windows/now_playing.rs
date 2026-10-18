//! Текущий медиасеанс Windows (SMTC): что реально играет в системе.
//!
//! Используется системный `GlobalSystemMediaTransportControlsSessionManager`:
//! он отдаёт то же, что видит виджет громкости Windows — браузер, плеер,
//! YouTube и т. п. Если сеансов нет, возвращается `None`, а интерфейс
//! показывает честное «ничего не играет», а не выдуманный трек.

#![cfg(windows)]

use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;

/// Сведения о текущем воспроизведении.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NowPlaying {
    /// Название трека или видео.
    pub title: String,
    /// Исполнитель / канал.
    pub artist: String,
    /// Приложение-источник (например, `chrome.exe`).
    pub app: String,
    /// Идёт ли воспроизведение прямо сейчас.
    pub playing: bool,
}

impl NowPlaying {
    /// Короткая строка для интерфейса.
    pub fn summary(&self) -> String {
        if self.title.is_empty() {
            return "Ничего не играет".to_string();
        }
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} — {}", self.artist, self.title)
        }
    }
}

/// Запросить текущий медиасеанс.
///
/// Вызов синхронный и лёгкий, но обращается к системе: в интерфейсе он
/// выполняется в фоновом потоке, чтобы не влиять на частоту кадров.
pub fn now_playing() -> Option<NowPlaying> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .ok()?
        .join()
        .ok()?;
    let session = manager.GetCurrentSession().ok()?;
    let info = session.GetPlaybackInfo().ok()?;
    let status = info.PlaybackStatus().ok()?;
    // 4 = Playing в GlobalSystemMediaTransportControlsSessionPlaybackStatus.
    let playing = status.0 == 4;
    let app = session
        .SourceAppUserModelId()
        .map(|id| short_app(&id.to_string()))
        .unwrap_or_default();
    let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = properties
        .Title()
        .map(|v| v.to_string())
        .unwrap_or_default();
    let artist = properties
        .Artist()
        .map(|v| v.to_string())
        .unwrap_or_default();
    if title.is_empty() && artist.is_empty() {
        return None;
    }
    Some(NowPlaying {
        title,
        artist,
        app,
        playing,
    })
}

/// `Mozilla.Chrome` → `chrome`; длинные AUMID читаются плохо.
fn short_app(id: &str) -> String {
    let lowered = id.to_ascii_lowercase();
    for known in ["chrome", "msedge", "firefox", "spotify", "vlc", "wmplayer"] {
        if lowered.contains(known) {
            return known.to_string();
        }
    }
    if let Some(last) = id.split('!').next_back() {
        let trimmed = last.rsplit('.').next().unwrap_or(last);
        if !trimmed.is_empty() {
            return trimmed.to_ascii_lowercase();
        }
    }
    id.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_hides_empty_fields() {
        let empty = NowPlaying::default();
        assert_eq!(empty.summary(), "Ничего не играет");
        let only_title = NowPlaying {
            title: "Трек".into(),
            ..Default::default()
        };
        assert_eq!(only_title.summary(), "Трек");
        let full = NowPlaying {
            title: "Трек".into(),
            artist: "Артист".into(),
            ..Default::default()
        };
        assert_eq!(full.summary(), "Артист — Трек");
    }

    #[test]
    fn short_app_recognises_browsers_and_players() {
        assert_eq!(short_app("Mozilla.Chrome_12345!App"), "chrome");
        assert_eq!(
            short_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "spotify"
        );
    }
}
