import { Refused, sendOps, type Address, type Conflict } from './api';
import { alreadyDone, applyOps, content, inverse, newId, rebase, tenth, type CanvasObject, type Objects, type Op } from './model';

/**
 * Доска на экране: состояние сервера и поверх него правки, которые сервер ещё
 * не подтвердил. Человек видит свою правку сразу, а правки агентов приходят
 * потоком и ложатся под неё.
 *
 * Пачки уходят по одной и по порядку. Подтверждённая держится, пока в потоке не
 * придёт её номер: иначе объект на миг отскочил бы назад.
 */

interface Batch {
  ops: readonly Op[];
  /** Номер правки в потоке; `undefined` — ответа ещё не было. */
  seq?: number;
}

/** Шаг отмены и пачка, которую он отменяет. */
interface Step {
  ops: readonly Op[];
  batch: Batch;
}

export interface Activity {
  readonly by: string;
  readonly ids: readonly string[];
  readonly at: number;
}

export interface View {
  /** `undefined` — снимок ещё не пришёл. */
  readonly objects: Objects | undefined;
  readonly title: string;
  readonly saving: boolean;
  readonly online: boolean;
  /** Файл доски не читается. */
  readonly broken?: string | undefined;
  readonly deleted: boolean;
  /** Последняя правка агента. */
  readonly activity?: Activity;
  readonly notice?: string | undefined;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
}

type Send = (address: Address, ops: readonly Op[]) => Promise<{ readonly seq: number; readonly removed: Objects }>;

const RETRY_MS = 1500;
const MAX_STEPS = 200;

export class BoardSync {
  #server: { seq: number; objects: Objects } | undefined;
  #pending: Batch[] = [];
  #sending = false;
  #undo: Step[] = [];
  #redo: Step[] = [];
  #listeners = new Set<() => void>();
  #view: View = { objects: undefined, title: '', saving: false, online: true, deleted: false, canUndo: false, canRedo: false };
  #retry: ReturnType<typeof setTimeout> | undefined;
  #closed = false;

  constructor(
    readonly address: Address,
    private readonly send: Send = sendOps,
  ) {}

  subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  get = (): View => this.#view;

