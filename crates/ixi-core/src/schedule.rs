//! Расписания: когда в следующий раз сработает задание и что делать с
//! пропущенными срабатываниями.
//!
//! Модуль чистый: время приходит аргументом, базы и ОС здесь нет. Поэтому
//! всё, что решает «сработать сейчас или пропустить», проверяется тестами
//! без часов и без файловой системы. Хранение, захват заданий и выполнение
//! действий живут выше (`ixi-memory`, `ixi-desktop-core`): планировщик в
//! проекте один, и этот модуль его арифметика, а не второй планировщик.
//!
//! # Формат триггера (JSON)
//!
//! | `kind` | поля |
//! |---|---|
//! | `at` | `atMs` — момент в мс Unix-времени (UTC) |
//! | `every` | `intervalMs` (не менее 10 с), `anchorMs` (необязательно) |
//! | `daily` | `time` — `"HH:MM"`, `utcOffsetMin` — смещение местного времени |
//! | `weekly` | `days` — `["mon",…,"sun"]`, `time`, `utcOffsetMin` |
//!
//! Местное время задаётся смещением от UTC, снятым в момент создания
//! расписания. При переходе на летнее время смещение придётся обновить:
//! модуль не угадывает правила часовых поясов и честно считает по заданному
//! смещению.

use serde_json::Value;

/// Миллисекунд в минуте.
pub const MS_MINUTE: i64 = 60_000;
/// Миллисекунд в сутках.
pub const MS_DAY: i64 = 86_400_000;
/// Наименьший допустимый интервал `every`: защита от «горячего» цикла.
pub const MIN_INTERVAL_MS: i64 = 10_000;
/// Предел числа срабатываний, которые просматриваются за один вызов.
const MAX_SCAN: usize = 2_048;
/// Наибольшее по модулю смещение часового пояса, минут (UTC±14:00).
const MAX_OFFSET_MIN: i64 = 14 * 60;

/// Когда срабатывает задание.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// Один раз в заданный момент.
    At {
        /// Момент срабатывания, мс (UTC).
        at_ms: i64,
    },
    /// Через равные промежутки от якоря.
    Every {
        /// Интервал, мс.
        interval_ms: i64,
        /// Якорь отсчёта, мс (UTC).
        anchor_ms: i64,
    },
    /// Каждый день в одно и то же местное время.
    Daily {
        /// Минута суток по местному времени (0..1440).
        minute_of_day: i64,
        /// Смещение местного времени от UTC, минут.
        utc_offset_min: i64,
    },
    /// В выбранные дни недели в одно и то же местное время.
    Weekly {
        /// Маска дней: бит 0 — понедельник, бит 6 — воскресенье.
        weekdays: u8,
        /// Минута суток по местному времени (0..1440).
        minute_of_day: i64,
        /// Смещение местного времени от UTC, минут.
        utc_offset_min: i64,
    },
}

/// Что делать с срабатываниями, пропущенными, пока ПК был выключен.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissedPolicy {
    /// Выполнить только то, что опоздало не больше допуска; остальное пропустить.
    Skip,
    /// Выполнить один раз (последнее пропущенное), не считая опоздания.
    RunOnce,
    /// Выполнить до `max` последних пропущенных по порядку.
    CatchUp {
        /// Сколько срабатываний наверстать, не меньше 1.
        max: u32,
    },
}

impl MissedPolicy {
    /// Разобрать из строки базы: `skip`, `run_once`, `catch_up:N`.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "skip" => Ok(Self::Skip),
            "run_once" => Ok(Self::RunOnce),
            other => match other.strip_prefix("catch_up:") {
                Some(number) => {
                    let max: u32 = number
                        .parse()
                        .map_err(|_| format!("неверное число в политике: {other}"))?;
                    if (1..=100).contains(&max) {
                        Ok(Self::CatchUp { max })
                    } else {
                        Err("catch_up допускает от 1 до 100 срабатываний".to_string())
                    }
                }
                None => Err(format!("неизвестная политика пропусков: {other}")),
            },
        }
    }

    /// Запись для базы.
    pub fn as_text(self) -> String {
        match self {
            Self::Skip => "skip".to_string(),
            Self::RunOnce => "run_once".to_string(),
            Self::CatchUp { max } => format!("catch_up:{max}"),
        }
    }
}

