import { BurnexError } from '../../../kernel/errors.js';
import { hasStepExecutor } from '../contract.js';
import type { Registry } from '../../../kernel/registry.js';
import { interpolateTree, interpolateTypedTree, placeholderNamespaces, type Scope } from './interpolate.js';
import type { Job, Step } from './model.js';

/**
 * Раскрытие отложенных подстановок перед исполнением работы.
 *
 * Пространства `jobs`, `run` и `env` при разборе документа остаются текстом:
 * их значения появляются только по ходу прогона. Раскрываются они здесь, одним
 * проходом по определению работы.
 *
 * Проход по готовой модели, а не повторная сборка из сырого тела, возможен
 * благодаря тому, что отложенный текст переживает подстановку параметров:
 * `with: { change: "${jobs.plan.output.slug}" }` кладёт в `params.change`
 * литерал, `${params.change}` внутри файла работы раскрывается в него же, и к
 * этому моменту поля работы содержат `${jobs.plan.output.slug}` напрямую.
 */

/** Состав пространства `run`. Величины уровня шага приходят переменными
 * окружения `BURNEX_JOB_DIR` и `BURNEX_STEP_DIR`: на уровне работы у них
 * нет значения, и обещать их подстановкой было бы неправдой. */
export interface RunScope {
  readonly id: string;
  readonly dir: string;
  readonly workspace: string;
  /** Каталог черновиков работы — тот же, что доходит до шага `BURNEX_SCRATCH`. */
  readonly scratch: string;
}

export interface JobScopeEntry {
  readonly status: string;
  readonly output?: unknown;
  /** Данные, опубликованные работой по ходу исполнения (`burnex data`). */
  readonly data?: Readonly<Record<string, string>>;
}

/**
 * Переменная, убранная из пространства `env` потому, что подстановка раскрыла
 * бы секрет: сама она — `env` секрета (`name`) либо её значение содержит
 * значение секрета (`value`).
 */
export interface LateWithheld {
  readonly secret: string;
  readonly reason: 'name' | 'value';
}

/** Выход шага той же работы, уже исполненного в этом её исполнении. */
export interface StepScopeEntry {
  readonly output: unknown;
}

export interface LateScope {
  /** Исходы и выходы завершившихся работ. Незавершённых здесь нет. */
  readonly jobs: Readonly<Record<string, JobScopeEntry>>;
  /**
   * Структурированные выходы шагов этой работы, исполненных (или
   * переиспользованных) до текущего. Есть только у раскрытия одного шага
   * (`resolveLateStep`): при раскрытии всей работы ни один её шаг ещё не шёл.
   */
  readonly steps?: Readonly<Record<string, StepScopeEntry>>;
  readonly run: RunScope;
  readonly env: Readonly<Record<string, string>>;
  /**
   * Имена, которых в `env` нет намеренно, и причина. Нужны одному — объяснению
   * отказа: без них вычеркнутая переменная выглядела бы просто необъявленной.
   */
  readonly withheld?: Readonly<Record<string, LateWithheld>>;
  /**
   * Сервисы работы: адрес и порт каждого, известные после выделения портов.
   * У работы без сервисов пусто — ссылка на сервис тогда отказ, а не текст.
   */
  readonly services?: Readonly<Record<string, ServiceScopeEntry>>;
  /**
   * Проход цикла по группе работ, в котором исполняется работа-участник. У
   * работы вне цикла его нет — ссылка на `${loop.*}` тогда отказ, а не текст.
   */
  readonly loop?: LoopScopeEntry;
}

/** Величины прохода для подстановок `${loop.*}` — те же, что в `while` цикла. */
export interface LoopScopeEntry {
  readonly id: string;
  /** Номер прохода с единицы. */
  readonly iteration: number;
  readonly max_iterations: number;
}

/** Величины сервиса для подстановок `${services.<имя>.*}` и `${service.*}`. */
export interface ServiceScopeEntry {
  readonly host: string;
  readonly port?: number;
  readonly url?: string;
}

const RUN_NAMES = ['id', 'dir', 'workspace', 'scratch'];

