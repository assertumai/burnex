import { useCallback, useEffect, useRef, useState } from 'react';

/**
 * Данные экрана, загруженные запросом к демону, — три состояния одной формой:
 * грузится, есть данные, отказ. Экраны прежде повторяли эту обвязку
 * (`useState` × данные/отказ/занятость + `useEffect`) каждый по-своему, и у
 * половины не было ни повтора, ни защиты от ответа, пришедшего позже нового.
 *
 * `reload()` повторяет запрос, не стирая показанных данных: обновление не
 * мелькает заглушкой загрузки (`loading` — только первая загрузка).
 * `replace()` ставит данные, полученные ответом другого запроса (сохранение
 * вернуло свежий снимок), и снимает прежний отказ.
 */
export interface Resource<T> {
  readonly data: T | undefined;
  readonly error: string | undefined;
  /** Данных ещё нет и отказа нет — первая загрузка. */
  readonly loading: boolean;
  /** Идёт повторный запрос поверх показанных данных. */
  readonly reloading: boolean;
  readonly reload: () => void;
  readonly replace: (data: T) => void;
}

export function useResource<T>(fetcher: () => Promise<T>, deps: readonly unknown[] = []): Resource<T> {
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [pending, setPending] = useState(true);
  const generation = useRef(0);
  // Запрос берётся из последней отрисовки: зависимости решают, когда звать заново, а не какой функцией.
  const latest = useRef(fetcher);
  latest.current = fetcher;

  const run = useCallback(() => {
    const ticket = ++generation.current;
    setPending(true);
    latest
      .current()
      .then((value) => {
        if (ticket !== generation.current) return;
        setData(value);
        setError(undefined);
      })
      .catch((failure: unknown) => {
        if (ticket !== generation.current) return;
        setError(failure instanceof Error ? failure.message : String(failure));
      })
      .finally(() => {
        if (ticket === generation.current) setPending(false);
      });
  }, []);

  // Зависимости запроса задаёт вызывающий.
  useEffect(run, deps);
  useEffect(
    () => () => {
      generation.current += 1;
    },
    [],
  );

  const replace = useCallback((value: T) => {
    generation.current += 1;
    setData(value);
    setError(undefined);
    setPending(false);
  }, []);

  return {
    data,
    error,
    loading: data === undefined && error === undefined,
    reloading: pending && (data !== undefined || error !== undefined),
    reload: run,
    replace,
  };
}
