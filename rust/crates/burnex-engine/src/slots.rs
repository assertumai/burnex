//! Места бэкенда: сколько его вызовов идёт одновременно (`backends.<имя>.concurrency`).
//! Место занимает вызов программы — не работа и не шаг, поэтому держащий место другого
//! не ждёт. Правила те же, что в `backend/slots.ts`.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct Line {
    active: usize,
    /// Номер следующего пришедшего и номер того, чья очередь войти: места раздаются по порядку обращения.
    next: u64,
    turn: u64,
}

#[derive(Default)]
pub(crate) struct Slots {
    lines: Mutex<HashMap<String, Line>>,
    freed: Condvar,
}

/// Занятое место; освобождается при любом исходе вызова.
pub(crate) struct Slot<'s> {
    slots: &'s Slots,
    backend: &'s str,
}

impl Slots {
    fn lines(&self) -> MutexGuard<'_, HashMap<String, Line>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Дождаться места. Предел меньше единицы читается как единица: иначе вызов не начался бы никогда.
    pub fn take<'s>(&'s self, backend: &'s str, limit: f64) -> Slot<'s> {
        let limit = (limit.floor() as usize).max(1);
        let mut lines = self.lines();
        let line = lines.entry(backend.to_string()).or_default();
        let ticket = line.next;
        line.next += 1;
        while lines.get(backend).is_some_and(|line| line.turn != ticket || line.active >= limit) {
            lines = self.freed.wait(lines).unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(line) = lines.get_mut(backend) {
            line.turn += 1;
            line.active += 1;
        }
        // Следующему в очереди место могло достаться одновременно с этим.
        self.freed.notify_all();
        Slot { slots: self, backend }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Some(line) = self.slots.lines().get_mut(self.backend) {
            line.active -= 1;
        }
        self.slots.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn calls_over_the_limit_wait_for_a_free_place() {
        let (slots, active, most) = (Slots::default(), AtomicUsize::new(0), AtomicUsize::new(0));
        // Двое занимают оба места разом: предел не меньше объявленного.
        let meeting = Barrier::new(2);
        std::thread::scope(|scope| {
            for index in 0..6 {
                let (slots, active, most, meeting) = (&slots, &active, &most, &meeting);
                scope.spawn(move || {
                    let _slot = slots.take("claude", 2.0);
                    most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    meeting.wait();
                    std::thread::sleep(Duration::from_millis(5 * index));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 2);
        // Места разных бэкендов независимы, а предел меньше единицы не запирает вызов.
        let _claude = slots.take("claude", 1.0);
        let _codex = slots.take("codex", 0.0);
    }
}
