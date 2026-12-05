import type { BackendView, InputFieldView, PipelineView, ProfileView } from './api';
import { fmtDuration, fmtMoney, fmtTokens } from './format';
import { envOfRows, parseEnvLines, type EnvRow } from './runLaunchEnv';
import type { TypicalRun } from './runView';
import { inputErrors } from '../../src/parts/ui/runLaunch/inputCheck';

/**
 * Логика формы запуска без отрисовки (`ui-run-launch-dialog`): что предвыбрать,
 * что форма знает о пайплайне заранее и какое тело уходит в `POST /api/run`.
 * Компонент только держит состояние и рисует — решения принимаются здесь, где
 * их проверяет тест.
 */

/** Название входа, которым пайплайн принимает слаг пункта доски. */
export const ITEM_INPUT = 'item';

/** Запись агента «по умолчанию»: поле пусто, и в запрос флаг не попадает. */
export const DEFAULT_AGENT = '';

export interface LaunchPayload {
  readonly project: string;
  readonly pipeline: string;
  readonly inputs?: Readonly<Record<string, string>>;
  readonly env?: Readonly<Record<string, string>>;
  readonly shadow?: boolean;
  readonly agent?: string;
}

/** Что набрано в форме. Пустые поля в запрос не попадают. */
export interface LaunchDraft {
  readonly project: string;
  readonly pipeline: string;
  readonly inputs: Readonly<Record<string, string>>;
  /** Строки `KEY=VALUE` одним текстом, как их набрали. */
  readonly envText: string;
  readonly shadow: boolean;
  readonly agent: string;
  /** Входы взяты из прошлого запуска этого пайплайна в этом браузере — форма говорит об этом и даёт их сбросить. */
  readonly recalled?: boolean;
}

/**
 * Предзаполнение формы из контекста вызова: карточка пайплайна знает проект и
 * файл, страница прогона — ещё и входы, env, режим и агента прошлого запуска
 * («запустить снова»). Всё необязательно: чего нет, форма выбирает как прежде.
 */
export interface LaunchPrefill {
  readonly projectKey?: string;
  /** Файл пайплайна тем же видом, что `PipelineView.file`. */
  readonly pipeline?: string;
  readonly inputs?: Readonly<Record<string, string>>;
  readonly env?: Readonly<Record<string, string>>;
  readonly shadow?: boolean;
  readonly agent?: string;
  /** Слаг и заголовок пункта доски. */
  readonly item?: { readonly slug: string; readonly title: string };
}

export interface LaunchProject {
  readonly key: string;
  readonly path: string;
}

/** Проекты, у которых витрина нашла пайплайны, — в порядке появления. */
export function projectsOf(pipelines: readonly PipelineView[]): LaunchProject[] {
  const seen = new Map<string, LaunchProject>();
  for (const pipeline of pipelines) {
    if (!seen.has(pipeline.projectKey)) seen.set(pipeline.projectKey, { key: pipeline.projectKey, path: pipeline.projectPath });
  }
  return [...seen.values()];
}

/** Пайплайны проекта, которые разбираются: сломанный файл виден отдельно, выбрать его нельзя. */
export function runnableOf(pipelines: readonly PipelineView[], projectKey: string): PipelineView[] {
  return pipelines.filter((pipeline) => pipeline.projectKey === projectKey && pipeline.error === undefined);
}

/**
 * Предвыбранный пайплайн: при пункте доски — тот, кто принимает вход `item`
 * (иначе запуск потерял бы выбранный пункт), и только потом первый по порядку.
 */
export function initialPipeline(runnable: readonly PipelineView[], item: string | undefined): PipelineView | undefined {
  if (item !== undefined) {
    const takesItem = runnable.find((pipeline) => pipeline.inputs.includes(ITEM_INPUT));
    if (takesItem !== undefined) return takesItem;
  }
  return runnable[0];
}

/** Входы выбранного пайплайна: слаг пункта подставлен тому, кто объявил `item`. */
export function initialInputs(pipeline: PipelineView | undefined, item: string | undefined): Record<string, string> {
  if (pipeline === undefined || item === undefined || !pipeline.inputs.includes(ITEM_INPUT)) return {};
  return { [ITEM_INPUT]: item };
}

