import { existsSync } from 'node:fs';
import { join } from 'node:path';

import { z } from 'zod';

import {
  BacklogLockTimeoutError,
  BacklogSlugSchema,
  checkNeeds,
  insertItem,
  declaresNeeds,
  moveBetween,
  moveWithin,
  parseBacklogFile,
  readBacklogFile,
  withFields,
  withStatus,
  withBacklogLockAsync,
  withoutFields,
  writeBacklogFile,
  type LockWaitOptions,
} from '../../../pipeline/domain/backlog/index.js';
import { isBurnexError } from '../../../../kernel/errors.js';
import { shownProjects } from '../../projects.js';
import { readBoardColumns, writeBoardColumns, BOARD_FILE } from '../../boardFile.js';
import { readBody, sendJson } from '../../daemon/http.js';
import { STATUS_PATTERN, isDroppable, withColumn } from '../../scrumView.js';
import { screenRow, type ApiHandler } from '../registry.js';
import { declaration } from './declaration.js';

/**
 * Экран «Доска» и единственный маршрут, который правит очередь с витрины:
 * `POST /api/backlog/move`.
 *
 * Демон пишет очередь сам, а не порождает команду бинаря, как `POST /api/run`.
 * Правило «единственный писатель — бинарь» касается журнала прогона: он
 * пишется из-под идущего прогона, и второй писатель состязался бы с ним за
 * последнее слово. У очереди второго писателя во время перетаскивания нет, а
 * плата за отсоединённый процесс была бы прямой: ответ `202` без результата,
 * то есть карточка, вернувшаяся на место без объяснения.
 *
 * Колонки доски и состояния формата — одни и те же слова (`todo`,
 * `in_progress`, `done` и заведённые проектом в `.burnex/board.yml`),
 * колонка `archive` — не состояние, а файл: `archived.md` рядом с
 * `backlog.md` (`docs/backlog.md`). Поэтому перенос в архив статус пункта не
 * трогает: архив хранит исход таким, каким он был.
 *
 * Правит доска под lock'ом очереди (`withBacklogLockAsync`): второй писатель
 * у очереди всё же бывает — `backlog pick` и `finish` идущего прогона.
 */

/**
 * Параметры ожидания lock'а доски. Умолчания — договор (50 мс / 10 с); поле
 * изменяемо только ради теста, которому незачем ждать предел целиком.
 */
export const boardLockWait: { current: LockWaitOptions } = { current: {} };

const PostBodySchema = z
  .object({
    project: z.string().min(1),
    slug: z.string().min(1),
    column: z.string().regex(STATUS_PATTERN, 'column is not a status word'),
    /**
     * Слаг пункта, перед которым встать в колонке-получателе. Отсутствие
     * значит «в конец»: доска шлёт положение, посчитанное по своей колонке, и
     * последняя карточка соседа снизу не имеет.
     */
    before: z.string().min(1).optional(),
  })
  .strict();

const TASKS_FILE = 'backlog.md';
const ARCHIVE_FILE = 'archived.md';

/** Отсутствующий архив — пустой текст, а не отказ: он заводится первым же переносом. */
function readOrEmpty(file: string): string {
  return existsSync(file) ? readBacklogFile(file) : '';
}

function holdsSlug(file: string, text: string, slug: string): boolean {
  if (text === '') return false;
  return parseBacklogFile(file, text).some((entry) => entry.slug === slug);
}