/// Итог разбора пропущенных срабатываний.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunPlan {
    /// Моменты (по расписанию), для которых действие нужно выполнить сейчас.
    pub run_at: Vec<i64>,
    /// Сколько срабатываний пропущено.
    pub missed: usize,
    /// Следующее срабатывание; `None` — расписание закончилось.
    pub next: Option<i64>,
    /// Просмотр оборван по пределу: простой был очень долгим.
    pub truncated: bool,
}

impl Trigger {
    /// Разобрать описание триггера из JSON.
    ///
    /// # Errors
    /// Неизвестный `kind`, не хватает поля, значение вне допустимых границ.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "триггер должен быть объектом".to_string())?;
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "у триггера нет поля kind".to_string())?;
        let number = |key: &str| object.get(key).and_then(Value::as_i64);
        match kind {
            "at" => Ok(Self::At {
                at_ms: number("atMs").ok_or_else(|| "at: нет atMs".to_string())?,
            }),
            "every" => {
                let interval_ms =
                    number("intervalMs").ok_or_else(|| "every: нет intervalMs".to_string())?;
                if interval_ms < MIN_INTERVAL_MS {
                    return Err(format!(
                        "every: интервал меньше {} с",
                        MIN_INTERVAL_MS / 1000
                    ));
                }
                Ok(Self::Every {
                    interval_ms,
                    anchor_ms: number("anchorMs").unwrap_or(0),
                })
            }
            "daily" => Ok(Self::Daily {
                minute_of_day: parse_time(object.get("time"))?,
                utc_offset_min: parse_offset(object.get("utcOffsetMin"))?,
            }),
            "weekly" => {
                let days = object
                    .get("days")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "weekly: нет списка days".to_string())?;
                let mut weekdays = 0u8;
                for day in days {
                    let name = day.as_str().unwrap_or_default();
                    let bit = weekday_bit(name)
                        .ok_or_else(|| format!("weekly: неизвестный день «{name}»"))?;
                    weekdays |= 1 << bit;
                }
                if weekdays == 0 {
                    return Err("weekly: не выбран ни один день".to_string());
                }
                Ok(Self::Weekly {
                    weekdays,
                    minute_of_day: parse_time(object.get("time"))?,
                    utc_offset_min: parse_offset(object.get("utcOffsetMin"))?,
                })
            }
            other => Err(format!("неизвестный вид триггера: {other}")),
        }
    }

    /// Повторяется ли расписание.
    pub fn is_recurring(&self) -> bool {
        !matches!(self, Self::At { .. })
    }

    /// Первое срабатывание **строго после** `after_ms`.
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        match *self {
            Self::At { at_ms } => (at_ms > after_ms).then_some(at_ms),
            Self::Every {
                interval_ms,
                anchor_ms,
            } => {
                if after_ms < anchor_ms {
                    return Some(anchor_ms);
                }
                let steps = (after_ms - anchor_ms) / interval_ms + 1;
                anchor_ms.checked_add(steps.checked_mul(interval_ms)?)
            }
            Self::Daily {
                minute_of_day,
                utc_offset_min,
            } => next_local(after_ms, minute_of_day, utc_offset_min, u8::MAX),
            Self::Weekly {
                weekdays,
                minute_of_day,
                utc_offset_min,
            } => next_local(after_ms, minute_of_day, utc_offset_min, weekdays),
        }
    }

    /// Первое срабатывание **не раньше** `from_ms`.
    pub fn first_from(&self, from_ms: i64) -> Option<i64> {
        self.next_after(from_ms.saturating_sub(1))
    }

    /// Короткое описание для интерфейса.
    pub fn describe(&self) -> String {
        match *self {
            Self::At { .. } => "один раз".to_string(),
            Self::Every { interval_ms, .. } => {
                if interval_ms % MS_DAY == 0 {
                    format!("каждые {} сут.", interval_ms / MS_DAY)
                } else if interval_ms % (60 * MS_MINUTE) == 0 {
                    format!("каждые {} ч", interval_ms / (60 * MS_MINUTE))
                } else if interval_ms % MS_MINUTE == 0 {
                    format!("каждые {} мин", interval_ms / MS_MINUTE)
                } else {
                    format!("каждые {} с", interval_ms / 1000)
                }
            }
            Self::Daily { minute_of_day, .. } => {
                format!("каждый день в {}", format_time(minute_of_day))
            }
            Self::Weekly {
                weekdays,
                minute_of_day,
                ..
            } => format!(
                "по дням ({}) в {}",
                weekday_names(weekdays),
                format_time(minute_of_day)
            ),
        }
    }
}

