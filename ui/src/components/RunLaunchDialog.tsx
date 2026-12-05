import { useEffect, useRef, useState, type JSX, type KeyboardEvent, type ReactNode } from 'react';

import {
  Alert,
  AlertDescription,
  AlertTitle,
  Button,
  Checkbox,
  Combobox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  EmptyState,
  Field,
  Icon,
  Input,
  Label,
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
  Switch,
  Textarea,
  toast,
} from '@burnex/ui';
import {
  fetchOverview,
  fetchPipelines,
  fetchSettings,
  launchRun,
  type BackendView,
  type InputFieldView,
  type Overview,
  type PipelineView,
  type ProfileView,
} from '../api';
import {
  DEFAULT_AGENT,
  agentChoices,
  agentImpact,
  browserStorage,
  buildLaunchBody,
  differsFromDefault,
  draftFor,
  draftInputErrors,
  envRowsOf,
  initialInputs,
  inputLabel,
  inputLayout,
  launchBlocker,
  launchCostLine,
  launchFields,
  projectsOf,
  readRememberedInputs,
  recalledInputs,
  rememberInputs,
  runnableOf,
  shownValue,
  submitLaunch,
  type LaunchDraft,
  type LaunchPayload,
  type LaunchPrefill,
  type Recall,
} from '../runLaunch';
import { runHref, runsHref, navigateTo } from '../runTargets';
import { typicalRun } from '../runView';
import { groupProjects } from '../../../src/parts/ui/grouping';
import { lastPathSegment } from '../../../src/parts/ui/runsView';
// Классы списка пайплайнов и поля формы общие с диалогами доски.
import '../pages/scrum.css';
import './runLaunchDialog.css';

/**
 * Диалог запуска прогона (`ui-run-launch-dialog`): один на «Scrum» («Start
 * work») и на «Runs» («New run»). Всё, что иначе случилось бы молча в дочернем
 * `burnex run` уже после 202, форма ловит до отправки: необъявленный ключ
 * env, неготовый к shadow пайплайн, агент, которого пайплайн не меняет, и
 * вход, которого не хватает или который не подходит объявлению.
 *
 * Фокус формы — кнопка «Run»: входы пайплайна над ней, обязательные первыми;
 * env, shadow и агент — редкие настройки — свёрнуты под «Advanced».
 */

/**
 * Предвыбор из контекста вызова: «Scrum» знает проект и пункт, «Pipelines» —
 * проект и пайплайн, страница прогона — весь прошлый запуск, «Runs» — ничего.
 */
export type LaunchPreselect = LaunchPrefill;

/** Что форма сообщает о принятом запуске: проект и, если демон его назвал, прогон. */
export interface Launched {
  readonly projectKey: string;
  readonly runId?: string;
}

const AGENT_DEFAULT_VALUE = '__default__';
/** С этого числа пайплайнов проекта поле выбора — с поиском. */
const PIPELINE_SEARCH_THRESHOLD = 8;
/** Пункт «не задано» у перечня без умолчания: Radix не принимает пустое значение. */
const UNSET_VALUE = '__unset__';

