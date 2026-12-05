import { randomBytes } from 'node:crypto';
import {
  appendFileSync,
  closeSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeSync,
} from 'node:fs';
import { basename, dirname, join } from 'node:path';

import { BurnexError } from '../../../../kernel/errors.js';
import { removeFile } from '../../../../kernel/fs/remove.js';
import { isProcessAlive } from '../../../../kernel/process.js';
import { JOURNAL_FORMAT } from './format.js';
import { createMasker, type Masker } from './mask.js';
import {
  actionFilePath,
  decisionRecordPath,
  jobDir,
  jobScratchDir,
  judgeCallDir,
  makeRunId,
  projectKey,
  runPaths,
  scriptCallDir,
  stepDir,
  type RunPaths,
} from './paths.js';
import type {
  ContextReport,
  DecisionRequestFile,
  Event,
  EventInput,
  ExpectReport,
  RunManifest,
  RunStatus,
  UsageReport,
} from './schema.js';

const DIR_MODE = 0o700;
const FILE_MODE = 0o600;

/**
 * Файлы шага, которые журнал пишет как данные, а не как журнал: их читает
 * скрипт шага или работа ниже по графу, и маскирование изменило бы прочитанное.
 */
const UNMASKED_STEP_FILES: ReadonlySet<string> = new Set(['input.json', 'output.json', 'diff.patch']);

/**
 * Сколько отказов наблюдателя подряд журнал терпит, прежде чем отключить его.
 *
 * Отказ обычно устойчив, а не случаен: закрытый поток вывода (`burnex run |
 * head`) валит печать на каждом событии. Без предела каждое событие прогона
 * тянуло бы за собой `bookkeeping.failed`, и файл событий удваивался бы до
 * самого конца.
 */
const OBSERVER_FAILURE_LIMIT = 3;

/**
 * Событие, после которого файл событий сбрасывается на диск, — конец прогона.
 * Сбрасывать каждую строку незачем: сброс — это простой цикла событий посреди
 * исполнения, а исход работ и шагов держит `status.json`.
 */
const DURABLE_EVENT: Event['kind'] = 'run.finished';

/**
 * Сколько раз запись указателя проектов перечитывается и повторяется, если
 * её затёр сосед: два прогона разных проектов стартуют разом, оба читают
 * указатель и оба пишут его целиком.
 */
const INDEX_WRITE_ATTEMPTS = 3;

/**
 * Запись журнала.
 *
 * События дописываются построчно, состояние заменяется целиком через
 * временный файл и переименование: читатель с сопровождением никогда не должен
 * увидеть половину JSON-документа, а переименование в пределах файловой
 * системы атомарно.
 */
export class RunJournal {
  readonly paths: RunPaths;
  readonly projectRoot: string;
  private sequence = 0;
  /** Снимается, когда наблюдатель отказал подряд `OBSERVER_FAILURE_LIMIT` раз. */
  private onEvent: ((event: Event) => void) | undefined;
  /** Подавляет повторный вход: неудача наблюдателя не должна звать его снова на себе. */
  private deliveringEvent = false;
  private observerFailures = 0;
  /**
   * Веха последней записи состояния — см. `writeStatus`. Начальная — идущий
   * прогон без завершённых работ: первая запись состояния вехой не считается.
   */
  private lastMilestone = STARTING_MILESTONE;

  /**
   * Маскировщик значений секретов прогона. Публичный: потоки шагов и агента
   * пишутся не журналом, а процессом (`exec/process.ts`), и берут маскировщик
   * отсюда — единственное место, где значения собраны.
   */
  readonly masker: Masker;

  private constructor(
    paths: RunPaths,
    projectRoot: string,
    onEvent: ((event: Event) => void) | undefined,
    masker: Masker,
  ) {
    this.paths = paths;
    this.projectRoot = projectRoot;
    this.onEvent = onEvent;
    this.masker = masker;
  }