/// Решить, что выполнить сейчас для задания, срок которого `scheduled_ms`
/// уже наступил (`scheduled_ms <= now_ms`).
///
/// `grace_ms` — допуск для политики [`MissedPolicy::Skip`]: опоздание не
/// больше допуска считается обычным срабатыванием, а не пропуском.
pub fn plan_runs(
    trigger: &Trigger,
    scheduled_ms: i64,
    now_ms: i64,
    policy: MissedPolicy,
    grace_ms: i64,
) -> RunPlan {
    let mut due = Vec::new();
    let mut cursor = Some(scheduled_ms);
    let mut truncated = false;
    while let Some(moment) = cursor {
        if moment > now_ms {
            break;
        }
        if due.len() >= MAX_SCAN {
            truncated = true;
            break;
        }
        due.push(moment);
        cursor = trigger.next_after(moment);
    }
    let next = if trigger.is_recurring() {
        trigger.next_after(now_ms)
    } else {
        None
    };
    let run_at: Vec<i64> = match policy {
        MissedPolicy::Skip => due
            .last()
            .copied()
            .filter(|last| now_ms.saturating_sub(*last) <= grace_ms)
            .into_iter()
            .collect(),
        MissedPolicy::RunOnce => due.last().copied().into_iter().collect(),
        MissedPolicy::CatchUp { max } => {
            let keep = usize::try_from(max).unwrap_or(usize::MAX).max(1);
            let skip = due.len().saturating_sub(keep);
            due[skip..].to_vec()
        }
    };
    RunPlan {
        missed: due.len().saturating_sub(run_at.len()),
        run_at,
        next,
        truncated,
    }
}

/// Следующее местное срабатывание в выбранные дни; `weekdays` — маска.
fn next_local(after_ms: i64, minute_of_day: i64, utc_offset_min: i64, weekdays: u8) -> Option<i64> {
    let offset_ms = utc_offset_min * MS_MINUTE;
    let local_after = after_ms.checked_add(offset_ms)?;
    let first_day = local_after.div_euclid(MS_DAY);
    for step in 0..=7 {
        let day = first_day + step;
        // 1970-01-01 — четверг; понедельник = 0.
        let weekday = (day + 3).rem_euclid(7);
        if weekdays & (1 << weekday) == 0 {
            continue;
        }
        let candidate = day
            .checked_mul(MS_DAY)?
            .checked_add(minute_of_day * MS_MINUTE)?
            .checked_sub(offset_ms)?;
        if candidate > after_ms {
            return Some(candidate);
        }
    }
    None
}

