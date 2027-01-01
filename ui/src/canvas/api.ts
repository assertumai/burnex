import { kernelJson, kernelSend, kernelWrite } from '../api';
import type { CanvasObject, Objects, Op } from './model';

/** Маршруты `/api/canvas/` (`rust/crates/burnex-server/src/canvas.rs`). */

export interface BoardListing {
  readonly board: string;
  readonly title: string;
  readonly objects?: number;
  readonly changed_ms?: number | null;
  /** Почему файл доски не читается. */
  readonly error?: string;
}

export interface CanvasProject {
  readonly key: string;
  readonly path: string;
  readonly boards: readonly BoardListing[];
}

export interface Address {
  readonly project: string;
  readonly board: string;
}

export interface Conflict {
  /** Номер операции в пачке. */
  readonly op: number;
  readonly id: string;
  readonly reason: string;
  readonly current: CanvasObject | null;
}

/** Отказ сервера с кодом: по коду видно, повторять ли пачку. */
export class Refused extends Error {
  constructor(
    readonly status: number,
    message: string,
    readonly conflicts: readonly Conflict[] = [],
  ) {
    super(message);
  }
}

function url(path: string, query: Readonly<Record<string, string>>): string {
  return `/api/canvas/${path}?${new URLSearchParams(query).toString()}`;
}

export async function fetchBoards(): Promise<readonly CanvasProject[]> {
  return (await kernelJson<{ projects: readonly CanvasProject[] }>(await fetch('/api/canvas/boards'))).projects;
}

export async function createBoard(project: string, title: string): Promise<{ readonly board: string }> {
  return kernelJson(await kernelWrite('POST', url('boards', { project }), { title }));
}

export async function renameBoard({ project, board }: Address, title: string): Promise<void> {
  await kernelJson(await kernelWrite('PATCH', url('board', { project, board }), { title }));
}

export async function deleteBoard({ project, board }: Address): Promise<void> {
  await kernelJson(await kernelWrite('DELETE', url('board', { project, board })));
}

/** Отправить пачку. Сетевой отказ — обычная ошибка, отказ сервера — `Refused`. */
export async function sendOps({ project, board }: Address, ops: readonly Op[]): Promise<{ readonly seq: number; readonly removed: Objects }> {
  const response = await kernelWrite('POST', url('apply', { project, board }), { ops });
  if (response.ok) return kernelJson(response);
  const body = (await response.json().catch(() => ({}))) as { error?: string; conflicts?: readonly Conflict[] };
  throw new Refused(response.status, body.error ?? `The server responded ${response.status}`, body.conflicts);
}

export async function fetchLayout({ project, board }: Address, only: readonly string[] | undefined, down: boolean): Promise<readonly Op[]> {
  const asked = { ...(only === undefined ? {} : { only }), down };
  return (await kernelJson<{ ops: readonly Op[] }>(await kernelWrite('POST', url('layout', { project, board }), asked))).ops;
}

export async function uploadImage({ project, board }: Address, file: Blob): Promise<string> {
  return (await kernelJson<{ src: string }>(await kernelSend('POST', url('image', { project, board }), { type: 'application/octet-stream', data: file }))).src;
}

export function imageUrl({ project, board }: Address, name: string): string {
  return url('image', { project, board, name });
}

export function exportUrl({ project, board }: Address, format: 'png' | 'svg', theme: 'light' | 'dark', ids: readonly string[]): string {
  return url('export', { project, board, format, theme, ...(ids.length === 0 ? {} : { ids: ids.join(',') }) });
}

export function eventsUrl({ project, board }: Address): string {
  return url('events', { project, board });
}