  static create(options: {
    readonly runsRoot: string;
    readonly projectRoot: string;
    readonly now?: Date;
    readonly runId?: string;
    /**
     * Значения разрешённых секретов прогона: журнал заменяет их на `***` во
     * всём текстовом, что пишет (события, файлы шага), и отдаёт маскировщик
     * тем, кто пишет потоки. Значения нигде не сохраняются.
     */
    readonly secrets?: Iterable<string>;
    /** Вызывается после того, как событие дописано в файл, — тем же составом и в том же порядке. */
    readonly onEvent?: (event: Event) => void;
  }): RunJournal {
    const key = projectKey(options.projectRoot);
    const runId =
      options.runId ?? makeRunId(options.now ?? new Date(), randomBytes(3).toString('hex'));
    const paths = runPaths(options.runsRoot, key, runId);

    mkdirSync(paths.dir, { recursive: true, mode: DIR_MODE });
    mkdirSync(paths.artifacts, { recursive: true, mode: DIR_MODE });
    mkdirSync(paths.jobs, { recursive: true, mode: DIR_MODE });
    mkdirSync(paths.anchors, { recursive: true, mode: DIR_MODE });

    const journal = new RunJournal(paths, options.projectRoot, options.onEvent, createMasker(options.secrets ?? []));
    journal.updateProjectIndex(options.runsRoot, key);
    journal.linkLatest();
    return journal;
  }

  /**
   * Соответствие ключа и пути: без него по каталогу прогонов не
   * сориентироваться. Указатель — учёт, а не состояние прогона: отказ его
   * записи прогон не роняет, запись появится со следующим прогоном проекта.
   *
   * Указатель читается и пишется целиком, без блокировки, поэтому запись
   * сверяется чтением: сосед, стартовавший в то же мгновение, мог затереть
   * её своей, и тогда она повторяется поверх его версии.
   */
  private updateProjectIndex(runsRoot: string, key: string): void {
    const indexPath = join(runsRoot, 'projects.json');
    const readIndex = (): Record<string, { path: string; last_run: string }> => {
      try {
        return JSON.parse(readFileIfExists(indexPath) ?? '{}') as Record<string, { path: string; last_run: string }>;
      } catch {
        // Повреждённый указатель не повод ронять прогон — он перезапишется.
        return {};
      }
    };
    try {
      sweepStaleTemporaries(runsRoot);
      for (let attempt = 0; attempt < INDEX_WRITE_ATTEMPTS; attempt += 1) {
        const index = readIndex();
        index[key] = { path: this.projectRoot, last_run: new Date().toISOString() };
        atomicWrite(indexPath, `${JSON.stringify(index, null, 2)}\n`);
        if (readIndex()[key]?.path === this.projectRoot) return;
      }
    } catch {
      // Прогон адресуется каталогом; без записи указателя проект покажется
      // без пути, пока её не допишет следующий прогон.
    }
  }

  private linkLatest(): void {
    const link = join(this.paths.projectDir, 'latest');
    try {
      removeFile(link);
      symlinkSync(this.paths.runId, link);
    } catch {
      // На платформах без символических ссылок отсутствие ярлыка не мешает
      // работе: прогон адресуется идентификатором.
    }
  }

  event(input: EventInput): void {
    // Маскируется до записи и до уведомления: наблюдатель (витрина, лента)
    // получает то же, что лежит в файле, — ни одна копия события не выдаёт
    // значение.
    const event = this.masker.maskValue({ ts: new Date().toISOString(), seq: this.sequence++, ...input }) as Event;
    appendLine(this.paths.events, JSON.stringify(event), event.kind === DURABLE_EVENT);
    this.notify(event);
  }