fn parse_time(value: Option<&Value>) -> Result<i64, String> {
    let text = value
        .and_then(Value::as_str)
        .ok_or_else(|| "нет поля time (HH:MM)".to_string())?;
    let (hours, minutes) = text
        .split_once(':')
        .ok_or_else(|| format!("время «{text}» не в формате HH:MM"))?;
    let hours: i64 = hours
        .parse()
        .map_err(|_| format!("часы «{hours}» не число"))?;
    let minutes: i64 = minutes
        .parse()
        .map_err(|_| format!("минуты «{minutes}» не число"))?;
    if !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
        return Err(format!("время «{text}» вне 00:00–23:59"));
    }
    Ok(hours * 60 + minutes)
}

fn parse_offset(value: Option<&Value>) -> Result<i64, String> {
    let offset = value
        .and_then(Value::as_i64)
        .ok_or_else(|| "нет поля utcOffsetMin".to_string())?;
    if offset.abs() > MAX_OFFSET_MIN {
        return Err("utcOffsetMin вне UTC±14:00".to_string());
    }
    Ok(offset)
}

fn weekday_bit(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().as_str() {
        "mon" => Some(0),
        "tue" => Some(1),
        "wed" => Some(2),
        "thu" => Some(3),
        "fri" => Some(4),
        "sat" => Some(5),
        "sun" => Some(6),
        _ => None,
    }
}