const handleMove: ApiHandler = async (req, res, env) => {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return;
  }

  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return;
  }

  const parsed = PostBodySchema.safeParse(raw);
  if (!parsed.success) {
    sendJson(res, 400, {
      error: `Request body does not match the format: ${parsed.error.issues[0]?.message ?? 'project, slug, column and optional before'}`,
    });
    return;
  }

  const { project: projectKey, slug, column, before } = parsed.data;

  // Взятие в работу — дело запуска, а не доски: `backlog pick` проставляет и
  // `in_progress`, и `started_at` одним вызовом, и проставленный доской
  // статус сделал бы пункт несвободным для того самого прогона, ради которого
  // его и двигали.
  if (column === 'in_progress') {
    sendJson(res, 400, {
      error: 'An item is moved into progress by launching a pipeline (backlog pick), not by dragging it on the board',
    });
    return;
  }

  const project = shownProjects(env.runsRoot).find((entry) => entry.key === projectKey);
  if (project?.path === undefined) {
    sendJson(res, 400, { error: `Project ${projectKey} is unknown to the projects.json index` });
    return;
  }

  const tasksFile = join(project.path, TASKS_FILE);
  const archiveFile = join(project.path, ARCHIVE_FILE);

  try {
    // Писать статус, под который на доске нет колонки, доска не вправе: пункт
    // пропал бы из колонок на глазах у того, кто его бросил.
    if (!readBoardColumns(project.path).some((entry) => entry.id === column) || !isDroppable(column)) {
      sendJson(res, 400, { error: `Column ${column} does not exist on the project board (${BOARD_FILE})` });
      return;
    }

    // Один захват на оба файла: перенос читает и правит пару, и соседний
    // писатель между ними потерял бы свою правку. Ожидание — таймером, чтобы
    // демон отвечал на другие запросы, пока этот ждёт очередь.
    const found = await withBacklogLockAsync(tasksFile, 'ui scrum move', () => {
      const tasksText = readOrEmpty(tasksFile);
      const archiveText = readOrEmpty(archiveFile);

      const inTasks = holdsSlug(tasksFile, tasksText, slug);
      const inArchive = holdsSlug(archiveFile, archiveText, slug);
      if (!inTasks && !inArchive) return false;

      const fromFile = inTasks ? tasksFile : archiveFile;
      const toFile = column === 'archive' ? archiveFile : tasksFile;

      if (fromFile === toFile) {
        const text = fromFile === tasksFile ? tasksText : archiveText;
        const moved = moveWithin(text, slug, before, fromFile);
        // Статус проставляется после перестановки: `withFields` ищет пункт
        // разбором, и порядок строк к этому моменту уже окончательный.
        writeBacklogFile(fromFile, column === 'archive' ? moved : withStatus(moved, slug, column));
      } else {
        const fromText = fromFile === tasksFile ? tasksText : archiveText;
        const toText = toFile === tasksFile ? tasksText : archiveText;
        const result = moveBetween(fromText, toText, slug, before, fromFile, toFile);
        // Пункт, вернувшийся из архива, приносит в граф свои `needs`, которых
        // никто не проверял, пока он лежал в архиве; уход в архив меняет
        // источник статуса зависимости. Граф проверяется по паре файлов, какой
        // она станет, — тем же `checkNeeds`, что и у `list`/`pick` и правки.
        const nextTasks = parseBacklogFile(tasksFile, toFile === tasksFile ? result.to : result.from);
        if (declaresNeeds(nextTasks)) {
          checkNeeds(nextTasks, parseBacklogFile(archiveFile, toFile === archiveFile ? result.to : result.from));
        }
        // Оба файла пишутся по очереди, и атомарности на пару у записи нет:
        // отказ второй записи оставил бы пункт в обоих файлах. Источник поэтому
        // пишется вторым — пункт, задвоенный на мгновение, виден на доске
        // дважды, а пункт, пропавший из обоих, не виден нигде.
        writeBacklogFile(toFile, column === 'archive' ? result.to : withStatus(result.to, slug, column));
        writeBacklogFile(fromFile, result.from);
      }
      return true;
    }, boardLockWait.current);
    if (!found) {
      sendJson(res, 404, { error: `Item ${slug} not found in ${TASKS_FILE} or ${ARCHIVE_FILE}` });
      return;
    }
  } catch (error) {
    if (error instanceof BacklogLockTimeoutError) {
      // Запрос верен, очередь занята другим писателем: повторить можно.
      sendJson(res, 409, { error: error.message });
      return;
    }
    if (isBurnexError(error)) {
      sendJson(res, 400, { error: error.message, ...(error.at === undefined ? {} : { at: error.at }) });
      return;
    }
    sendJson(res, 500, { error: `Could not move the item: ${(error as Error).message}` });
    return;
  }

  // Новый вид очереди придёт обычным тактом наблюдателя событием `backlog`:
  // доска не получает его ответом, чтобы на экране не оказалось двух истин.
  sendJson(res, 200, { ok: true });
};