/**
 * Черновик формы при открытии и при смене проекта. Предзаполнение относится к
 * названному в нём пайплайну: когда его в проекте нет (файл переименован,
 * выбран другой проект), форма берёт первый пайплайн и не переносит на него
 * чужие входы и env — они стали бы ошибкой, о которой пользователь не просил.
 * Вход, которого пайплайн больше не объявляет, отбрасывается по той же
 * причине; shadow включается, только если пайплайн к нему готов.
 */
export function draftFor(
  pipelines: readonly PipelineView[],
  prefill: LaunchPrefill,
  projectKey?: string,
  recall?: Recall,
): LaunchDraft {
  const project = projectKey ?? prefill.projectKey ?? projectsOf(pipelines)[0]?.key ?? '';
  const runnable = runnableOf(pipelines, project);
  const named = prefill.pipeline === undefined ? undefined : runnable.find((entry) => entry.file === prefill.pipeline);
  const pipeline = named ?? initialPipeline(runnable, prefill.item?.slug);
  const carried = named !== undefined && project === (prefill.projectKey ?? project);

  const inputs: Record<string, string> = initialInputs(pipeline, prefill.item?.slug);
  if (carried && pipeline !== undefined) {
    for (const [name, value] of Object.entries(prefill.inputs ?? {})) {
      if (pipeline.inputs.includes(name)) inputs[name] = value;
    }
  }
  // Входы прошлого запуска — только когда контекст вызова своих не принёс:
  // «запустить снова» и пункт доски сильнее памяти браузера.
  const recalled = carried && prefill.inputs !== undefined ? {} : recalledInputs(pipeline, recall, inputs);
  Object.assign(inputs, recalled);

  return {
    project,
    pipeline: pipeline?.file ?? '',
    inputs,
    envText: carried
      ? Object.entries(prefill.env ?? {})
          .map(([name, value]) => `${name}=${value}`)
          .join('\n')
      : '',
    shadow: carried && prefill.shadow === true && pipeline?.shadow.ready === true,
    agent: carried ? (prefill.agent ?? DEFAULT_AGENT) : DEFAULT_AGENT,
    ...(Object.keys(recalled).length === 0 ? {} : { recalled: true }),
  };
}

/** Память браузера о прошлых входах пайплайна; без неё форма ничего не вспоминает. */
export type Recall = (pipeline: PipelineView) => Readonly<Record<string, string>> | undefined;

/**
 * Вспомненные входы, которые ещё объявлены и не заняты контекстом вызова
 * (слаг пункта доски не перекрывается памятью).
 */
export function recalledInputs(
  pipeline: PipelineView | undefined,
  recall: Recall | undefined,
  taken: Readonly<Record<string, string>> = {},
): Record<string, string> {
  if (pipeline === undefined || recall === undefined) return {};
  const out: Record<string, string> = {};
  for (const [name, value] of Object.entries(recall(pipeline) ?? {})) {
    if (pipeline.inputs.includes(name) && !(name in taken) && !looksSecret(name)) out[name] = value;
  }
  return out;
}

/** Поля входов: объявления от демона, а у прежнего демона — строковые поля по именам. */
export function launchFields(pipeline: PipelineView): readonly InputFieldView[] {
  return pipeline.inputFields ?? pipeline.inputs.map((name) => ({ name, type: 'string' as const, required: false }));
}

/** Сколько необязательных полей видно сразу; больше — сворачиваются под «More options». */
export const VISIBLE_OPTIONAL_INPUTS = 4;

/**
 * Порядок формы: обязательные — первыми (с них начинается запуск), прочие —
 * после, в порядке документа; длинный хвост необязательных сворачивается.
 */
export function inputLayout(fields: readonly InputFieldView[]): {
  readonly required: readonly InputFieldView[];
  readonly optional: readonly InputFieldView[];
  readonly collapseOptional: boolean;
} {
  const required = fields.filter((field) => field.required);
  const optional = fields.filter((field) => !field.required);
  return { required, optional, collapseOptional: optional.length > VISIBLE_OPTIONAL_INPUTS };
}

