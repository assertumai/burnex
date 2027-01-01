//! Строки журнала демона о запуске и завершении (`src/parts/ui/daemon/exitLog.ts`).
//! Подписку на сигналы и события процесса делает сервер; здесь — тексты строк
//! и запись строки о прежнем демоне, завершённом не командой `burnex down`.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

/// Момент в записи `Date.prototype.toISOString` по миллисекундам эпохи.
pub fn iso_from_ms(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Дни эпохи в дату григорианского календаря (алгоритм по эрам в 400 лет).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1_000 % 60, rest % 1_000)
}

/// Сигналы остановки, после которых демон пишет строку и завершается тем же сигналом.
pub const STOP_SIGNALS: [&str; 3] = ["SIGTERM", "SIGINT", "SIGHUP"];

/// Событие жизни демона, о котором пишется строка журнала.
pub enum Note<'a> {
    Started { pid: u32 },
    Stopped { signal: &'a str },
    /// `origin` — откуда пришло исключение, `description` — его стек или текст.
    Crashed { origin: &'a str, description: &'a str },
    Exited { code: i32 },
}

/// Строка журнала: момент и текст события.
pub fn note_line(now_ms: i64, note: &Note) -> String {
    let text = match note {
        Note::Started { pid } => format!("демон запущен, процесс {pid}"),
        Note::Stopped { signal } => format!("демон остановлен сигналом {signal}"),
        Note::Crashed { origin, description } => format!("демон упал ({origin}): {description}"),
        Note::Exited { code } => format!("демон завершился с кодом {code}"),
    };
    format!("{} {text}", iso_from_ms(now_ms))
}

/// Строка о прежнем демоне, чей `ui.pid` остался после него.
pub fn orphan_line(now_ms: i64, pid: u32, started_at: &str) -> String {
    let started = if started_at.is_empty() { String::new() } else { format!(", запущен {started_at}") };
    format!("{} прежний демон (процесс {pid}{started}) завершён не командой burnex down; если выше нет строки о причине — SIGKILL, нехватка памяти или перезагрузка", iso_from_ms(now_ms))
}

/// Дописать строку о прежнем демоне в журнал; отказ записи не мешает подъёму.
pub fn note_orphan_daemon(log_file: &str, now_ms: i64, pid: u32, started_at: &str) {
    if let Ok(mut file) = OpenOptions::new().append(true).create(true).mode(0o600).open(log_file) {
        drop(writeln!(file, "{}", orphan_line(now_ms, pid, started_at)));
    }
}
