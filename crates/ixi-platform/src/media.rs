//! Текущий медиасеанс: что играет прямо сейчас (Windows и Linux).
//!
//! На Windows сведения даёт системный медиаменеджер (SMTC), на Linux — любой
//! плеер с интерфейсом MPRIS через `playerctl`. Если плеера или `playerctl`
//! нет, ответ честный `None`: «ничего не играет или недоступно».

/// Что сейчас воспроизводится.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    /// Название трека или видео.
    pub title: String,
    /// Исполнитель или канал.
    pub artist: String,
    /// Приложение-источник (`chrome.exe`, `spotify`).
    pub app: String,
    /// Идёт ли воспроизведение прямо сейчас.
    pub playing: bool,
}

/// Текущий медиасеанс; `None` — ничего не играет либо источник недоступен.
#[cfg(windows)]
pub fn now_playing() -> Option<NowPlaying> {
    crate::windows::now_playing::now_playing().map(|np| NowPlaying {
        title: np.title,
        artist: np.artist,
        app: np.app,
        playing: np.playing,
    })
}

/// Текущий медиасеанс; `None` — ничего не играет либо источник недоступен.
#[cfg(target_os = "linux")]
pub fn now_playing() -> Option<NowPlaying> {
    use std::time::Duration;

    let args = [
        "metadata".to_string(),
        "--format".to_string(),
        PLAYERCTL_FORMAT.to_string(),
    ];
    let output = crate::exec::run("playerctl", &args, Duration::from_secs(2)).ok()?;
    if output.exit_code != 0 {
        return None;
    }
    parse_playerctl(&output.stdout)
}

/// Текущий медиасеанс; `None` — ничего не играет либо источник недоступен.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn now_playing() -> Option<NowPlaying> {
    None
}

/// Формат вывода `playerctl`: поля через табуляцию.
#[cfg(target_os = "linux")]
const PLAYERCTL_FORMAT: &str = "{{status}}\t{{playerName}}\t{{artist}}\t{{title}}";

/// Разбор вывода `playerctl metadata --format PLAYERCTL_FORMAT`.
///
/// Остановленный плеер и пустой ответ дают `None`: «ничего не играет».
#[cfg(any(target_os = "linux", test))]
fn parse_playerctl(output: &str) -> Option<NowPlaying> {
    let line = output.lines().find(|line| !line.trim().is_empty())?;
    let mut fields = line.splitn(4, '\t');
    let status = fields.next()?.trim();
    let app = fields.next()?.trim().to_string();
    let artist = fields.next()?.trim().to_string();
    let title = fields.next()?.trim().to_string();
    if status.eq_ignore_ascii_case("stopped") || (title.is_empty() && artist.is_empty()) {
        return None;
    }
    Some(NowPlaying {
        title,
        artist,
        app,
        playing: status.eq_ignore_ascii_case("playing"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_playing_track() {
        let np = parse_playerctl("Playing\tspotify\tDaft Punk\tAround the World\n")
            .expect("трек должен разобраться");
        assert_eq!(np.app, "spotify");
        assert_eq!(np.artist, "Daft Punk");
        assert_eq!(np.title, "Around the World");
        assert!(np.playing);
    }

    #[test]
    fn paused_track_is_reported_but_not_playing() {
        let np = parse_playerctl("Paused\tfirefox\t\tКлип\n").expect("пауза");
        assert!(!np.playing);
        assert_eq!(np.title, "Клип");
        assert!(np.artist.is_empty());
    }

    #[test]
    fn stopped_or_empty_means_nothing_is_playing() {
        assert_eq!(parse_playerctl(""), None);
        assert_eq!(parse_playerctl("\n\n"), None);
        assert_eq!(parse_playerctl("Stopped\tmpv\t\t\n"), None);
        assert_eq!(parse_playerctl("Playing\tmpv\t\t\n"), None);
    }

    #[test]
    fn title_may_contain_tabs_without_losing_fields() {
        let np = parse_playerctl("Playing\tvlc\tA\tB\tC").expect("разбор");
        assert_eq!(np.title, "B\tC");
    }
}