/**
 * Подпись поля: `skip_review` → «Skip review», сокращения — заглавными
 * (`qa_rounds` → «QA rounds», см. `ACRONYMS`). Только у имени из строчных
 * слов через `_` или `-` — там обратное преобразование однозначно; прочие
 * имена (`maxRetries`, `API_URL`) остаются как есть.
 */
export function inputLabel(name: string): string {
  if (!/^[a-z][a-z0-9]*(?:[_-][a-z0-9]+)*$/.test(name)) return name;
  const words = name.split(/[_-]/);
  const first = words[0] ?? '';
  // Сокращение пишется по-своему и в начале подписи: «i18n locale», а не «I18n locale».
  const head = ACRONYMS[first] ?? `${first.charAt(0).toUpperCase()}${first.slice(1)}`;
  return [head, ...words.slice(1).map((word) => ACRONYMS[word] ?? word)].join(' ');
}

/**
 * Известные сокращения в подписи поля — в принятом написании:
 * `qa_rounds` → «QA rounds», `base_url` → «Base URL», `i18n_locale` → «i18n locale».
 */
const ACRONYMS: Readonly<Record<string, string>> = {
  id: 'ID',
  ids: 'IDs',
  url: 'URL',
  urls: 'URLs',
  uri: 'URI',
  api: 'API',
  ui: 'UI',
  ux: 'UX',
  ci: 'CI',
  cd: 'CD',
  qa: 'QA',
  pr: 'PR',
  prs: 'PRs',
  llm: 'LLM',
  sdk: 'SDK',
  cli: 'CLI',
  json: 'JSON',
  yaml: 'YAML',
  html: 'HTML',
  css: 'CSS',
  sql: 'SQL',
  http: 'HTTP',
  https: 'HTTPS',
  ssh: 'SSH',
  ttl: 'TTL',
  i18n: 'i18n',
};

/** Имя похоже на секрет: значение такого входа браузер не запоминает. */
export function looksSecret(name: string): boolean {
  return /secret|token|passw|api[_-]?key|credential|private[_-]?key|auth|cookie|session/i.test(name);
}

/** Значение поля, каким его видит человек: набранное, иначе умолчание пайплайна. */
export function shownValue(field: InputFieldView, draft: Pick<LaunchDraft, 'inputs'>): string {
  const typed = draft.inputs[field.name];
  if (typed !== undefined) return typed;
  return field.default === undefined ? '' : String(field.default);
}

/** Значение набрано человеком и отличается от умолчания — есть что сбрасывать. */
export function differsFromDefault(field: InputFieldView, draft: Pick<LaunchDraft, 'inputs'>): boolean {
  const typed = draft.inputs[field.name];
  return field.default !== undefined && typed !== undefined && typed !== String(field.default);
}

/** Отказы полей входов до отправки — теми же словами, что ответил бы демон. */
export function draftInputErrors(draft: LaunchDraft, pipeline: PipelineView): Record<string, string> {
  return inputErrors(launchFields(pipeline), buildLaunchBody(draft, pipeline).inputs ?? {});
}

/** Ключ памяти браузера: входы прошлых запусков по пайплайнам. */
export const REMEMBERED_INPUTS_KEY = 'burnex.launch.inputs';
/** Сколько пайплайнов память держит: старшие вытесняются. */
const REMEMBERED_PIPELINES = 50;

type InputStorage = Pick<Storage, 'getItem' | 'setItem'>;

function rememberedKey(pipeline: Pick<PipelineView, 'projectKey' | 'file'>): string {
  return `${pipeline.projectKey}::${pipeline.file}`;
}

function readAll(storage: InputStorage | undefined): Record<string, Record<string, string>> {
  try {
    const parsed = JSON.parse(storage?.getItem(REMEMBERED_INPUTS_KEY) ?? '{}') as unknown;
    return parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, Record<string, string>>)
      : {};
  } catch {
    return {};
  }
}