fn weekday_names(mask: u8) -> String {
    const NAMES: [&str; 7] = ["пн", "вт", "ср", "чт", "пт", "сб", "вс"];
    NAMES
        .iter()
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_time(minute_of_day: i64) -> String {
    format!("{:02}:{:02}", minute_of_day / 60, minute_of_day % 60)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use serde_json::json;

    const H: i64 = 60 * MS_MINUTE;

    #[test]
    fn daily_picks_today_or_tomorrow() {
        let t = Trigger::parse(&json!({"kind":"daily","time":"09:00","utcOffsetMin":0})).unwrap();
        assert_eq!(t.next_after(0), Some(9 * H));
        assert_eq!(t.next_after(9 * H), Some(MS_DAY + 9 * H));
    }

    #[test]
    fn daily_respects_the_utc_offset() {
        // 01:00 в UTC+3 — это 22:00 UTC предыдущих суток.
        let t = Trigger::parse(&json!({"kind":"daily","time":"01:00","utcOffsetMin":180})).unwrap();
        assert_eq!(t.next_after(0), Some(MS_DAY - 2 * H));
    }

    #[test]
    fn weekly_finds_the_next_selected_day() {
        // 1970-01-01 — четверг; ближайший понедельник — 5 января.
        let t = Trigger::parse(
            &json!({"kind":"weekly","days":["mon"],"time":"10:00","utcOffsetMin":0}),
        )
        .unwrap();
        assert_eq!(t.next_after(0), Some(4 * MS_DAY + 10 * H));
        let both = Trigger::parse(
            &json!({"kind":"weekly","days":["thu","mon"],"time":"10:00","utcOffsetMin":0}),
        )
        .unwrap();
        assert_eq!(both.next_after(0), Some(10 * H));
    }

    #[test]
    fn every_steps_from_the_anchor() {
        let t = Trigger::parse(&json!({"kind":"every","intervalMs":60000})).unwrap();
        assert_eq!(t.next_after(-5), Some(0));
        assert_eq!(t.next_after(0), Some(60_000));
        assert_eq!(t.next_after(59_999), Some(60_000));
        assert_eq!(t.next_after(60_000), Some(120_000));
    }

    #[test]
    fn at_fires_only_in_the_future() {
        let t = Trigger::At { at_ms: 1_000 };
        assert_eq!(t.next_after(999), Some(1_000));
        assert_eq!(t.next_after(1_000), None);
        assert!(!t.is_recurring());
    }

    #[test]
    fn first_from_includes_the_boundary() {
        let t = Trigger::At { at_ms: 1_000 };
        assert_eq!(t.first_from(1_000), Some(1_000));
    }

    #[test]
    fn rejects_bad_triggers() {
        for bad in [
            json!("every minute"),
            json!({"kind":"every","intervalMs":1000}),
            json!({"kind":"daily","time":"25:00","utcOffsetMin":0}),
            json!({"kind":"daily","time":"9","utcOffsetMin":0}),
            json!({"kind":"daily","time":"09:00","utcOffsetMin":5000}),
            json!({"kind":"weekly","days":[],"time":"09:00","utcOffsetMin":0}),
            json!({"kind":"weekly","days":["funday"],"time":"09:00","utcOffsetMin":0}),
            json!({"kind":"cron"}),
        ] {
            assert!(Trigger::parse(&bad).is_err(), "{bad}");
        }
    }

    fn every_minute() -> Trigger {
        Trigger::Every {
            interval_ms: 60_000,
            anchor_ms: 0,
        }
    }

    #[test]
    fn run_once_takes_only_the_latest_missed() {
        let plan = plan_runs(&every_minute(), 60_000, 260_000, MissedPolicy::RunOnce, 0);
        assert_eq!(plan.run_at, vec![240_000]);
        assert_eq!(plan.missed, 3);
        assert_eq!(plan.next, Some(300_000));
    }

    #[test]
    fn skip_honours_the_grace_window() {
        let on_time = plan_runs(&every_minute(), 60_000, 260_000, MissedPolicy::Skip, 30_000);
        assert_eq!(on_time.run_at, vec![240_000]);
        let too_late = plan_runs(&every_minute(), 60_000, 280_000, MissedPolicy::Skip, 30_000);
        assert!(too_late.run_at.is_empty());
        assert_eq!(too_late.missed, 4);
        assert_eq!(too_late.next, Some(300_000));
    }

    #[test]
    fn catch_up_keeps_the_newest_in_order() {
        let plan = plan_runs(
            &every_minute(),
            60_000,
            260_000,
            MissedPolicy::CatchUp { max: 2 },
            0,
        );
        assert_eq!(plan.run_at, vec![180_000, 240_000]);
        assert_eq!(plan.missed, 2);
    }

    #[test]
    fn one_shot_has_no_next_run() {
        let at = Trigger::At { at_ms: 1_000 };
        let fired = plan_runs(&at, 1_000, 1_500, MissedPolicy::Skip, 60_000);
        assert_eq!(fired.run_at, vec![1_000]);
        assert_eq!(fired.next, None);
        let late = plan_runs(&at, 1_000, 121_000, MissedPolicy::Skip, 60_000);
        assert!(late.run_at.is_empty());
        assert_eq!(late.missed, 1);
    }

    #[test]
    fn long_downtime_is_bounded() {
        let plan = plan_runs(
            &Trigger::Every {
                interval_ms: MIN_INTERVAL_MS,
                anchor_ms: 0,
            },
            0,
            10_000 * MS_DAY,
            MissedPolicy::RunOnce,
            0,
        );
        assert!(plan.truncated);
        assert_eq!(plan.run_at.len(), 1);
        assert!(plan.next.is_some());
    }

    #[test]
    fn policy_text_round_trips() {
        for policy in [
            MissedPolicy::Skip,
            MissedPolicy::RunOnce,
            MissedPolicy::CatchUp { max: 5 },
        ] {
            assert_eq!(MissedPolicy::parse(&policy.as_text()).unwrap(), policy);
        }
        assert!(MissedPolicy::parse("catch_up:0").is_err());
        assert!(MissedPolicy::parse("catch_up:101").is_err());
        assert!(MissedPolicy::parse("forever").is_err());
    }

    #[test]
    fn descriptions_are_readable() {
        let daily = Trigger::Daily {
            minute_of_day: 9 * 60 + 5,
            utc_offset_min: 0,
        };
        assert_eq!(daily.describe(), "каждый день в 09:05");
        let every = Trigger::Every {
            interval_ms: 15 * MS_MINUTE,
            anchor_ms: 0,
        };
        assert_eq!(every.describe(), "каждые 15 мин");
    }
}