  /** Перестать повторять отправку: страницу закрыли. */
  close(): void {
    this.#closed = true;
    clearTimeout(this.#retry);
  }

  #publish(patch: Partial<View> = {}): void {
    this.#view = {
      ...this.#view,
      ...patch,
      ...(this.#server === undefined ? {} : { objects: this.#pending.reduce((objects, batch) => applyOps(objects, batch.ops), this.#server.objects) }),
      saving: this.#pending.some((batch) => batch.seq === undefined),
      canUndo: this.#undo.length > 0,
      canRedo: this.#redo.length > 0,
    };
    for (const listener of this.#listeners) listener();
  }

  notify(notice: string | undefined): void {
    this.#publish({ notice });
  }

  online(online: boolean): void {
    if (online !== this.#view.online) this.#publish({ online });
  }

  // --- поток сервера ---------------------------------------------------------

  /** Снимок: первое событие соединения и каждого переподключения. */
  state({ seq, title, objects }: { readonly seq: number; readonly title: string; readonly objects: Objects }): void {
    this.#server = { seq, objects };
    this.#settle(seq);
    this.#publish({ title, online: true, broken: undefined, deleted: false });
    void this.#pump();
  }

  change({ seq, title, set, removed }: { readonly seq: number; readonly title: string; readonly set: Objects; readonly removed: readonly string[] }): void {
    if (this.#server === undefined) return;
    const objects: Record<string, CanvasObject> = { ...this.#server.objects };
    for (const id of removed) delete objects[id];
    Object.assign(objects, set);
    this.#server = { seq, objects };
    this.#settle(seq);
    const foreign = Object.keys(set).filter((id) => (set[id]?.by ?? 'human') !== 'human');
    const by = foreign.length === 0 ? undefined : set[foreign[0] as string]?.by;
    this.#publish({ title, ...(by === undefined ? {} : { activity: { by, ids: foreign, at: Date.now() } }) });
  }

  broken(reason: string): void {
    this.#server = undefined;
    this.#publish({ objects: undefined, broken: reason });
  }

  deleted(): void {
    this.#server = undefined;
    this.#publish({ objects: undefined, deleted: true });
  }

  #settle(seq: number): void {
    this.#pending = this.#pending.filter((batch) => batch.seq === undefined || batch.seq > seq);
  }

  // --- правки человека ---------------------------------------------------------

  commit(ops: readonly (Op | undefined)[]): void {
    const named = ops.filter((op) => op !== undefined);
    const batch = this.#push(named);
    if (batch === undefined) return;
    this.#redo = [];
    this.#publish();
    void this.#pump();
  }

  #push(ops: readonly Op[], steps: Step[] = this.#undo): Batch | undefined {
    const before = this.#view.objects;
    if (before === undefined || ops.length === 0) return undefined;
    const batch: Batch = { ops };
    steps.push({ ops: inverse(before, ops), batch });
    if (steps.length > MAX_STEPS) steps.shift();
    this.#pending.push(batch);
    return batch;
  }

  undo(): void {
    this.#turn(this.#undo, this.#redo);
  }

  redo(): void {
    this.#turn(this.#redo, this.#undo);
  }

  #turn(from: Step[], to: Step[]): void {
    const step = from.pop();
    if (step === undefined || this.#view.objects === undefined) return;
    const { ops, kept } = rebase(this.#view.objects, step.ops);
    this.#push(ops, to);
    this.#publish(kept.length === 0 ? {} : { notice: `Kept as is: ${this.#names(kept)} changed after your edit.` });
    void this.#pump();
  }

  #names(ids: readonly string[]): string {
    const objects = this.#view.objects ?? {};
    const name = (id: string): string => {
      const text = objects[id]?.text?.split('\n')[0]?.trim();
      return text === undefined || text === '' ? id : `“${text.length > 40 ? `${text.slice(0, 40)}…` : text}”`;
    };
    return ids.length > 3 ? `${ids.slice(0, 3).map(name).join(', ')} and ${ids.length - 3} more` : ids.map(name).join(', ');
  }

  async #pump(): Promise<void> {
    // Без снимка отправлять рано: после обрыва он покажет, что уже записано.
    if (this.#sending || this.#closed || this.#server === undefined) return;
    const batch = this.#pending.find((candidate) => candidate.seq === undefined);
    if (batch === undefined) return;
    this.#sending = true;
    try {
      const { seq, removed } = await this.send(this.address, batch.ops);
      batch.seq = seq;
      this.#remember(batch, removed);
      this.#settle(this.#server?.seq ?? 0);
      this.#publish();
    } catch (error) {
      this.#refused(batch, error);
    } finally {
      this.#sending = false;
    }
    if (this.#retry === undefined) void this.#pump();
  }

  /** Сервер удалил и соединители, которых экран ещё не видел: отмена вернёт и их. */
  #remember(batch: Batch, removed: Objects): void {
    const step = [...this.#undo, ...this.#redo].find((candidate) => candidate.batch === batch);
    if (step === undefined) return;
    const known = new Set(step.ops.map((op) => (op.op === 'add' ? op.object.id : op.id)));
    const missed = Object.entries(removed).filter(([id]) => !known.has(id));
    step.ops = [...step.ops, ...missed.map(([id, object]): Op => ({ op: 'add', object: { ...(content(object) as unknown as CanvasObject), id } }))];
  }

  #refused(batch: Batch, error: unknown): void {
    if (!(error instanceof Refused) || error.status >= 500 || error.status === 403) {
      // Сервер недоступен, упал или сменил токен сеанса: правка ждёт и уйдёт снова.
      this.#retry = setTimeout(() => {
        this.#retry = undefined;
        void this.#pump();
      }, RETRY_MS);
      this.#publish({ online: false });
      return;
    }
    const conflicts = new Map(error.conflicts.map((conflict) => [conflict.op, conflict]));
    const real = error.conflicts.filter((conflict) => !alreadyDone(batch.ops[conflict.op] as Op, conflict));
    const saved = real.flatMap((conflict) => this.#rescue(batch.ops[conflict.op], conflict));
    // Пачка без конфликтующих операций остаётся в силе; отказ не о конфликте снимает её целиком.
    batch.ops = conflicts.size === 0 ? [] : batch.ops.filter((_, index) => !conflicts.has(index));
    if (batch.ops.length === 0) {
      this.#pending = this.#pending.filter((candidate) => candidate !== batch);
      if (real.length > 0 || conflicts.size === 0) {
        this.#undo = this.#undo.filter((step) => step.batch !== batch);
        this.#redo = this.#redo.filter((step) => step.batch !== batch);
      }
    }
    if (saved.length > 0) this.#push(saved);
    const reason =
      conflicts.size === 0
        ? `The change was not saved: ${error.message}`
        : real.length === 0
          ? undefined
          : `${this.#names([...new Set(real.map((conflict) => conflict.id))])} changed at the same time by ${real[0]?.current?.by ?? 'someone else'}; your change was not applied.${saved.length > 0 ? ' Your text is kept in a copy.' : ''}`;
    this.#publish({ online: true, ...(reason === undefined ? {} : { notice: reason }) });
  }

  /** Написанный человеком текст не пропадает: он встаёт рядом копией объекта. */
  #rescue(op: Op | undefined, conflict: Conflict): Op[] {
    const text = op?.op === 'update' ? op.set.text : undefined;
    const base = conflict.current ?? this.#server?.objects[conflict.id];
    if (typeof text !== 'string' || text.trim() === '' || text === base?.text) return [];
    if (base === undefined) {
      return [{ op: 'add', object: { id: newId('sticky'), type: 'sticky', x: 0, y: 0, w: 220, h: 220, text } }];
    }
    if (base.x === undefined || base.y === undefined) return [];
    const { by: _by, id: _id, rev: _rev, ...fields } = base as CanvasObject & { id?: string; rev?: string };
    return [{ op: 'add', object: { ...fields, id: newId(base.type), x: tenth(base.x + 24), y: tenth(base.y + 24), text } }];
  }
}