/**
 * Почему значения нет. Отсутствующее поле выглядит одинаково во всех трёх
 * случаях, а означает разное, и разбираться с этим по пути контекста, который
 * получился с пустотой посередине, пришлось бы уже на три шага дальше.
 */
function explain(scope: LateScope) {
  return (expression: string, namespace: string, path: string): string | undefined => {
    if (namespace === 'steps') {
      const [stepId] = path.split('.');
      if (stepId === undefined || scope.steps === undefined || !(stepId in scope.steps)) {
        return `Шаг ${stepId ?? '?'} к этому моменту не дал структурированного выхода: подстановка доступна только из шага ниже по работе, и только от шага, который вернул выход (agent, script, run с output_schema)`;
      }
      return `Проверьте состав выхода шага ${stepId}`;
    }

    if (namespace === 'run') {
      return `Пространство run содержит только ${RUN_NAMES.join(', ')}; величины уровня шага приходят переменными BURNEX_JOB_DIR и BURNEX_STEP_DIR`;
    }

    if (namespace === 'env') {
      const hit = scope.withheld?.[path];
      if (hit === undefined) return undefined;
      return hit.reason === 'name'
        ? `переменная ${path} — секрет ${hit.secret}; подстановкой он не раскрывается, назовите его в secrets: командного шага`
        : `значение переменной ${path} содержит секрет ${hit.secret}; подстановкой оно не раскрывается`;
    }

    if (namespace === 'services' || namespace === 'service') {
      const [name, field] = namespace === 'service' ? ['', path] : path.split('.');
      const entry = namespace === 'service' ? undefined : scope.services?.[name ?? ''];
      if (namespace === 'services' && entry === undefined) {
        const declared = Object.keys(scope.services ?? {});
        return declared.length === 0
          ? 'У работы нет сервисов: объявите их в services: этой работы'
          : `Сервиса ${name ?? '?'} у работы нет; объявлены: ${declared.join(', ')}`;
      }
      return field === 'port' || field === 'url'
        ? 'Порт и адрес есть только у сервиса с объявленным port (число либо auto)'
        : 'Сервис даёт host, port и url';
    }

    if (namespace === 'loop') {
      return scope.loop === undefined
        ? 'Работа не состоит в цикле: ${loop.*} есть только у участников loops'
        : 'Цикл даёт loop.id, loop.iteration и loop.max_iterations';
    }

    if (namespace !== 'jobs') return undefined;

    const [jobId] = path.split('.');
    if (jobId === undefined || !(jobId in scope.jobs)) {
      return `Работа ${jobId ?? '?'} к этому моменту не завершилась: подстановка доступна только из работы ниже по графу`;
    }

    const entry = scope.jobs[jobId] as JobScopeEntry;

    if (path.split('.')[1] === 'data') {
      const published = Object.keys(entry.data ?? {});
      return published.length === 0
        ? `Работа ${jobId} данных не публиковала: их пишет сама работа командой burnex data`
        : `Работа ${jobId} опубликовала данные ${published.join(', ')}`;
    }

    if (entry.output === undefined) {
      return entry.status === 'success'
        ? `Работа ${jobId} завершилась успехом, но выхода не публикует: объявите output в её определении`
        : `Работа ${jobId} завершилась со статусом ${entry.status}, а выход упавшей работы не публикуется`;
    }

    return `Проверьте состав выхода работы ${jobId}`;
  };
}

/**
 * `input` шага `script` и блок `uses` сняты перед обходом — тем же приёмом,
 * что и `display`.
 *
 * `uses` снимается целиком, а не одним полем: он несёт **вторую копию** тех же
 * нераскрытых значений (`params` — сведённый `with`) и, сверх того, схему
 * параметров манифеста (`paramsSchema`). Общий `interpolateTree` раскрыл бы
 * `${jobs.plan.output.item}` в копии строкой — и упал бы на объекте и списке
 * прежде, чем работа дошла до шага; а `description` или `pattern` схемы, где
 * `${` — литерал автора манифеста, он принял бы за подстановку. Обе величины
 * возвращаются на место в `resolveLate` — `params` наравне с `input`,
 * `paramsSchema` нетронутой.
 */