/**
 * Поля пункта, которые правит панель деталей. Всё, что вне перечня, правкой
 * с витрины не считается:
 *
 * - `status` задаёт колонка — правка поля рядом с перетаскиванием дала бы два
 *   способа сказать одно и то же, расходящихся на первом же несогласии;
 * - `started_at` и `reason` проставляет движок (`backlog pick`, `finish`) —
 *   это бухгалтерия прогона, а не описание работы;
 * - `slug` — имя пункта в заголовке, а не поле; его смена — переименование, и
 *   вместе с ним пришлось бы двигать файлы дорожек прогона, которые на него
 *   ссылаются.
 */
const REQUIRED_FIELDS = ['title', 'why', 'done_when'] as const;
const OPTIONAL_FIELDS = ['group', 'track', 'repos', 'needs'] as const;

const EditBodySchema = z
  .object({
    project: z.string().min(1),
    slug: z.string().min(1),
    fields: z
      .object({
        title: z.string().optional(),
        why: z.string().optional(),
        done_when: z.string().optional(),
        group: z.string().optional(),
        track: z.string().optional(),
        repos: z.string().optional(),
        needs: z.string().optional(),
      })
      .strict(),
  })
  .strict();

/**
 * Правка полей пункта, где бы он ни лежал, — в очереди либо в архиве.
 *
 * Записывается только текст, прошедший разбор целиком: негодное значение
 * (`track` не слагом, перевод строки в поле) отвергается до записи, а не
 * оставляет файл, который следующее же чтение очереди не разберёт.
 *
 * Пустое значение необязательного поля убирает само поле; пустое значение
 * обязательного — отказ: пункт без `title` не разбирается.
 */
const handleEdit: ApiHandler = async (req, res, env) => {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return;
  }

  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return;
  }

  const parsed = EditBodySchema.safeParse(raw);
  if (!parsed.success) {
    sendJson(res, 400, {
      error: `Request body does not match the format: ${parsed.error.issues[0]?.message ?? 'project, slug and fields'}`,
    });
    return;
  }

  const { project: projectKey, slug, fields } = parsed.data;

  const project = shownProjects(env.runsRoot).find((entry) => entry.key === projectKey);
  if (project?.path === undefined) {
    sendJson(res, 400, { error: `Project ${projectKey} is unknown to the projects.json index` });
    return;
  }

  const set: Record<string, string> = {};
  const remove: string[] = [];
  for (const name of [...REQUIRED_FIELDS, ...OPTIONAL_FIELDS]) {
    const value = fields[name];
    if (value === undefined) continue;
    const trimmed = value.trim();
    if (trimmed !== '') {
      set[name] = trimmed;
      continue;
    }
    if ((REQUIRED_FIELDS as readonly string[]).includes(name)) {
      sendJson(res, 400, { error: `Field “${name}” is required and cannot be empty` });
      return;
    }
    remove.push(name);
  }

  if (Object.keys(set).length === 0 && remove.length === 0) {
    sendJson(res, 400, { error: 'No fields to edit were named' });
    return;
  }

  const tasksFile = join(project.path, TASKS_FILE);
  const archiveFile = join(project.path, ARCHIVE_FILE);

  try {
    const found = await withBacklogLockAsync(tasksFile, 'ui scrum edit', () => {
      const tasksText = readOrEmpty(tasksFile);
      const file = holdsSlug(tasksFile, tasksText, slug) ? tasksFile : archiveFile;
      const text = file === tasksFile ? tasksText : readOrEmpty(archiveFile);
      if (!holdsSlug(file, text, slug)) return false;

      const edited = withoutFields(withFields(text, slug, set), slug, remove);
      // Разбор всего файла заново — проверка перед записью: схема ловит и
      // негодный `track`, и `repos`, который она разбирает в перечень.
      const entries = parseBacklogFile(file, edited);
      // Связи `needs` проверяются тем же `checkNeeds`, что и `list`/`pick`:
      // опечатка в слаге либо цикл, записанные доской, остановили бы потом весь
      // отбор. Архивные пункты своих зависимостей не проверяют и в обход не идут.
      if (file === tasksFile && declaresNeeds(entries)) {
        checkNeeds(entries, parseBacklogFile(archiveFile, readOrEmpty(archiveFile)));
      }
      writeBacklogFile(file, edited);
      return true;
    }, boardLockWait.current);
    if (!found) {
      sendJson(res, 404, { error: `Item ${slug} not found in ${TASKS_FILE} or ${ARCHIVE_FILE}` });
      return;
    }
  } catch (error) {
    if (error instanceof BacklogLockTimeoutError) {
      sendJson(res, 409, { error: error.message });
      return;
    }
    if (isBurnexError(error)) {
      sendJson(res, 400, { error: error.message, ...(error.at === undefined ? {} : { at: error.at }) });
      return;
    }
    sendJson(res, 500, { error: `Could not write the item: ${(error as Error).message}` });
    return;
  }

  sendJson(res, 200, { ok: true });
};

