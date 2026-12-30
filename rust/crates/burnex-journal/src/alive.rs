//! Жив ли прогон: состояние `running` и живой процесс с PID из манифеста.
//! Правило то же, что в `reader.ts` (`isRunAlive`) и `src/kernel/process.ts`.

use crate::{Run, StatusValue, clock};

/// Миллисекунды с загрузки системы.
fn uptime_ms() -> i64 {
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(not(target_os = "linux"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut spec = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `spec` — действительная структура, вызов её только заполняет.
    unsafe { libc::clock_gettime(CLOCK, &mut spec) };
    // Ширина полей `timespec` зависит от платформы.
    #[allow(clippy::unnecessary_cast)]
    let ms = spec.tv_sec as i64 * 1000 + spec.tv_nsec as i64 / 1_000_000;
    ms
}

/// Процесс жив. Процесс, начатый до загрузки системы, мёртв: его PID достался другому.
pub fn is_process_alive(pid: i32, since_ms: Option<i64>) -> bool {
    let boot = clock::now_ms() - uptime_ms() - 60_000;
    if since_ms.is_some_and(|since| since < boot) {
        return false;
    }
    // SAFETY: сигнал 0 ничего не посылает, только проверяет адресата.
    let sent = unsafe { libc::kill(pid, 0) };
    sent == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn is_run_alive(run: &Run) -> bool {
    if run.status.as_ref().is_none_or(|status| status.status != StatusValue::Running) {
        return false;
    }
    let Some(manifest) = &run.manifest else { return false };
    let Some(pid) = manifest.pid.as_ref().and_then(|pid| pid.as_i64()) else { return false };
    is_process_alive(pid as i32, clock::parse_iso(&manifest.started_at))
}