function omitLateSkipped(step: Step): Step {
  // `fields` шага плагинного вида — та же забота, что и `input`/`uses` ниже
  // (design.md, решение 5): типизированный проход раскрывает его отдельно,
  // ниже в `resolveLate`. `fields` — обязательное поле модели (в отличие от
  // необязательных `input`/`uses`), поэтому снимается не destructure, а
  // подменой на нейтральный `null`, который общий обход пропустит нетронутым.
  if (step.kind === 'plugin') return { ...step, fields: null };
  if (step.kind !== 'script') return step;
  if (step.input === undefined && step.uses === undefined) return step;
  const { input: _input, uses: _uses, ...rest } = step;
  return rest;
}

/**
 * Раскрыть отложенные подстановки в определении работы.
 *
 * Блок `display` через раскрытие не проходит вовсе: его не потребляет ни один
 * шаг — его читает витрина, — а к этому моменту работа ещё не исполнялась и
 * собственных данных не публиковала. Раскрытый здесь, он навсегда застыл бы
 * пустым. Поэтому блок отделяется до обхода и возвращается на место как был.
 *
 * `input` шагов `script` отделяется по той же причине, что и при разборе
 * документа (`expand.ts`, `omitStepInputs`): общий `interpolateTree` раскрыл
 * бы `${jobs.plan.output.item}` строкой, а не объектом. Типизированный проход
 * зовётся здесь же, отдельно на каждый шаг, — теперь уже по-настоящему
 * отложенными `${jobs.*}`, `${run.*}` и `${env.*}`.
 *
 * Блок `uses` шага, собранного из манифеста, отделяется вместе с `input`
 * (`omitLateSkipped`) и возвращается с тем же раскрытым значением: `params`
 * там — та же величина, что и `input` шага, и разъехаться им нельзя, иначе
 * замок и витрина показали бы параметры, отличные от уехавших в `input.json`.
 *
 * Шаги, читающие выходы предыдущих шагов работы (`${steps.*}`), остаются
 * нераскрытыми целиком — их раскрывает `resolveLateStep` перед исполнением.
 *
 * Реестр нужен здесь одному — адресу непроходимой подстановки в полях шага
 * плагинного вида: у вклада с собственной формой записи имя вида в документе
 * не звучит вовсе, и `jobs.build.steps.0.deploy-kind` назвал бы путь, которого
 * в файле нет. Адрес поэтому тот же, что у всех прочих отказов этого вида, —
 * адрес самого шага (design.md изменения `step-kind-document-contract`,
 * Решение 6). Реестр необязателен: раскрытие вызывают и там, где плагинных
 * видов нет вовсе, а вклад без собственной формы записи адресуется своим
 * ключом и без него.
 */
export function resolveLate(job: Job, scope: LateScope, registry?: Registry): Job {
  const { display, steps, services, ...resolvable } = job;
  const lateScope = scopeOf(scope);
  return withJobFile(job, () => {
    const resolved = interpolateTree(resolvable, lateScope, `jobs.${job.id}`).value;
    // Шаг, читающий выходы предыдущих шагов (`${steps.*}`), раскрывается
    // целиком позже — перед своим исполнением (`resolveLateStep`), одним
    // проходом по всем пространствам. Раскрыть его здесь частично значило бы
    // пройти текст дважды: значение выхода работы, подставленное первым
    // проходом, второй принял бы за шаблон.
    const resolvedSteps = steps.map((step, index) =>
      readsStepOutputs(step) ? step : resolveStep(job.id, step, index, lateScope, registry),
    );
    // Сервис раскрывается отдельно, в своей области: `${service.*}` внутри
    // объявления называет его самого, и у каждого сервиса это своё значение.
    const resolvedServices = services?.map((service) =>
      interpolateTree(
        service,
        { ...lateScope, values: { ...lateScope.values, service: scope.services?.[service.name] ?? {} } },
        `jobs.${job.id}.services.${service.name}`,
      ).value,
    );
    const withSteps = {
      ...resolved,
      ...(resolvedServices === undefined ? {} : { services: resolvedServices }),
      steps: resolvedSteps,
    };
    return display === undefined ? withSteps : { ...withSteps, display };
  });
}

