import { useEffect, useState, type JSX } from 'react';

import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  Card,
  CardContent,
  CardFooter,
  CardTitle,
  EmptyState,
  ErrorState,
  Icon,
  PageHeader,
  StatusBadge,
  Tooltip,
  toast,
} from '@burnex/ui';
import { groupProjects } from '../../../src/parts/ui/grouping';
import { lastPathSegment, runState, unknownPathLabel } from '../../../src/parts/ui/runsView';
import {
  fetchPipelines,
  fetchSettings,
  savePipelineAgent,
  type Overview,
  type AgentEntryView,
  type PipelineAgentSelection,
  type PipelineAgentTarget,
  type PipelineJobView,
  type PipelineView,
  type RunOverview,
} from '../api';
import { failureDetails, failurePlace, groupFailures, type FailureFields } from '../failureGroups';
import { configSourceLabel, fmtRelative, fmtTime } from '../format';
import {
  AgentSelector,
  agentChoices,
  agentOriginLabel,
  effortOriginLabel,
  entryMarkLabel,
  modelOriginLabel,
  type AgentChoices,
  type ApplySelection,
} from './PipelineAgents';
import { JobGraph } from '../components/JobGraph';
import { RunLaunchDialog } from '../components/RunLaunchDialog';
import type { LaunchPrefill } from '../runLaunch';
import { TargetLink } from '../routeLink';
import { RUN_TARGET } from '../screens/run';
import { typicalRun, typicalRunText } from '../runView';
import './pipelines.css';

/**
 * Пайплайны проектов — их устройство, а не их прогоны.
 *
 * Экран отвечает на вопрос «что этот пайплайн делает и в каком порядке»:
 * граф работ по зависимостям, условия перехода, шаги каждой работы с агентом
 * или командой. Вопрос «чем кончился очередной заход» задают экрану
 * «Прогоны», и повторять там таблицу прогонов здесь незачем — от неё
 * остаётся одна строка со счётом и ссылкой.
 *
 * Инвентарь приходит из `GET /api/pipelines` (демон читает файлы проектов),
 * счёт прогонов — из живого обзора; сводит их `src/parts/ui/grouping.ts` по файлу,
 * которым прогон запущен.
 */

const PAGE_TITLE = 'Pipelines';

function copyCli(command: string): void {
  const failed = (): void => {
    toast({ id: 'pipeline-copy', title: 'Could not copy', description: 'Select the command and copy it by hand.', variant: 'error' });
  };
  if (typeof navigator === 'undefined' || navigator.clipboard === undefined) {
    failed();
    return;
  }
  navigator.clipboard.writeText(command).then(
    () => toast({ id: 'pipeline-copy', title: 'Copied CLI command', description: command, variant: 'success' }),
    failed,
  );
}
const PAGE_DESCRIPTION =
  'How each project’s pipelines are wired: the job graph, transitions and steps. Click a job in the graph to inspect it.';

/**
 * Подпись под именем работы в графе: первый шаг и счёт остальных.
 *
 * Полный список шагов в рамку узла не помещается, а обрезанный на середине
 * второго имени сообщает меньше, чем честное «и ещё сколько-то».
 */
function stepsOf(job: PipelineJobView): string {
  const [first, ...rest] = job.steps;
  if (first === undefined) return 'no steps';
  return rest.length === 0 ? first.id : `${first.id} +${rest.length}`;
}

/**
 * Карточка работы. Без `onApply` выбор агента не показывается вовсе (экран
 * читает пайплайны без доступа к настройкам), а подписи слоёв остаются.
 */