/** Входы прошлого запуска пайплайна в этом браузере. */
export function readRememberedInputs(
  storage: InputStorage | undefined,
  pipeline: Pick<PipelineView, 'projectKey' | 'file'>,
): Record<string, string> | undefined {
  const entry = readAll(storage)[rememberedKey(pipeline)];
  if (entry === undefined || typeof entry !== 'object') return undefined;
  return Object.fromEntries(Object.entries(entry).filter(([, value]) => typeof value === 'string'));
}

/**
 * Запомнить входы принятого запуска. Значения входов с «секретным» именем не
 * пишутся никогда: `localStorage` читает любой скрипт страницы.
 */
export function rememberInputs(
  storage: InputStorage | undefined,
  pipeline: Pick<PipelineView, 'projectKey' | 'file'>,
  inputs: Readonly<Record<string, string>>,
): void {
  if (storage === undefined) return;
  const kept = Object.fromEntries(Object.entries(inputs).filter(([name]) => !looksSecret(name)));
  const all = readAll(storage);
  delete all[rememberedKey(pipeline)];
  const next = Object.keys(kept).length === 0 ? all : { ...all, [rememberedKey(pipeline)]: kept };
  const keys = Object.keys(next);
  for (const key of keys.slice(0, Math.max(0, keys.length - REMEMBERED_PIPELINES))) delete next[key];
  try {
    storage.setItem(REMEMBERED_INPUTS_KEY, JSON.stringify(next));
  } catch {
    // Хранилище переполнено или выключено — запуск от памяти не зависит.
  }
}