/**
 * Обращается ли шаг к выходам предыдущих шагов работы (`${steps.<id>.*}`).
 * Такой шаг `resolveLate` оставляет нераскрытым: его раскрывает
 * `resolveLateStep` перед самым исполнением.
 */
export function readsStepOutputs(step: Step): boolean {
  const visit = (value: unknown): boolean => {
    if (typeof value === 'string') return placeholderNamespaces(value).includes('steps');
    if (Array.isArray(value)) return value.some(visit);
    if (typeof value === 'object' && value !== null) return Object.values(value).some(visit);
    return false;
  };
  return visit(step);
}

/**
 * Раскрыть шаг, читающий выходы предыдущих шагов, — непосредственно перед его
 * исполнением, когда эти выходы уже есть (`scope.steps`). Проход один на все
 * отложенные пространства: `jobs`, `run`, `env` и `steps` раскрываются вместе,
 * по тем же правилам, что и в `resolveLate`.
 */
export function resolveLateStep(job: Job, step: Step, index: number, scope: LateScope, registry?: Registry): Step {
  const lateScope = scopeOf(scope);
  return withJobFile(job, () => resolveStep(job.id, step, index, lateScope, registry));
}

function scopeOf(scope: LateScope): Scope {
  return {
    values: {
      jobs: scope.jobs,
      run: scope.run,
      env: scope.env,
      services: scope.services ?? {},
      // Пространство есть и у работы вне цикла, пустым: иначе поздний проход
      // счёл бы `${loop.*}` литералом от экранирования и отдал бы его шагу.
      loop: scope.loop ?? {},
      ...(scope.steps === undefined ? {} : { steps: scope.steps }),
    },
    deferred: new Set(),
    mode: 'late',
    explain: explain(scope),
  };
}

function resolveStep(jobId: string, original: Step, index: number, lateScope: Scope, registry?: Registry): Step {
  const base = `jobs.${jobId}.steps.${index}`;
  const step = interpolateTree(omitLateSkipped(original), lateScope, base).value;
  if (original.kind === 'plugin' && step.kind === 'plugin') {
    const contribution = registry?.steps.get(original.name);
    const ownDocument =
      contribution !== undefined && hasStepExecutor(contribution) && contribution.document !== undefined;
    const at = ownDocument ? base : `${base}.${original.name}`;
    return { ...step, fields: interpolateTypedTree(original.fields, lateScope, at).value };
  }
  if (original.kind !== 'script' || step.kind !== 'script') return step;
  if (original.input === undefined && original.uses === undefined) return step;
  // Место объявления в документе: у шага `uses` это `with`, у шага
  // `script` — `input`. Сообщение о непроходимой подстановке должно
  // называть ключ, который автор действительно писал.
  const at = original.uses === undefined ? `${base}.input` : `${base}.with`;
  const input =
    original.input === undefined
      ? undefined
      : interpolateTypedTree(original.input, lateScope, at).value;
  // `params` блока `uses` и `input` шага — одна и та же величина:
  // `expand.ts` кладёт в `input` ровно сведённый `with`. Раскрытая один
  // раз, она ставится обеим, чтобы замок и `input.json` не разъехались.
  const params =
    original.uses?.params === undefined
      ? undefined
      : original.uses.params === original.input
        ? (input as Readonly<Record<string, unknown>>)
        : interpolateTypedTree(original.uses.params, lateScope, at).value;
  return {
    ...step,
    ...(input === undefined ? {} : { input }),
    ...(original.uses === undefined
      ? {}
      : { uses: { ...original.uses, ...(params === undefined ? {} : { params }) } }),
  };
}

/**
 * Файл, из которого пришло определение, интерполятору неизвестен, а без него
 * сообщение не говорит, где искать.
 */
function withJobFile<T>(job: Job, resolve: () => T): T {
  try {
    return resolve();
  } catch (error) {
    if (error instanceof BurnexError && error.file === undefined) {
      throw new BurnexError(error.message, {
        file: job.source,
        ...(error.at === undefined ? {} : { at: error.at }),
        ...(error.hint === undefined ? {} : { hint: error.hint }),
      });
    }
    throw error;
  }
}