/** Статусы, с которыми пункт заводится, — те же, что у `backlog add`: исход и работу проставляет петля, не автор. */
const CREATE_STATUSES = ['todo', 'postponed'] as const;

const CreateBodySchema = z
  .object({
    project: z.string().min(1),
    slug: BacklogSlugSchema,
    status: z.enum(CREATE_STATUSES).optional(),
    fields: z
      .object({
        title: z.string(),
        why: z.string(),
        done_when: z.string(),
        group: z.string().optional(),
        track: z.string().optional(),
      })
      .strict(),
  })
  .strict();

/**
 * Завести пункт в конец `backlog.md` — то, что делает `burnex backlog add`, и
 * тем же путём: `insertItem` под lock'ом очереди, запись только после разбора
 * итогового файла целиком и проверки `needs` по паре файлов. Слаг, уже
 * занятый в очереди или в архиве, — отказ `409`: второй пункт с тем же именем
 * разбор отверг бы, и молча перезаписать чужой пункт доска не вправе.
 */
const handleCreate: ApiHandler = async (req, res, env) => {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return;
  }

  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return;
  }

  const parsed = CreateBodySchema.safeParse(raw);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    const where = issue === undefined || issue.path.length === 0 ? '' : `${issue.path.join('.')}: `;
    sendJson(res, 400, {
      error: `Request body does not match the format: ${where}${issue?.message ?? 'project, slug, fields'}`,
    });
    return;
  }

  const { project: projectKey, slug, status = 'todo', fields } = parsed.data;

  const project = shownProjects(env.runsRoot).find((entry) => entry.key === projectKey);
  if (project?.path === undefined) {
    sendJson(res, 400, { error: `Project ${projectKey} is unknown to the projects.json index` });
    return;
  }

  // Порядок полей — тот же, что пишет `backlog add`: файл, заведённый с доски
  // и из командной строки, читается одинаково.
  const record: Record<string, string> = { status };
  for (const [name, required] of [
    ['title', true],
    ['group', false],
    ['track', false],
    ['why', true],
    ['done_when', true],
  ] as const) {
    const value = fields[name]?.trim() ?? '';
    if (value !== '') {
      record[name] = value;
      continue;
    }
    if (required) {
      sendJson(res, 400, { error: `Field “${name}” is required and cannot be empty`, field: name });
      return;
    }
  }

  const tasksFile = join(project.path, TASKS_FILE);
  const archiveFile = join(project.path, ARCHIVE_FILE);

  try {
    const outcome = await withBacklogLockAsync(tasksFile, 'ui backlog add', () => {
      const tasksText = readOrEmpty(tasksFile);
      const archiveText = readOrEmpty(archiveFile);
      if (holdsSlug(tasksFile, tasksText, slug)) return 'taken' as const;
      if (holdsSlug(archiveFile, archiveText, slug)) return 'archived' as const;
      const next = insertItem(tasksText, slug, record);
      // Разбор всего файла заново — проверка перед записью, как у правки:
      // негодный `track` отвергается до записи, а не ломает очередь.
      const entries = parseBacklogFile(tasksFile, next);
      if (declaresNeeds(entries)) checkNeeds(entries, parseBacklogFile(archiveFile, archiveText));
      writeBacklogFile(tasksFile, next);
      return 'created' as const;
    }, boardLockWait.current);
    if (outcome !== 'created') {
      sendJson(res, 409, {
        error: `Item ${slug} already exists in ${outcome === 'taken' ? TASKS_FILE : ARCHIVE_FILE}`,
        field: 'slug',
      });
      return;
    }
  } catch (error) {
    if (error instanceof BacklogLockTimeoutError) {
      sendJson(res, 409, { error: error.message });
      return;
    }
    if (isBurnexError(error)) {
      sendJson(res, 400, { error: error.message, ...(error.at === undefined ? {} : { at: error.at }) });
      return;
    }
    sendJson(res, 500, { error: `Could not add the item: ${(error as Error).message}` });
    return;
  }

  // Пункт придёт в очередь обычным тактом наблюдателя событием `backlog`.
  sendJson(res, 201, { ok: true, slug });
};

