/**
 * Клавиатура витрины (`ui-dashboard`, «Палитра команд и сочетания клавиш»):
 * `⌘K`/`Ctrl+K` — палитра, `?` — справка, `g` и буква — переход к пункту меню.
 *
 * Модуль чистый: разбирает нажатия в действия и назначает буквы пунктам;
 * слушателя на `window` вешает каркас. Буквы назначаются по названиям пунктов
 * действующего меню, а не записаны поимённо: каркас не знает ни одного экрана,
 * а меню человек волен перестроить.
 */

/** Минимум события клавиатуры, достаточный разбору, — чтобы проверять без DOM. */
export interface KeyLike {
  readonly key: string;
  readonly metaKey?: boolean;
  readonly ctrlKey?: boolean;
  readonly altKey?: boolean;
  readonly target?: unknown;
}

interface ElementLike {
  readonly tagName?: unknown;
  readonly isContentEditable?: unknown;
  readonly getAttribute?: unknown;
}

/**
 * Нажатие пришло из места, где человек печатает: поле, область текста,
 * список выбора, редактируемый блок. Там одиночные клавиши — текст, а не
 * команды.
 */
export function isEditableTarget(target: unknown): boolean {
  if (typeof target !== 'object' || target === null) return false;
  const element = target as ElementLike;
  if (element.isContentEditable === true) return true;
  const tag = typeof element.tagName === 'string' ? element.tagName.toUpperCase() : '';
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (typeof element.getAttribute === 'function') {
    const role = (element.getAttribute as (name: string) => string | null).call(target, 'role');
    if (role === 'textbox' || role === 'combobox' || role === 'searchbox') return true;
  }
  return false;
}

export type ShortcutAction =
  | { readonly kind: 'palette' }
  | { readonly kind: 'help' }
  | { readonly kind: 'goto'; readonly key: string };

/** Сколько вторая клавиша последовательности `g …` ждётся после первой, мс. */
export const SEQUENCE_TIMEOUT_MS = 1200;

export interface ShortcutState {
  /** Момент нажатия `g`, мс; `undefined` — последовательность не начата. */
  readonly pendingAt: number | undefined;
}

export const IDLE_SHORTCUTS: ShortcutState = { pendingAt: undefined };

export interface ShortcutStep {
  readonly state: ShortcutState;
  readonly action?: ShortcutAction;
}

/**
 * Один шаг разбора. `⌘K`/`Ctrl+K` работает и из поля ввода — это сочетание, а
 * не буква; всё остальное в поле ввода не срабатывает вовсе.
 */
export function shortcutStep(state: ShortcutState, event: KeyLike, now: number): ShortcutStep {
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  const mod = event.metaKey === true || event.ctrlKey === true;

  if (mod && key === 'k' && event.altKey !== true) return { state: IDLE_SHORTCUTS, action: { kind: 'palette' } };
  if (mod || event.altKey === true) return { state: IDLE_SHORTCUTS };
  if (isEditableTarget(event.target)) return { state: IDLE_SHORTCUTS };

  const pending = state.pendingAt !== undefined && now - state.pendingAt <= SEQUENCE_TIMEOUT_MS;
  if (pending) {
    // Вторая клавиша — всегда конец последовательности, подошла она или нет.
    return /^[a-z0-9]$/.test(key) ? { state: IDLE_SHORTCUTS, action: { kind: 'goto', key } } : { state: IDLE_SHORTCUTS };
  }
  if (key === 'g') return { state: { pendingAt: now } };
  if (key === '?') return { state: IDLE_SHORTCUTS, action: { kind: 'help' } };
  return { state: IDLE_SHORTCUTS };
}

export interface GotoTarget {
  readonly id: string;
  readonly title: string;
  readonly href: string;
}

export interface GotoBinding extends GotoTarget {
  /** Буква после `g`. */
  readonly key: string;
}

/**
 * Буквы пунктам меню, в два прохода по порядку меню. Сначала каждый пункт
 * пробует начальные буквы слов своего названия: «Runs» — `r`, «Agents» — `a`.
 * Пункт, чьи начальные буквы уже заняты, во втором проходе
 * берёт первую свободную букву названия. Так буква, с которой название
 * начинается, не уходит соседу, взявшему её из середины своего слова, — иначе
 * «Proposals» забирал `a` и «Agents» оставался с `g g`. Сама `g` не
 * назначается: `g g` читается как повтор, а не как переход. Пункт, чьи буквы
 * все заняты, остаётся без сочетания — он по-прежнему доступен из палитры.
 */
export function assignGotoKeys(targets: readonly GotoTarget[]): readonly GotoBinding[] {
  const taken = new Set<string>(['g']);
  const keys = new Map<GotoTarget, string>();
  const free = (chars: readonly string[]): string | undefined =>
    chars.find((char) => /^[a-z0-9]$/.test(char) && !taken.has(char));
  const passes: readonly ((title: string) => string[])[] = [
    (title) => title.split(/[^a-z0-9]+/).map((word) => word.charAt(0)),
    (title) => [...title],
  ];
  for (const candidates of passes) {
    for (const target of targets) {
      if (keys.has(target)) continue;
      const key = free(candidates(target.title.toLowerCase()));
      if (key === undefined) continue;
      taken.add(key);
      keys.set(target, key);
    }
  }
  return targets.flatMap((target) => {
    const key = keys.get(target);
    return key === undefined ? [] : [{ ...target, key }];
  });
}

/** Подпись сочетания палитры для этой платформы. */
export function paletteShortcutLabel(platform: string | undefined): string {
  return platform !== undefined && /mac|iphone|ipad/i.test(platform) ? '⌘K' : 'Ctrl K';
}
