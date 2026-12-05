import { useEffect, useState } from 'react';

/**
 * Текущий момент, обновляемый раз в `intervalMs`, — для идущих счётчиков:
 * длительность прогона, «3m ago», отсчёт до попытки переподключения. Пока
 * `active` ложно, таймера нет вовсе: страница без идущего не перерисовывается
 * зря. При серверной отрисовке (тесты) возвращает момент первой отрисовки.
 */
export function useNow(intervalMs: number, active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return undefined;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), intervalMs);
    return () => clearInterval(timer);
  }, [intervalMs, active]);
  return now;
}