export function JobCard({
  job,
  pipeline,
  agentPolicy,
  choices,
  busy = false,
  onApply,
}: {
  readonly job: PipelineJobView;
  readonly pipeline: string;
  readonly agentPolicy?: string;
  readonly choices?: AgentChoices;
  readonly busy?: boolean;
  readonly onApply?: ApplySelection;
}): JSX.Element {
  return (
    <div className="job">
      <div className="job-head">
        <span className="job-name">{job.id}</span>
        {job.needs.length === 0 ? (
          <span className="kind">no upstream jobs</span>
        ) : (
          <span className="kind">needs: {job.needs.join(', ')}</span>
        )}
        {job.on === 'success' ? null : <span className="kind">on: {job.on}</span>}
        {job.if === undefined ? null : <span className="kind">if: {job.if}</span>}
        {job.publishesOutput ? <Badge>publishes output</Badge> : null}
      </div>
      {job.description === undefined ? null : <div className="desc">{job.description}</div>}

      {/* Шаги сворачиваются отдельно от карточки: граф и выбор агента остаются
          на виду, когда длинный список шагов не нужен. */}
      <details className="job-steps">
        <summary>{job.steps.length === 1 ? '1 step' : `${job.steps.length} steps`}</summary>
        {job.steps.map((step) => (
          <div key={step.id} className="step">
            <div className="step-head">
              <span className="job-name">{step.id}</span>
              {/* Вид шага плагинного вида называется своим именем, а не словом
                  «plugin»: именно им шаг и объявлен в документе. */}
              <span className="kind">{step.pluginKindName ?? step.kind}</span>
              {step.pluginKindTitle === undefined ? null : (
                <span className="kind">{step.pluginKindTitle}</span>
              )}
              {step.pluginHasOutput !== true ? null : (
                <span className="kind dim">has output</span>
              )}
              {step.agent === undefined ? null : (
                <span className="kind">
                  {step.agent}
                  {step.model === undefined ? '' : ` · ${step.model}`}
                  {step.effort === undefined ? '' : ` · effort ${step.effort}`}
                </span>
              )}
              {step.scriptRunner === undefined ? null : <span className="kind">{step.scriptRunner}</span>}
              {step.usesName === undefined ? null : (
                <Badge>
                  uses: {step.usesName}
                  {step.usesLayer === undefined ? '' : ` · ${step.usesLayer}`}
                </Badge>
              )}
              {step.modelOrigin === undefined ? null : (
                <span className="kind dim model-origin">{modelOriginLabel(step.modelOrigin)}</span>
              )}
              {step.effortOrigin === undefined ? null : (
                <span className="kind dim model-origin">{effortOriginLabel(step.effortOrigin)}</span>
              )}
              {step.agentOrigin === undefined ? null : (
                <span className="kind dim model-origin">{agentOriginLabel(step.agentOrigin)}</span>
              )}
            </div>
            {step.agentEntry?.mark === undefined ? null : (
              <div className="ctx dim entry-mark">{entryMarkLabel(step.agentEntry.mark, agentPolicy)}</div>
            )}
            {step.kind !== 'agent' || choices === undefined || onApply === undefined ? null : (
              <AgentSelector
                key={JSON.stringify(step.agentEntry ?? null)}
                target={{ pipeline, job: job.agentEntryJob, step: step.id }}
                entry={step.agentEntry}
                choices={choices}
                busy={busy}
                onApply={onApply}
              />
            )}
            {step.command === undefined ? null : <div className="ctx">$ {step.command}</div>}
            {/* Имя занимает место пути на карточке (design.md, решение 13); путь и
                раннер остаются доступны рядом, а не пропадают. */}
            {step.scriptPath === undefined ? null : <div className="ctx">script: {step.scriptPath}</div>}
            {step.usesParams === undefined ? null : (
              <div className="ctx dim">with: {JSON.stringify(step.usesParams)}</div>
            )}
            {step.hasScriptInput !== true ? null : <div className="ctx dim">input declared</div>}
            {step.scriptOutputSchemaPath === undefined ? null : (
              <div className="ctx dim">output_schema: {step.scriptOutputSchemaPath}</div>
            )}
            {/* Вид шага, которого действующий реестр не знает, показывается
                причиной, а не пустой карточкой: имя вида уже названо в шапке. */}
            {step.pluginUnknownReason === undefined ? null : (
              <div className="ctx dim">{step.pluginUnknownReason}</div>
            )}
            {step.pluginFields === undefined || step.pluginFields.length === 0 ? null : (
              <ul className="ctx-list">
                {step.pluginFields.map((field) => (
                  <li key={field.name}>
                    <span className="job-name">{field.name}</span>
                    {field.type === undefined ? null : <span className="kind">{field.type}</span>}
                    {field.required ? <Badge>required</Badge> : null}
                    {field.description === undefined ? null : (
                      <div className="dim">{field.description}</div>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        ))}
      </details>
    </div>
  );
}

/**
 * Отказ разбора: текст, место и подсказка — так же, как их печатает CLI.
 *
 * Место идёт отдельной строкой, а не приклеено к тексту: файл ошибки не
 * обязан совпадать с файлом карточки (работа подключается по `uses` из
 * своего файла), а путь внутри документа — единственное, что отвечает на
 * вопрос «где именно», ради которого карточка и заводится.
 */
function PipelineError({ pipeline }: { readonly pipeline: PipelineView }): JSX.Element {
  // Файл ошибки повторяется, только если он не тот, что назван в шапке карточки.
  const where =
    pipeline.errorFile === undefined || pipeline.errorFile === pipeline.file
      ? undefined
      : pipeline.errorFile;
  return (
    <Alert variant="destructive">
      <AlertTitle>{pipeline.error}</AlertTitle>
      {where === undefined && pipeline.errorAt === undefined ? null : (
        <AlertDescription>
          where: {where === undefined ? null : <span className="mono">{where}</span>}
          {where === undefined || pipeline.errorAt === undefined ? null : ' · '}
          {pipeline.errorAt === undefined ? null : <span className="mono">{pipeline.errorAt}</span>}
        </AlertDescription>
      )}
      {pipeline.errorHint === undefined ? null : <AlertDescription>{pipeline.errorHint}</AlertDescription>}
    </Alert>
  );
}

/**
 * Отказ, общий для всех пайплайнов экрана (их больше одного), — либо
 * `undefined`, если хоть один раскрылся или беды разные.
 */
export function sharedFailure(pipelines: readonly PipelineView[]): FailureFields | undefined {
  if (pipelines.length < 2) return undefined;
  const groups = groupFailures(pipelines, (pipeline) => pipeline);
  const only = groups[0];
  return groups.length === 1 && only !== undefined && only.items.length === pipelines.length ? only.failure : undefined;
}

/**
 * Шапка карточки — она же переключатель: карточка сворачивается до имени и
 * файла (и строки про прогоны под ней), чтобы длинный список пайплайнов
 * читался как оглавление.
 */
/** Текущий выбор агента одной строкой — подпись свёрнутого раздела. */
function agentEntrySummary(entry: AgentEntryView | undefined): string {
  const parts = [entry?.agent?.value, entry?.modelTier?.value ?? entry?.model?.value, entry?.effort?.value].filter(
    (value): value is string => typeof value === 'string' && value !== '',
  );
  return parts.length === 0 ? 'as the pipeline declares' : parts.join(' · ');
}

function PipelineSummary({ pipeline }: { readonly pipeline: PipelineView }): JSX.Element {
  return (
    <summary className="sc-card-header">
      <CardTitle>{pipeline.name}</CardTitle>
      <span className="mono small dim">{pipeline.file}</span>
    </summary>
  );
}

export function PipelineCard({
  pipeline,
  runs,
  runsKnown,
  navigate,
  choices,
  busy,
  onApply,
  onRun,
}: {
  readonly pipeline: PipelineView;
  readonly runs: readonly RunOverview[];
  /** Обзор уже пришёл: только тогда пустой список значит «прогонов нет». */
  readonly runsKnown: boolean;
  readonly navigate: (href: string) => void;
  /** Варианты выбора из настроек; пока их нет, выбор не показывается. */
  readonly choices?: AgentChoices | undefined;
  readonly busy: boolean;
  readonly onApply: ApplySelection;
  /** Открыть форму запуска с этим пайплайном; без него кнопки нет. */
  readonly onRun?: (() => void) | undefined;
}): JSX.Element {
  const [selected, setSelected] = useState<string | undefined>(undefined);

  if (pipeline.error !== undefined) {
    return (
      <Card className="pipeline-card">
        <details open>
          <PipelineSummary pipeline={pipeline} />
          <CardContent>
            <PipelineError pipeline={pipeline} />
          </CardContent>
        </details>
      </Card>
    );
  }

  // Карточка с порога — граф и последний исход; работа раскрывается щелчком
  // по узлу, а не первая сама собой: десять раскрытых работ на экране — стена.
  const job = pipeline.jobs.find((item) => item.id === selected);
  const last = runs[0];
  const typical = typicalRunText(typicalRun(runs));
  const command = `burnex run ${pipeline.file}`;

  return (
    <Card className="pipeline-card">
      <details open>
      <PipelineSummary pipeline={pipeline} />

      <CardContent>
        <div className="meta">
          <span>{pipeline.jobs.length === 1 ? '1 job' : `${pipeline.jobs.length} jobs`}</span>
          {pipeline.concurrency === undefined || pipeline.concurrency === 1 ? null : <span>concurrency {pipeline.concurrency}</span>}
          {pipeline.failFast === false ? <span>fail_fast off</span> : null}
          {typical === undefined ? null : <span className="pipeline-typical">{typical}</span>}
          <span className="pipeline-actions">
            <Tooltip content={<code>{command}</code>} side="left">
              <Button size="sm" variant="ghost" aria-label="Copy CLI command" onClick={() => copyCli(command)}>
                <Icon name="terminal" />
              </Button>
            </Tooltip>
            {/* Запуск — отсюда же, где пайплайн виден: форма открывается уже с ним.
                Кнопок «Run» на экране столько же, сколько пайплайнов, — главное
                действие у каждой одно, но выделено оно в форме, а не здесь. */}
            {onRun === undefined ? null : (
              <Button size="sm" variant="outline" className="pipeline-run" aria-label={`Run ${pipeline.name}`} onClick={onRun}>
                <Icon name="play" />
                Run…
              </Button>
            )}
          </span>
        </div>

        {pipeline.graph === undefined ? null : (
          <JobGraph
            graph={pipeline.graph}
            {...(job === undefined ? {} : { selected: job.id })}
            onSelect={(id) => setSelected(id === selected ? undefined : id)}
            subtitle={(node) => {
              const found = pipeline.jobs.find((item) => item.id === node.id);
              return found === undefined ? undefined : stepsOf(found);
            }}
          />
        )}

        {pipeline.jobs.length === 0 ? (
          <p className="note dim">This pipeline has no jobs.</p>
        ) : job === undefined ? null : (
          <JobCard
            job={job}
            pipeline={pipeline.agentEntryName ?? pipeline.name}
            {...(pipeline.agentPolicy === undefined ? {} : { agentPolicy: pipeline.agentPolicy })}
            {...(choices === undefined || pipeline.agentEntryName === undefined ? {} : { choices })}
            busy={busy}
            onApply={onApply}
          />
        )}

        {/* Выбор агента для всего пайплайна — настройка, а не устройство
            пайплайна: свёрнут в одну строку, которая называет текущий выбор.
            Политика сильно меняет смысл записи, поэтому названа внутри вместе
            с источником. */}
        <details className="pipeline-agents">
          <summary>
            <Icon name="chevron-right" size={13} className="pipeline-agents-chevron" />
            Agent selection
            <span className="pipeline-agents-current">{agentEntrySummary(pipeline.agentEntry)}</span>
          </summary>
          <div className="pipeline-agents-body">
            <div className="small dim">
              agent_policy <b>{pipeline.agentPolicy ?? 'force'}</b>
              {pipeline.agentPolicyFile === undefined ? '' : ` (${configSourceLabel(pipeline.agentPolicyFile)})`}
            </div>
            {pipeline.agentEntry?.mark === undefined ? null : (
              <div className="ctx dim entry-mark">{entryMarkLabel(pipeline.agentEntry.mark, pipeline.agentPolicy)}</div>
            )}
            {/* Без `name` документ записей выбора не читает: выбор, сохранённый
                под подставленным именем, ничего бы не изменил. */}
            {pipeline.agentEntryName !== undefined ? null : (
              <div className="ctx dim entry-mark">
                this pipeline has no name — add name: to the document to choose its agents here
              </div>
            )}
            {choices === undefined || pipeline.agentEntryName === undefined ? null : (
              <AgentSelector
                key={JSON.stringify(pipeline.agentEntry ?? null)}
                target={{ pipeline: pipeline.agentEntryName }}
                entry={pipeline.agentEntry}
                choices={choices}
                busy={busy}
                onApply={onApply}
              />
            )}
          </div>
        </details>
      </CardContent>
      </details>

      {/* Прогоны — на своём экране; здесь довольно счёта и последнего исхода. */}
      <CardFooter className="runs-note">
        {!runsKnown ? (
          'runs not loaded yet'
        ) : runs.length === 0 ? (
          'no runs yet'
        ) : (
          <>
            <span>{runs.length === 1 ? '1 run' : `${runs.length} runs`}</span>
            {last === undefined ? null : (
              <>
                <span>· latest</span>
                {/* Маршрут страницы прогона отключён — не-ссылка с названной
                    причиной, общий вид витрины (`ui-routes`, Решение 8). */}
                <TargetLink
                  target={RUN_TARGET}
                  params={{ projectKey: pipeline.projectKey, runId: last.runId }}
                  navigate={navigate}
                >
                  <span className="run-id">{last.shortId}</span>
                </TargetLink>
                <StatusBadge status={runState(last) ?? 'unknown'} size="sm" />
                <span title={fmtTime(last.startedAt)}>{fmtRelative(last.startedAt, Date.now())}</span>
              </>
            )}
          </>
        )}
      </CardFooter>
    </Card>
  );
}

export function Pipelines({
  overview,
  navigate,
}: {
  readonly overview: Overview | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  const [pipelines, setPipelines] = useState<readonly PipelineView[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [choices, setChoices] = useState<AgentChoices | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [saveError, setSaveError] = useState<string | undefined>(undefined);
  // Пайплайн, с которым открыта форма запуска; `undefined` — форма закрыта.
  const [launch, setLaunch] = useState<LaunchPrefill | undefined>(undefined);

  useEffect(() => {
    // Инвентарь пайплайнов не приходит потоком (демон не следит за файлами
    // проектов): перечитывается заново при каждом входе на экран.
    fetchPipelines()
      .then((data) => setPipelines(data.pipelines))
      .catch((failure: Error) => setError(failure.message));
    // Агенты и tier — из тех же настроек, что показывает экран «Агенты», без
    // пробы CLI. Без настроек экран остаётся читающим: выбирать не из чего.
    fetchSettings()
      .then((settings) => setChoices(agentChoices(settings)))
      .catch(() => setChoices(undefined));
  }, []);

  const apply = (target: PipelineAgentTarget, selection: PipelineAgentSelection | null): void => {
    setBusy(true);
    setSaveError(undefined);
    // Ответ — заново раскрытые пайплайны: запись могла проиграть документу, и
    // карточка обязана показать итог, а не то, что пользователь хотел.
    savePipelineAgent(target, selection)
      .then((data) => setPipelines(data.pipelines))
      .catch((failure: Error) => setSaveError(failure.message))
      .finally(() => setBusy(false));
  };

  if (error !== undefined) {
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
        <Alert variant="destructive">
          <AlertTitle>Could not load pipelines</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      </>
    );
  }
  if (pipelines === undefined) {
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
        <EmptyState title="Loading…" />
      </>
    );
  }

  const groups = groupProjects(pipelines, overview?.projects ?? []);
  // Прогоны без найденного пайплайна на этом экране не показываются: экран про
  // устройство пайплайнов, а сами прогоны целиком видны на своём экране.
  const withPipelines = groups.filter((group) => group.pipelines.length > 0);

  if (withPipelines.length === 0) {
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
        <EmptyState
          title="No pipelines found"
          description={
            <>
              The daemon looks for <code>burnex.yml</code> and <code>.burnex/pipelines/*.yml</code> in the
              projects whose runs it can see.
            </>
          }
        />
      </>
    );
  }

  // Один и тот же отказ у каждого пайплайна — беда общего файла
  // (конфигурации, плагина), а не пайплайнов: экран говорит о ней один раз.
  const shared = sharedFailure(withPipelines.flatMap((group) => group.pipelines.map((item) => item.pipeline)));
  if (shared !== undefined) {
    const place = failurePlace(shared);
    return (
      <>
        <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
        <ErrorState
          title="Pipelines can’t be shown until the configuration loads"
          description={
            <>
              Every pipeline fails with the same problem
              {place === undefined ? '.' : <>: <span className="mono">{place}</span></>}
            </>
          }
          details={<pre className="pipelines-shared-details">{failureDetails(shared)}</pre>}
        />
      </>
    );
  }

  return (
    <>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
      {saveError === undefined ? null : (
        <Alert variant="destructive">
          <AlertTitle>Could not save the selection</AlertTitle>
          <AlertDescription>{saveError}</AlertDescription>
        </Alert>
      )}
      {withPipelines.map((group) => (
        <section key={group.projectKey} className="pipelines-project">
          {group.projectPath === undefined ? (
            <>
              <h2 className="pipelines-project-title">{group.projectKey}</h2>
              <div className="pipelines-project-path unknown-path">{unknownPathLabel(group.projectKey)}</div>
            </>
          ) : (
            <>
              <h2 className="pipelines-project-title">{lastPathSegment(group.projectPath)}</h2>
              <div className="pipelines-project-path" title={group.projectPath}>
                {group.projectPath}
              </div>
            </>
          )}

          {group.pipelines.map((pipelineGroup) => (
            <PipelineCard
              key={`${pipelineGroup.pipeline.projectKey}/${pipelineGroup.pipeline.file}`}
              pipeline={pipelineGroup.pipeline}
              runs={pipelineGroup.runs}
              runsKnown={overview !== undefined}
              navigate={navigate}
              choices={choices}
              busy={busy}
              onApply={apply}
              onRun={() =>
                setLaunch({ projectKey: pipelineGroup.pipeline.projectKey, pipeline: pipelineGroup.pipeline.file })
              }
            />
          ))}
        </section>
      ))}
      <RunLaunchDialog
        open={launch !== undefined}
        {...(launch === undefined ? {} : { preselect: launch })}
        onClose={() => setLaunch(undefined)}
        navigate={navigate}
      />
    </>
  );
}