/** Значение для оболочки: простое — как есть, прочее — в одинарных кавычках (перевод строки внутри них сохраняется). */
function shellWord(value: string): string {
  return /^[\w@%+=:,./-]+$/.test(value) ? value : `'${value.replaceAll("'", `'\\''`)}'`;
}

/**
 * Тот же запуск командой CLI — `burnex run` с теми же входами, env, режимом и
 * агентом. Запускается из корня проекта: путь пайплайна в форме относителен
 * ему. Текст входа `type: text`, начатый с `@`, CLI прочёл бы как путь к
 * файлу — в команде ведущий `@` удвоен.
 */
export function launchCommand(payload: LaunchPayload, fields: readonly InputFieldView[] = []): string {
  const parts = ['burnex', 'run', shellWord(payload.pipeline)];
  for (const [name, value] of Object.entries(payload.inputs ?? {})) {
    const text = fields.find((field) => field.name === name)?.type === 'text';
    parts.push('--input', shellWord(`${name}=${text && value.startsWith('@') ? `@${value}` : value}`));
  }
  for (const [name, value] of Object.entries(payload.env ?? {})) parts.push('--env', shellWord(`${name}=${value}`));
  if (payload.shadow === true) parts.push('--shadow');
  if (payload.agent !== undefined) parts.push('--agent', shellWord(payload.agent));
  return parts.join(' ');
}

function copyCommand(command: string): void {
  const failed = (): void => {
    toast({ id: 'launch-copy', title: 'Could not copy', description: 'Select the command and copy it by hand.', variant: 'error' });
  };
  if (typeof navigator === 'undefined' || navigator.clipboard === undefined) {
    failed();
    return;
  }
  navigator.clipboard.writeText(command).then(
    () =>
      toast({
        id: 'launch-copy',
        title: 'Copied CLI command',
        // Многострочный текст в одинарных кавычках оболочка примет, но длинное
        // задание удобнее держать файлом: CLI читает его с `@путь`.
        description: command.includes('\n') ? 'Long text is quoted; you can also pass it as --input name=@file.md.' : command,
        variant: 'success',
      }),
    failed,
  );
}

/** Адрес поля входа — им форма ставит фокус на первое пустое обязательное и на первый отказ. */
/**
 * Шаги, мешающие теневому режиму, — первые три и счёт остальных: у большого
 * пайплайна полный перечень превращался в стену идентификаторов. Весь он — в
 * подсказке.
 */
export function shadowStepsText(steps: readonly string[]): string {
  const SHOWN = 3;
  if (steps.length <= SHOWN) return steps.join(', ');
  return `${steps.slice(0, SHOWN).join(', ')} and ${steps.length - SHOWN} more steps`;
}

function inputId(name: string): string {
  return `run-launch-input-${name}`;
}

function focusInput(name: string | undefined): void {
  if (name === undefined || typeof document === 'undefined') return;
  document.getElementById(inputId(name))?.focus();
}

export interface RunLaunchFormProps {
  readonly pipelines: readonly PipelineView[];
  readonly backends: readonly BackendView[];
  /** Профили глобального файла — группой над бэкендами в выборе агента. */
  readonly profiles?: readonly ProfileView[];
  /** Обзор прогонов: по нему форма говорит обычную длительность и стоимость пайплайна. */
  readonly overview?: Overview;
  readonly preselect?: LaunchPreselect;
  readonly onClose: () => void;
  /** Запуск принят: вызывается вместо `onClose`, когда задан. */
  readonly onLaunched?: (launched: Launched) => void;
  /** Отправка запроса; в тестах — заглушка. */
  readonly launch?: (payload: LaunchPayload) => Promise<unknown>;
  /** Где форма помнит входы прошлых запусков; по умолчанию — `localStorage` браузера. */
  readonly storage?: Pick<Storage, 'getItem' | 'setItem'> | undefined;
}

/** Тело диалога без оболочки `Dialog`: оболочка рисуется порталом, а форму можно показать и проверить отдельно. */
export function RunLaunchForm({
  pipelines,
  backends,
  profiles = [],
  overview,
  preselect = {},
  onClose,
  onLaunched,
  launch = launchRun,
  storage = browserStorage(),
}: RunLaunchFormProps): JSX.Element {
  const recall: Recall = (pipeline) => readRememberedInputs(storage, pipeline);
  const [draft, setDraft] = useState<LaunchDraft>(() => draftFor(pipelines, preselect, undefined, recall));
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  // Отказ поля виден, когда человек ушёл с поля или попробовал запустить:
  // красное поле до первого символа — шум, а не помощь.
  const [touched, setTouched] = useState<ReadonlySet<string>>(() => new Set());
  const [attempted, setAttempted] = useState(false);
  const [serverErrors, setServerErrors] = useState<Readonly<Record<string, string>>>({});
  const [choosingPipeline, setChoosingPipeline] = useState(false);

  const projects = projectsOf(pipelines);
  const runnable = runnableOf(pipelines, draft.project);
  const broken = pipelines.filter((pipeline) => pipeline.projectKey === draft.project && pipeline.error !== undefined);
  const selected = runnable.find((pipeline) => pipeline.file === draft.pipeline);

  const rows = envRowsOf(draft, selected);
  const blocker = launchBlocker(draft, selected);
  const impact = selected === undefined ? undefined : agentImpact(selected);
  const choices = agentChoices(backends, profiles);
  const groups = (['profiles', 'backends'] as const)
    .map((group) => ({ group, items: choices.filter((choice) => choice.group === group) }))
    .filter((entry) => entry.items.length > 0);
  const fields = selected === undefined ? [] : launchFields(selected);
  const layout = inputLayout(fields);
  const ordered = [...layout.required, ...layout.optional];
  const localErrors = selected === undefined ? {} : draftInputErrors(draft, selected);
  const errorOf = (name: string): string | undefined =>
    serverErrors[name] ?? (attempted || touched.has(name) ? localErrors[name] : undefined);
  const typical =
    selected === undefined || overview === undefined
      ? undefined
      : typicalRun(
          groupProjects(pipelines, overview.projects)
            .find((group) => group.projectKey === selected.projectKey)
            ?.pipelines.find((entry) => entry.pipeline === selected)?.runs ?? [],
        );
  const costLine = selected === undefined ? undefined : launchCostLine(selected, typical);
  const advancedSet = draft.envText.trim() !== '' || draft.shadow || draft.agent !== DEFAULT_AGENT;
  // Пайплайн, названный контекстом вызова, не выбирают заново из списка:
  // одна строка с ним и «Change», а не весь перечень проекта.
  const pinned = preselect.pipeline !== undefined && selected?.file === preselect.pipeline && !choosingPipeline;

  // Фокус — на первое пустое обязательное поле: с него начинается запуск.
  // Эффект один раз на пайплайн, иначе набор в другом поле уводил бы фокус.
  const focusedFor = useRef<string | undefined>(undefined);
  const runButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (selected === undefined || focusedFor.current === selected.file) return;
    focusedFor.current = selected.file;
    const empty = layout.required.find((field) => shownValue(field, draft) === '');
    // Всё обязательное уже заполнено (вспомнено, перенесено) — фокус на
    // «Run»: запуск остаётся одним нажатием Enter.
    if (empty === undefined) runButton.current?.focus();
    else focusInput(empty.name);
  });

  const resetFeedback = (): void => {
    setError(undefined);
    setTouched(new Set());
    setAttempted(false);
    setServerErrors({});
  };

  const chooseProject = (project: string): void => {
    resetFeedback();
    setDraft(draftFor(pipelines, preselect, project, recall));
  };
  const choosePipeline = (file: string): void => {
    const pipeline = runnable.find((entry) => entry.file === file);
    resetFeedback();
    // Env, входы и shadow принадлежат пайплайну: объявленные имена у другого
    // другие, и перенесённая строка стала бы ошибкой, о которой пользователь
    // не просил. Входы прошлого запуска того пайплайна — вспоминаются.
    setDraft((current) => {
      const inputs = initialInputs(pipeline, preselect.item?.slug);
      const recalled = recalledInputs(pipeline, recall, inputs);
      const { recalled: _previous, ...rest } = current;
      return {
        ...rest,
        pipeline: file,
        inputs: { ...inputs, ...recalled },
        envText: '',
        shadow: false,
        ...(Object.keys(recalled).length === 0 ? {} : { recalled: true }),
      };
    });
  };
  const setInput = (name: string, value: string | undefined): void => {
    setServerErrors((current) => {
      if (!(name in current)) return current;
      const { [name]: _gone, ...rest } = current;
      return rest;
    });
    setDraft((current) => {
      const { [name]: _old, ...inputs } = current.inputs;
      return { ...current, inputs: value === undefined ? inputs : { ...inputs, [name]: value } };
    });
  };
  const touch = (name: string): void => setTouched((current) => (current.has(name) ? current : new Set([...current, name])));
  const forgetRecalled = (): void => {
    const { recalled: _gone, ...rest } = draft;
    setDraft({ ...rest, inputs: initialInputs(selected, preselect.item?.slug) });
  };

  const start = async (): Promise<void> => {
    if (selected === undefined || blocker !== undefined || busy) return;
    const invalid = ordered.find((field) => localErrors[field.name] !== undefined);
    if (invalid !== undefined) {
      setAttempted(true);
      focusInput(invalid.name);
      return;
    }
    setBusy(true);
    setError(undefined);
    setServerErrors({});
    const body = buildLaunchBody(draft, selected);
    const outcome = await submitLaunch(body, launch);
    setBusy(false);
    if (!outcome.ok) {
      if (outcome.fields !== undefined && Object.keys(outcome.fields).length > 0) {
        setServerErrors(outcome.fields);
        focusInput(ordered.find((field) => outcome.fields?.[field.name] !== undefined)?.name);
      }
      setError(outcome.error);
      return;
    }
    rememberInputs(storage, selected, body.inputs ?? {});
    if (onLaunched === undefined) onClose();
    else onLaunched({ projectKey: draft.project, ...(outcome.runId === undefined ? {} : { runId: outcome.runId }) });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey)) return;
    event.preventDefault();
    void start();
  };

  if (projects.length === 0) {
    return (
      <>
        <EmptyState title="No pipelines" description="No pipeline files were found in the known projects." />
        <DialogFooter>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
        </DialogFooter>
      </>
    );
  }

  const fieldFor = (field: InputFieldView): JSX.Element => (
    <InputField
      key={field.name}
      field={field}
      draft={draft}
      error={errorOf(field.name)}
      onChange={(value) => setInput(field.name, value)}
      // Пустое поле, через которое просто прошли, не краснеет: отказ «Required»
      // ждёт попытки запуска; набранное проверяется при уходе с поля.
      onBlur={() => {
        if (draft.inputs[field.name] !== undefined) touch(field.name);
      }}
    />
  );

  // Пайплайн выбирается одним полем, а не списком карточек: на телефоне
  // список проекта занимал весь экран, и входы с кнопкой «Run» уходили вниз.
  // Длинный перечень — с поиском.
  const pipelinePicker =
    runnable.length > PIPELINE_SEARCH_THRESHOLD ? (
      <Combobox
        id="run-launch-pipeline"
        value={draft.pipeline}
        options={runnable.map((pipeline) => ({ value: pipeline.file, label: pipeline.name, description: pipeline.file }))}
        onChange={choosePipeline}
        placeholder="Search pipelines"
        emptyText="No pipeline matches"
      />
    ) : (
      <Select value={selected?.file ?? ''} onValueChange={choosePipeline}>
        <SelectTrigger id="run-launch-pipeline" aria-label="Pipeline">
          <SelectValue placeholder="Choose a pipeline" />
        </SelectTrigger>
        <SelectContent>
          {runnable.map((pipeline) => (
            <SelectItem key={pipeline.file} value={pipeline.file} title={pipeline.file}>
              {pipeline.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    );

  return (
    <div className="run-launch-form" onKeyDown={onKeyDown}>
      <div className="run-launch-target">
        {preselect.projectKey !== undefined ? null : (
          <Label className="scrum-field run-launch-project">
            <span>Project</span>
            <Select value={draft.project} onValueChange={chooseProject}>
              <SelectTrigger aria-label="Project">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {projects.map((project) => (
                  <SelectItem key={project.key} value={project.key} title={project.path}>
                    {lastPathSegment(project.path)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Label>
        )}

        {runnable.length === 0 ? null : pinned && selected !== undefined ? (
          <div className="run-launch-pinned">
            <span className="scrum-pipeline-body">
              <span className="scrum-pipeline-name">{selected.name}</span>
              <span className="small dim mono">{selected.file}</span>
            </span>
            {runnable.length > 1 ? (
              <Button variant="ghost" size="sm" onClick={() => setChoosingPipeline(true)}>
                Change
              </Button>
            ) : null}
          </div>
        ) : (
          <div className="scrum-field run-launch-pipeline">
            <label htmlFor="run-launch-pipeline">Pipeline</label>
            {pipelinePicker}
          </div>
        )}
      </div>

      {runnable.length === 0 ? (
        <EmptyState title="No pipelines" description="No pipeline files were found in this project’s pipeline directory." />
      ) : selected === undefined || pinned ? null : (
        <p className="small dim run-launch-pipeline-meta">
          {selected.jobs.length === 1 ? '1 job' : `${selected.jobs.length} jobs`}
          {' · '}
          <span className="mono">{selected.file}</span>
          {preselect.item === undefined || selected.inputs.includes('item')
            ? null
            : // Честнее сказать заранее, чем показать прогон, взявший
              // не тот пункт: пайплайн без входа отбирает очередной
              // свободный сам.
              ' · does not accept an item: picks the next free one itself'}
        </p>
      )}
      {broken.length === 0 ? null : (
        <details className="run-launch-broken">
          <summary>
            {broken.length === 1 ? '1 pipeline in this project cannot run' : `${broken.length} pipelines in this project cannot run`}
          </summary>
          <ul>
            {broken.map((pipeline) => (
              <li key={pipeline.file}>
                <span className="scrum-pipeline-name">{pipeline.name}</span>{' '}
                <span className="small scrum-pipeline-error">{pipeline.error}</span>
              </li>
            ))}
          </ul>
        </details>
      )}

      {selected === undefined ? null : (
        <>
          {fields.length === 0 ? null : (
            <section className="run-launch-inputs" aria-label="Inputs">
              {draft.recalled === true ? (
                <p className="small dim run-launch-recalled">
                  Filled in from your last run of this pipeline.{' '}
                  <button type="button" className="run-launch-link" onClick={forgetRecalled}>
                    Clear
                  </button>
                </p>
              ) : null}
              {layout.required.map(fieldFor)}
              {layout.collapseOptional ? (
                <details
                  className="run-launch-more"
                  open={layout.optional.some((field) => draft.inputs[field.name] !== undefined || errorOf(field.name) !== undefined)}
                >
                  <summary>More options ({layout.optional.length})</summary>
                  <div className="run-launch-more-body">{layout.optional.map(fieldFor)}</div>
                </details>
              ) : (
                layout.optional.map(fieldFor)
              )}
            </section>
          )}

          <details className="run-launch-advanced" open={advancedSet || rows.some((row) => row.error !== undefined)}>
            <summary>
              Advanced
              {advancedSet ? (
                <span className="small dim">
                  {' · '}
                  {[
                    draft.envText.trim() === '' ? undefined : 'env overrides',
                    draft.shadow ? 'shadow mode' : undefined,
                    draft.agent === DEFAULT_AGENT ? undefined : `agent ${draft.agent}`,
                  ]
                    .filter((part): part is string => part !== undefined)
                    .join(' · ')}
                </span>
              ) : null}
            </summary>
            <div className="run-launch-advanced-body">
              <Label className="scrum-field">
                <span>
                  Env overrides{' '}
                  <span className="small dim">
                    one KEY=VALUE per line
                    {selected.envNames.length === 0
                      ? ' · this pipeline declares no env'
                      : ` · declared: ${selected.envNames.join(', ')}`}
                  </span>
                </span>
                <textarea
                  className="sc-input"
                  rows={3}
                  aria-label="Env overrides"
                  value={draft.envText}
                  onChange={(event) => setDraft((current) => ({ ...current, envText: event.target.value }))}
                />
              </Label>
              {rows
                .filter((row) => row.error !== undefined)
                .map((row) => (
                  <p key={row.line} className="small scrum-pipeline-error">
                    Line {row.line + 1}: {row.error}
                  </p>
                ))}

              <div className="scrum-field">
                <span>
                  Shadow mode{' '}
                  <Switch
                    aria-label="Shadow mode"
                    checked={draft.shadow && selected.shadow.ready}
                    disabled={!selected.shadow.ready}
                    onCheckedChange={(shadow) => setDraft((current) => ({ ...current, shadow }))}
                  />
                </span>
                <span className="small dim" title={selected.shadow.ready ? undefined : selected.shadow.steps.join(', ')}>
                  {selected.shadow.ready
                    ? 'External actions of steps are recorded, not performed.'
                    : `Not available: external is not declared for ${shadowStepsText(selected.shadow.steps)}`}
                </span>
              </div>

              <div className="scrum-field">
                <span>Agent for this run</span>
                <Select
                  value={draft.agent === DEFAULT_AGENT ? AGENT_DEFAULT_VALUE : draft.agent}
                  onValueChange={(value) =>
                    setDraft((current) => ({ ...current, agent: value === AGENT_DEFAULT_VALUE ? DEFAULT_AGENT : value }))
                  }
                >
                  <SelectTrigger aria-label="Agent">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={AGENT_DEFAULT_VALUE}>Configured default</SelectItem>
                    {groups.map(({ group, items }) => (
                      <SelectGroup key={group}>
                        <SelectLabel>{group === 'profiles' ? 'Profiles' : 'Backends'}</SelectLabel>
                        {items.map((choice) => (
                          <SelectItem key={`${group}-${choice.name}`} value={choice.name} disabled={choice.disabled}>
                            {choice.name}
                            {choice.disabled ? ' (unavailable)' : ''}
                          </SelectItem>
                        ))}
                      </SelectGroup>
                    ))}
                  </SelectContent>
                </Select>
                <span className="small dim">
                  {impact === undefined || impact.affected === 0
                    ? 'The choice does not change this pipeline: its agent steps are named by the document or by your agent entries.'
                    : `Applies to ${impact.affected} of ${impact.agentSteps} agent steps; steps whose agent is named by the document or by your agent entries keep theirs.`}
                </span>
              </div>
            </div>
          </details>
        </>
      )}

      {error === undefined || Object.keys(serverErrors).length > 0 ? null : (
        <Alert variant="destructive">
          <AlertTitle>The run did not start</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {/* Причина выключенной кнопки — словами рядом с ней: подсказку `title`
          не видно ни с клавиатуры, ни с сенсорного экрана. */}
      {blocker === undefined || busy ? null : (
        <p className="small dim run-launch-blocker" id="run-launch-blocker">
          {blocker}
        </p>
      )}
      {/* Запуск ждёт ответа демона до нескольких секунд — пока тот не назовёт
          прогон; всё это время форма говорит, что происходит. */}
      <p className="small dim run-launch-status" role="status" aria-live="polite">
        {busy ? 'Starting the run — waiting for the daemon to report it…' : ''}
      </p>

      <DialogFooter className="run-launch-footer">
        {costLine === undefined ? null : <p className="small dim run-launch-cost">{costLine}</p>}
        {selected === undefined ? null : (
          <Button
            variant="ghost"
            size="sm"
            className="run-launch-copy"
            onClick={() => copyCommand(launchCommand(buildLaunchBody(draft, selected), fields))}
          >
            <Icon name="terminal" />
            Copy as CLI command
          </Button>
        )}
        <Button variant="ghost" onClick={onClose} disabled={busy}>
          Cancel
        </Button>
        <Button
          ref={runButton}
          variant="primary"
          className="run-launch-start"
          disabled={busy || blocker !== undefined}
          aria-busy={busy}
          aria-keyshortcuts="Meta+Enter Control+Enter"
          title="Run (⌘/Ctrl + Enter)"
          aria-describedby={blocker === undefined || busy ? undefined : 'run-launch-blocker'}
          onClick={() => void start()}
        >
          <Icon name="play" />
          {busy ? 'Starting…' : 'Run'}
        </Button>
      </DialogFooter>
    </div>
  );
}

/**
 * Одно поле входа — вид по типу объявления: перечень — выбором, `text` —
 * растущим многострочным полем, `bool` — флажком, `int` — числовым. Умолчание
 * пайплайна стоит в поле приглушённо с пометкой «default»; набранное значение
 * выглядит обычно и сбрасывается ссылкой «Reset».
 */
function InputField({
  field,
  draft,
  error,
  onChange,
  onBlur,
}: {
  readonly field: InputFieldView;
  readonly draft: LaunchDraft;
  readonly error: string | undefined;
  readonly onChange: (value: string | undefined) => void;
  readonly onBlur: () => void;
}): JSX.Element {
  const id = inputId(field.name);
  const value = shownValue(field, draft);
  const isDefault = field.default !== undefined && draft.inputs[field.name] === undefined;
  const label = <span title={field.name}>{inputLabel(field.name)}</span>;
  const placeholder = field.example === undefined ? undefined : `e.g. ${field.example}`;
  const action: ReactNode = differsFromDefault(field, draft) ? (
    <button type="button" className="run-launch-link" onClick={() => onChange(undefined)}>
      Reset to default
    </button>
  ) : isDefault ? (
    <span className="dim">default</span>
  ) : undefined;
  const help = field.description;
  const valueClass = isDefault ? 'run-launch-default' : undefined;

  if (field.type === 'bool') {
    return (
      <div className={error === undefined ? 'run-launch-check' : 'run-launch-check sc-field--invalid'}>
        <Checkbox
          id={id}
          label={label}
          {...(help === undefined ? {} : { description: help })}
          checked={value === 'true'}
          onChange={(event) => onChange(String(event.target.checked))}
          onBlur={onBlur}
        />
        {action === undefined ? null : <span className="sc-field-label-action">{action}</span>}
        {error === undefined ? null : <div className="sc-field-error">{error}</div>}
      </div>
    );
  }

  const common = {
    label,
    required: field.required,
    ...(help === undefined ? {} : { help }),
    ...(error === undefined ? {} : { error }),
    ...(action === undefined ? {} : { labelAction: action }),
  };

  if (field.enum !== undefined) {
    const describedBy = [error === undefined ? undefined : `${id}-error`, help === undefined ? undefined : `${id}-help`]
      .filter((part): part is string => part !== undefined)
      .join(' ');
    return (
      <Field {...common} htmlFor={id}>
        <Select value={value === '' ? UNSET_VALUE : value} onValueChange={(next) => onChange(next === UNSET_VALUE ? undefined : next)}>
          <SelectTrigger
            id={id}
            className={value === '' ? 'run-launch-default' : valueClass}
            onBlur={onBlur}
            {...(describedBy === '' ? {} : { 'aria-describedby': describedBy })}
            {...(error === undefined ? {} : { 'aria-invalid': true })}
          >
            <SelectValue placeholder="Choose…" />
          </SelectTrigger>
          <SelectContent>
            {field.required || field.default !== undefined ? null : <SelectItem value={UNSET_VALUE}>Not set</SelectItem>}
            {field.enum.map((option) => (
              <SelectItem key={option} value={option}>
                {option}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    );
  }

  if (field.type === 'text') {
    return (
      <Field {...common}>
        <Textarea
          id={id}
          className={['run-launch-textarea', valueClass].filter(Boolean).join(' ')}
          rows={3}
          value={value}
          {...(placeholder === undefined ? {} : { placeholder })}
          onChange={(event) => onChange(event.target.value)}
          onBlur={onBlur}
        />
      </Field>
    );
  }

  return (
    <Field {...common}>
      <Input
        id={id}
        className={valueClass}
        value={value}
        {...(field.type === 'int'
          ? {
              type: 'number',
              inputMode: 'numeric' as const,
              step: 1,
              ...(field.min === undefined ? {} : { min: field.min }),
              ...(field.max === undefined ? {} : { max: field.max }),
            }
          : {})}
        {...(placeholder === undefined ? {} : { placeholder })}
        onChange={(event) => onChange(event.target.value)}
        onBlur={onBlur}
      />
    </Field>
  );
}

/**
 * Оболочка: пайплайны и бэкенды загружаются при открытии, а форма монтируется
 * заново на каждое открытие — выбор прошлого запуска не переносится.
 */
export function RunLaunchDialog({
  open,
  preselect,
  onClose,
  navigate = navigateTo,
}: {
  readonly open: boolean;
  readonly preselect?: LaunchPreselect;
  readonly onClose: () => void;
  /**
   * Переход на страницу начатого прогона. Экраны, открывающие диалог, передают
   * свой `navigate`; без него диалог переходит сам — тем же History API, что
   * слушает маршрутизатор.
   */
  readonly navigate?: (href: string) => void;
}): JSX.Element {
  const [data, setData] = useState<{
    pipelines: readonly PipelineView[];
    backends: readonly BackendView[];
    profiles: readonly ProfileView[];
    overview?: Overview;
  } | undefined>(
    undefined,
  );
  const [loadError, setLoadError] = useState<string | undefined>(undefined);

  useEffect(() => {
    if (!open) {
      setData(undefined);
      return;
    }
    let alive = true;
    setLoadError(undefined);
    // Пайплайны нужны диалогу и меняются редко — разовый запрос при открытии.
    // Список бэкендов необязателен: без него поле агента просто пусто.
    // Обзор прогонов — ради строки «usually …» у кнопки; без него форма та же.
    Promise.all([fetchPipelines(), fetchSettings().catch(() => undefined), fetchOverview().catch(() => undefined)])
      .then(([listed, settings, runs]) => {
        if (alive) {
          setData({
            pipelines: listed.pipelines,
            backends: settings?.backends ?? [],
            profiles: settings?.profiles ?? [],
            ...(runs === undefined ? {} : { overview: runs }),
          });
        }
      })
      .catch((cause: Error) => {
        if (alive) setLoadError(cause.message);
      });
    return () => {
      alive = false;
    };
  }, [open]);

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent className="run-launch-dialog">
        <DialogHeader>
          <DialogTitle>{preselect?.item === undefined ? 'New run' : 'Start work'}</DialogTitle>
          <DialogDescription>
            {preselect?.item === undefined ? (
              preselect?.inputs !== undefined ? (
                'Same pipeline and inputs as the run you came from — change anything before starting.'
              ) : preselect?.pipeline !== undefined ? (
                'Set the inputs of this run and start it.'
              ) : (
                'Pick a project and a pipeline, then set the inputs of this run.'
              )
            ) : (
              <>
                Item <span className="mono">{preselect.item.slug}</span>: {preselect.item.title}
              </>
            )}
          </DialogDescription>
        </DialogHeader>
        {loadError === undefined ? null : (
          <Alert variant="destructive">
            <AlertDescription>{loadError}</AlertDescription>
          </Alert>
        )}
        {data === undefined ? null : (
          <RunLaunchForm
            pipelines={data.pipelines}
            backends={data.backends}
            profiles={data.profiles}
            {...(data.overview === undefined ? {} : { overview: data.overview })}
            {...(preselect === undefined ? {} : { preselect })}
            onClose={onClose}
            onLaunched={(launched) => {
              onClose();
              // Запуск больше не кончается молча: читатель оказывается на
              // странице начатого прогона. Демон, не успевший назвать прогон,
              // оставляет один честный адрес — список, где тот появится первым.
              const href =
                launched.runId === undefined ? runsHref() : runHref(launched.projectKey, launched.runId);
              if (href !== undefined) navigate(href);
            }}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}