  /**
   * Доставить событие наблюдателю после того, как оно уже легло в файл.
   *
   * Исключение наблюдателя гасится и превращается в `bookkeeping.failed` — тем
   * же путём, что и прочий внутренний учёт (`parts/pipeline/run/bookkeeping.ts`):
   * сломанная печать не имеет права остановить прогон. `deliveringEvent`
   * защищает от рекурсии: запись `bookkeeping.failed`, случившаяся отсюда же,
   * идёт через `event()` и значит через `notify()` снова, но, пока флаг
   * поднят, наблюдатель на неё не зовётся.
   *
   * Устойчивый отказ отключает наблюдение после `OBSERVER_FAILURE_LIMIT`
   * неудач подряд: журнал важнее печати и не должен наполняться жалобами на
   * неё. Удачная доставка счётчик обнуляет.
   */
  private notify(event: Event): void {
    if (this.onEvent === undefined || this.deliveringEvent) return;
    this.deliveringEvent = true;
    try {
      this.onEvent(event);
      this.observerFailures = 0;
    } catch (error) {
      this.observerFailures += 1;
      const detached = this.observerFailures >= OBSERVER_FAILURE_LIMIT;
      if (detached) this.onEvent = undefined;
      this.event({
        kind: 'bookkeeping.failed',
        operation: detached
          ? 'наблюдение за событием (отключено после повторных отказов)'
          : 'наблюдение за событием',
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      this.deliveringEvent = false;
    }
  }

  /**
   * `format` не берётся от вызывающего: поле, которое нужно не забыть
   * передать, однажды забудут — ровно так исходная беда и появилась.
   * Писатель проставляет действующую версию сам, поверх переданного
   * манифеста, и обе записи прогона — начальная и финальная — несут её.
   *
   * На диск сбрасывается финальная запись — та, что несёт исход: начальная
   * лежит на пути старта прогона, а потерять её вместе с питанием значит
   * потерять прогон, который ещё ничего не успел.
   */
  writeManifest(manifest: Omit<RunManifest, 'format'>): void {
    const versioned: RunManifest = { ...manifest, format: JOURNAL_FORMAT };
    const durable = manifest.finished_at !== undefined;
    atomicWrite(this.paths.manifest, `${JSON.stringify(versioned, null, 2)}\n`, { durable });
  }

  /**
   * Состояние прогона — то, по чему после обрыва решают, что прогон успел.
   * Заменяется оно атомарно всегда, а на диск сбрасывается на вехах: когда
   * завершилась работа или завершился сам прогон. Остальные записи (старт
   * работы и шага, расход, пробуждение, ожидание решения) идут без сброса:
   * сброс — несколько миллисекунд простоя цикла событий, под нагрузкой
   * десятки, — и на пути шага он стоил бы прогону больше, чем стоит потеря
   * записи. После отключения питания на диске остаётся состояние последней
   * вехи, а не обрывок: завершённые работы возобновление переиспользует, а
   * работу, шедшую в момент аварии, переисполняет.
   *
   * Сводка расхода сбрасывается только подведённой: накапливаемая
   * переписывается следующим же шагом.
   */
  writeStatus(status: RunStatus): void {
    const milestone = statusMilestone(status);
    const durable = milestone !== this.lastMilestone;
    atomicWrite(this.paths.status, `${JSON.stringify(status, null, 2)}\n`, { durable });
    this.lastMilestone = milestone;
  }

  writeUsage(usage: UsageReport): void {
    atomicWrite(this.paths.usage, `${JSON.stringify(usage, null, 2)}\n`, { durable: usage.partial !== true });
  }

  writeLock(content: string): void {
    atomicWrite(this.paths.lock, content);
  }

  /**
   * Создать каталог работы и вернуть его путь. Каталог черновиков заводится
   * тут же, до первого шага: обещание переменной `BURNEX_SCRATCH` не должно
   * зависеть от того, обратится ли к ней хоть один шаг.
   */
  prepareJob(jobId: string): string {
    const dir = jobDir(this.paths, jobId);
    mkdirSync(dir, { recursive: true, mode: DIR_MODE });
    mkdirSync(jobScratchDir(this.paths, jobId), { recursive: true, mode: DIR_MODE });
    return dir;
  }

  /** Записать JSON в каталог работы. */
  writeJobJson(jobId: string, name: string, value: unknown): string {
    return this.writeStepJson(jobDir(this.paths, jobId), name, value);
  }

  /** Создать каталог шага и вернуть его путь. */
  prepareStep(
    jobId: string,
    index: number,
    stepId: string,
    iteration?: number,
    jobAttempt?: number,
    loopPass?: number,
  ): string {
    const dir = stepDir(this.paths, jobId, index, stepId, iteration, jobAttempt, loopPass);
    mkdirSync(dir, { recursive: true, mode: DIR_MODE });
    return dir;
  }

  /** Создать каталог вызова судьи и вернуть его путь. */
  prepareJudgeCall(stepDirPath: string, n: number): string {
    const dir = judgeCallDir(stepDirPath, n);
    mkdirSync(dir, { recursive: true, mode: DIR_MODE });
    return dir;
  }

  /** Создать каталог вызова предиката script и вернуть его путь. */
  prepareScriptCall(stepDirPath: string, n: number): string {
    const dir = scriptCallDir(stepDirPath, n);
    mkdirSync(dir, { recursive: true, mode: DIR_MODE });
    return dir;
  }

  writeStepFile(dir: string, name: string, content: string): string {
    const path = join(dir, name);
    // Сюда идёт и `prompt.txt` судьи, и логи шага плагинного вида: выход
    // предыдущей работы, вставленный в промпт, мог нести значение секрета.
    // Данные маскированию не подлежат — правка исказила бы то, что читают
    // скрипт (`input.json`) и работы ниже по графу (`output.json`), а патч
    // принадлежит дереву (`secrets-named-providers`, design.md, «Risks»).
    atomicWrite(path, UNMASKED_STEP_FILES.has(name) ? content : this.masker.mask(content));
    return path;
  }

  /**
   * Записать внешнее действие шага, не совершённое в shadow-режиме. Идёт через
   * `writeStepFile`, то есть через маскировщик: промпт и `input` могли нести
   * значение секрета.
   */
  writeActionRecord(stepDirPath: string, n: number, record: unknown): string {
    return this.writeStepJson(stepDirPath, basename(actionFilePath(stepDirPath, n)), record);
  }

  writeStepJson(dir: string, name: string, value: unknown): string {
    return this.writeStepFile(dir, name, `${JSON.stringify(value, null, 2)}\n`);
  }

  /**
   * Дописать запись строкой NDJSON в файл шага — ленту, читаемую по ходу шага
   * (`discussion.ndjson`, `review-discussion`). Маскируется, как событие:
   * реплики модели могли процитировать значение секрета.
   */
  appendStepLine(dir: string, name: string, value: unknown): string {
    const path = join(dir, name);
    appendFileSync(path, `${JSON.stringify(this.masker.maskValue(value))}\n`, { mode: FILE_MODE });
    return path;
  }

  writeContextReport(dir: string, report: ContextReport): string {
    return this.writeStepJson(dir, 'context.json', report);
  }

  writeExpectReport(dir: string, report: ExpectReport): string {
    return this.writeStepJson(dir, 'expect.json', report);
  }

  /** Опубликовать структурированный выход работы. */
  writeArtifact(jobId: string, value: unknown): string {
    const path = join(this.paths.artifacts, `${jobId}.json`);
    atomicWrite(path, `${JSON.stringify(value, null, 2)}\n`);
    return path;
  }
}

/**
 * Записать решение по ожиданию (`user-decision-steps`, design.md решение 5):
 * единственный писатель — `burnex decide`, атомарной заменой, тем же
 * приёмом, что и прочие файлы журнала. Файл не удаляется прочтением — он
 * след, а не почтовый ящик: ждущий процесс лишь опрашивает каталог.
 */
export function writeDecisionRecord(paths: RunPaths, waitId: string, record: DecisionRequestFile): void {
  mkdirSync(paths.decisions, { recursive: true, mode: DIR_MODE });
  atomicWrite(decisionRecordPath(paths, waitId), `${JSON.stringify(record, null, 2)}\n`);
}

/** Суффикс временного файла атомарной записи: `<файл>.tmp-<pid>`. */
const TEMPORARY_SUFFIX = /\.tmp-(\d+)$/;

/** Имя временного файла атомарной записи — след оборванной записи, а не данные. */
export function isJournalTemporary(name: string): boolean {
  return TEMPORARY_SUFFIX.test(name);
}

/**
 * Веха состояния: статус прогона и исходы завершённых работ одной строкой.
 * Запись состояния с новой вехой сбрасывается на диск, с прежней — нет.
 */
const STARTING_MILESTONE = 'running|';

function statusMilestone(status: RunStatus): string {
  const finished = status.jobs
    .filter((job) => job.status !== 'pending' && job.status !== 'running')
    .map((job) => `${job.id}:${job.status}`);
  return `${status.status}|${finished.join('|')}`;
}

export interface AtomicWriteOptions {
  /**
   * Сбросить файл на диск до переименования и каталог — после него. Без
   * сброса переименование атомарно для читателя, но не для отключения
   * питания: файловая система вправе записать имя раньше содержимого, и после
   * перезагрузки на месте документа оказался бы пустой файл.
   */
  readonly durable?: boolean;
}

/** Замена файла целиком: сначала временный, затем переименование. */
export function atomicWrite(path: string, content: string, options: AtomicWriteOptions = {}): void {
  const temporary = `${path}.tmp-${process.pid}`;
  try {
    const descriptor = openSync(temporary, 'w', FILE_MODE);
    try {
      writeSync(descriptor, content);
      if (options.durable === true) fsyncSync(descriptor);
    } finally {
      closeSync(descriptor);
    }
    renameSync(temporary, path);
  } catch (error) {
    rmSync(temporary, { force: true });
    throw new BurnexError(`Не удалось записать ${path}: ${(error as Error).message}`, {
      file: path,
      cause: error,
    });
  }
  if (options.durable === true) syncDirectory(dirname(path));
}

/**
 * Сбросить каталог: переименование — запись каталога, и без сброса оно может
 * не пережить отключение питания. Не всякая платформа это умеет (Windows
 * каталог на запись не открывает) — документ уже заменён, и отказ сброса на
 * исход записи не влияет.
 */
function syncDirectory(dir: string): void {
  try {
    const descriptor = openSync(dir, 'r');
    try {
      fsyncSync(descriptor);
    } finally {
      closeSync(descriptor);
    }
  } catch {
    // См. выше: сброс каталога — усиление, а не условие записи.
  }
}

/** Дописать строку в файл; `durable` сбрасывает файл на диск. */
function appendLine(path: string, line: string, durable: boolean): void {
  if (!durable) {
    appendFileSync(path, `${line}\n`, { mode: FILE_MODE });
    return;
  }
  const descriptor = openSync(path, 'a', FILE_MODE);
  try {
    writeSync(descriptor, `${line}\n`);
    fsyncSync(descriptor);
  } finally {
    closeSync(descriptor);
  }
}

/**
 * Снять временные файлы атомарной записи, оставшиеся от умерших процессов:
 * запись, оборванная между созданием временного файла и переименованием,
 * оставляет `<файл>.tmp-<pid>` навсегда. Файл живого процесса не трогается —
 * это запись, идущая прямо сейчас. Каталоги из `skip` не обходятся: в каталоге
 * прогона рядом с журналом лежат рабочие деревья и черновики шагов, и чужие
 * файлы там уборке не принадлежат.
 *
 * Возвращает число снятых файлов. Отказ чтения или снятия молча пропускается:
 * уборка мусора не вправе мешать тому, кто её позвал.
 */
export function sweepStaleTemporaries(
  dir: string,
  options: { readonly recursive?: boolean; readonly skip?: ReadonlySet<string> } = {},
): number {
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return 0;
  }

  let removed = 0;
  for (const entry of entries) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (options.recursive === true && options.skip?.has(entry.name) !== true) {
        removed += sweepStaleTemporaries(full, options);
      }
      continue;
    }
    const pid = Number(TEMPORARY_SUFFIX.exec(entry.name)?.[1]);
    if (!entry.isFile() || Number.isNaN(pid) || pid === process.pid || isProcessAlive(pid)) continue;
    try {
      removeFile(full);
      removed += 1;
    } catch {
      // Не сняли сейчас — снимет следующая уборка.
    }
  }
  return removed;
}

function readFileIfExists(path: string): string | undefined {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return undefined;
  }
}