const AddColumnBodySchema = z
  .object({
    project: z.string().min(1),
    /** Статус, под который заводится колонка. */
    id: z.string().regex(STATUS_PATTERN, 'status must be a word of lowercase latin letters, digits and _'),
    title: z.string().trim().optional(),
    /** Место в раскладке: 0 — самая левая, длина раскладки — самая правая. */
    index: z.number().int().min(0),
  })
  .strict();

/**
 * Завести колонку под статус, которого доска не знает, — ответ на пункт с
 * незнакомым `status` в очереди. Пишет всю раскладку в `.burnex/board.yml`:
 * файла могло не быть, и порядок колонок после первой же добавленной обязан
 * читаться из одного места. Новый вид придёт тактом наблюдателя, как и после
 * переноса.
 */
const handleAddColumn: ApiHandler = async (req, res, env) => {
  let body: string;
  try {
    body = await readBody(req);
  } catch {
    sendJson(res, 413, { error: 'Request body is too large' });
    return;
  }

  let raw: unknown;
  try {
    raw = JSON.parse(body === '' ? '{}' : body) as unknown;
  } catch {
    sendJson(res, 400, { error: 'Request body is not valid JSON' });
    return;
  }

  const parsed = AddColumnBodySchema.safeParse(raw);
  if (!parsed.success) {
    sendJson(res, 400, {
      error: `Request body does not match the format: ${parsed.error.issues[0]?.message ?? 'project, id, index and optional title'}`,
    });
    return;
  }

  const { project: projectKey, id, title, index } = parsed.data;

  const project = shownProjects(env.runsRoot).find((entry) => entry.key === projectKey);
  if (project?.path === undefined) {
    sendJson(res, 400, { error: `Project ${projectKey} is unknown to the projects.json index` });
    return;
  }

  try {
    const next = withColumn(
      readBoardColumns(project.path),
      title === undefined || title === '' ? { id } : { id, title },
      index,
    );
    if (typeof next === 'string') {
      sendJson(res, 400, { error: `Column not added: ${next}` });
      return;
    }
    writeBoardColumns(project.path, next);
  } catch (error) {
    if (isBurnexError(error)) {
      sendJson(res, 400, { error: error.message });
      return;
    }
    sendJson(res, 500, { error: `Could not write the board columns: ${(error as Error).message}` });
    return;
  }

  sendJson(res, 200, { ok: true });
};

export const row = screenRow(declaration.id, ['screens', 'api'], (ctx) => {
  ctx.screens.register(declaration);
  ctx.api.register('POST', '/api/backlog/move', handleMove);
  ctx.api.register('POST', '/api/backlog/item', handleEdit);
  ctx.api.register('POST', '/api/backlog/items', handleCreate);
  ctx.api.register('POST', '/api/board/columns', handleAddColumn);
});