/** Хранилище браузера, если оно доступно. */
export function browserStorage(): InputStorage | undefined {
  try {
    const storage = globalThis.localStorage as InputStorage | undefined;
    return typeof storage?.getItem === 'function' ? storage : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Во что обойдётся запуск, одной приглушённой строкой у кнопки «Run»:
 * объявленный бюджет и обычный прогон по истории. Пусто — сказать нечего.
 */
export function launchCostLine(pipeline: PipelineView, typical: TypicalRun | undefined): string | undefined {
  const budget = pipeline.budget;
  const limits = [
    budget?.costUsd === undefined ? undefined : fmtMoney(budget.costUsd),
    budget?.tokens === undefined ? undefined : `${fmtTokens(budget.tokens)} tokens`,
    budget?.wallclockMs === undefined ? undefined : fmtDuration(budget.wallclockMs),
  ].filter((part): part is string => part !== undefined);
  const usual = [
    typical?.durationMs === undefined ? undefined : fmtDuration(typical.durationMs),
    typical?.costUsd === undefined ? undefined : fmtMoney(typical.costUsd),
  ].filter((part): part is string => part !== undefined);
  const parts = [
    limits.length === 0 ? undefined : `Budget ${limits.join(' · ')}`,
    usual.length === 0 ? undefined : `usually ${usual.join(' · ')}`,
  ].filter((part): part is string => part !== undefined);
  return parts.length === 0 ? undefined : parts.join(' — ');
}

/**
 * Сколько шагов выбор агента реально затронет: те, где слой `config`
 * (`defaults.agent`, куда кладётся флаг) сильнее нынешнего источника агента.
 * Это шаги из самого `config`, а под `agent_policy: fallback` ещё и шаги с
 * агентом корня документа: там корень слабее `defaults.agent`
 * (`src/parts/pipeline/document/agentChoice.ts`, RANK). Агент шага и работы,
 * `pipeline_agents` и `step_agents` сильнее флага при любой политике — форма
 * показывает число, чтобы выбор не был невидимым.
 */
export function agentImpact(pipeline: PipelineView): { readonly affected: number; readonly agentSteps: number } {
  const yieldsToFlag = (layer: string | undefined): boolean =>
    layer === 'config' || (layer === 'pipeline' && pipeline.agentPolicy === 'fallback');
  let affected = 0;
  let agentSteps = 0;
  for (const job of pipeline.jobs) {
    for (const step of job.steps) {
      if (step.kind !== 'agent') continue;
      agentSteps += 1;
      if (yieldsToFlag(step.agentOrigin?.layer)) affected += 1;
    }
  }
  return { affected, agentSteps };
}

/**
 * Агенты, из которых форма предлагает выбрать: профили глобального файла
 * группой над бэкендами (`agent-profiles`), недоступный бэкенд остаётся виден,
 * но выключен. Профиль выключен вместе с бэкендом, которым он исполняется.
 */
export function agentChoices(
  backends: readonly BackendView[],
  profiles: readonly ProfileView[] = [],
): { name: string; disabled: boolean; group: 'profiles' | 'backends' }[] {
  const unusable = (name: string): boolean => {
    const backend = backends.find((candidate) => candidate.name === name);
    return backend === undefined || !backend.enabled || !backend.available;
  };
  return [
    ...profiles.map((profile) => ({ name: profile.name, disabled: unusable(profile.profile.backend), group: 'profiles' as const })),
    ...backends.map((backend) => ({ name: backend.name, disabled: unusable(backend.name), group: 'backends' as const })),
  ];
}

export function envRowsOf(draft: Pick<LaunchDraft, 'envText'>, pipeline: PipelineView | undefined): EnvRow[] {
  return parseEnvLines(draft.envText.split(/\r?\n/), pipeline?.envNames ?? []);
}

/** Почему запуск сейчас невозможен; `undefined` — можно отправлять. */
export function launchBlocker(draft: LaunchDraft, pipeline: PipelineView | undefined): string | undefined {
  if (pipeline === undefined) return 'Choose a pipeline';
  if (envRowsOf(draft, pipeline).some((row) => row.error !== undefined)) return 'Fix the env lines marked with an error';
  if (draft.shadow && !pipeline.shadow.ready) return 'This pipeline is not ready for shadow mode';
  return undefined;
}

/**
 * Тело запроса. Пустое поле — это «не менять», а не «пустое значение»: ключ
 * не уходит вовсе, и запрос без дополнительных полей остаётся таким, каким его
 * слала прежняя форма доски.
 */
export function buildLaunchBody(draft: LaunchDraft, pipeline: PipelineView): LaunchPayload {
  const inputs: Record<string, string> = {};
  for (const name of pipeline.inputs) {
    const value = draft.inputs[name];
    if (value !== undefined && value !== '') inputs[name] = value;
  }
  const env = envOfRows(envRowsOf(draft, pipeline));
  const agent = draft.agent.trim();

  return {
    project: draft.project,
    pipeline: pipeline.file,
    ...(Object.keys(inputs).length === 0 ? {} : { inputs }),
    ...(Object.keys(env).length === 0 ? {} : { env }),
    ...(draft.shadow && pipeline.shadow.ready ? { shadow: true } : {}),
    ...(agent === DEFAULT_AGENT ? {} : { agent }),
  };
}

/** Исход отправки: принято (и, если демон успел его назвать, какой прогон начат) либо фраза отказа. */
export type LaunchOutcome =
  | { readonly ok: true; readonly runId?: string }
  | { readonly ok: false; readonly error: string; readonly fields?: Readonly<Record<string, string>> };

/**
 * Отправить запрос. Отказ демона (400, 422) возвращается текстом, а не
 * бросается: диалог остаётся открытым и показывает фразу демона, закрывается
 * он только на 202. Идентификатор прогона из ответа ведёт читателя на
 * страницу прогона; ответ без него — тоже принятие.
 */
export async function submitLaunch(
  body: LaunchPayload,
  launch: (payload: LaunchPayload) => Promise<unknown>,
): Promise<LaunchOutcome> {
  try {
    const accepted = await launch(body);
    const runId = typeof accepted === 'object' && accepted !== null ? (accepted as { runId?: unknown }).runId : undefined;
    return { ok: true, ...(typeof runId === 'string' && runId !== '' ? { runId } : {}) };
  } catch (cause) {
    // Отказ входов демон раскладывает по полям (`LaunchRejected.fields`):
    // форма ставит их у полей, а не одной плашкой.
    const fields = (cause as { fields?: unknown }).fields;
    return {
      ok: false,
      error: (cause as Error).message,
      ...(fields !== null && typeof fields === 'object' ? { fields: fields as Record<string, string> } : {}),
    };
  }
}
