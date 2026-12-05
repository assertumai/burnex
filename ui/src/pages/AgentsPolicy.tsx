import { useState, type JSX } from 'react';

import {
  Badge,
  Card,
  EmptyState,
  ErrorState,
  LoadingState,
  Section,
  Tooltip,
  Truncate,
  toast,
} from '@burnex/ui';
import { configSourceLabel } from '../format';
import { lastPathSegment, unknownPathLabel } from '../../../src/parts/ui/runsView';
import {
  savePipelineAgent,
  type PipelineAgentSelection,
  type PipelineAgentTarget,
  type PipelineJobView,
  type PipelineStepView,
  type PipelineView,
  type Settings,
} from '../api';
import {
  AgentSelector,
  agentChoices,
  agentOriginLabel,
  effortOriginLabel,
  entryMarkLabel,
  modelOriginLabel,
} from './PipelineAgents';

/**
 * Вкладка Policy экрана «Agents» (`ui-agents-settings-merge`, design.md
 * Решение 4, 5): по каждому пайплайну — действующий `agent_policy` с файлом,
 * запись выбора агента на пайплайн и на каждый агентский шаг. Селектор,
 * варианты и подписи слоёв — те же, что на карточке шага «Pipelines»
 * (`./PipelineAgents.tsx`): здесь другая компоновка — все пайплайны и все
 * агентские шаги плоско, без графа и без командных шагов, — а не другая логика.
 */

/**
 * Источник политики словами витрины. Встроенное умолчание демон называет
 * русским словом своего журнала конфигурации — браузер говорит по-английски.
 */
export function policySourceLabel(file: string | undefined): string | undefined {
  if (file === undefined) return undefined;
  return configSourceLabel(file);
}

/** Агентский шаг с работой, в чьей записи `step_agents` он живёт. */
export interface AgentStepRow {
  readonly job: PipelineJobView;
  readonly step: PipelineStepView;
}

/** Только агентские шаги — командным, скриптовым и плагинным агента не выбирают. */
export function agentSteps(pipeline: PipelineView): readonly AgentStepRow[] {
  return pipeline.jobs.flatMap((job) => job.steps.filter((step) => step.kind === 'agent').map((step) => ({ job, step })));
}

/** Пайплайны по проекту в порядке первого появления: ключ, путь и сами пайплайны. */
export function groupByProject(pipelines: readonly PipelineView[]): readonly {
  readonly projectKey: string;
  readonly projectPath: string;
  readonly pipelines: readonly PipelineView[];
}[] {
  const groups = new Map<string, { projectKey: string; projectPath: string; pipelines: PipelineView[] }>();
  for (const pipeline of pipelines) {
    const group = groups.get(pipeline.projectKey);
    if (group === undefined) {
      groups.set(pipeline.projectKey, { projectKey: pipeline.projectKey, projectPath: pipeline.projectPath, pipelines: [pipeline] });
    } else {
      group.pipelines.push(pipeline);
    }
  }
  return [...groups.values()];
}

function StepRow({
  pipeline,
  row,
  choices,
  busy,
  onApply,
}: {
  readonly pipeline: PipelineView;
  readonly row: AgentStepRow;
  readonly choices: ReturnType<typeof agentChoices> | undefined;
  readonly busy: boolean;
  readonly onApply: (target: PipelineAgentTarget, selection: PipelineAgentSelection | null) => void;
}): JSX.Element {
  const { job, step } = row;
  const origins = [
    step.agentOrigin === undefined ? undefined : agentOriginLabel(step.agentOrigin),
    step.modelOrigin === undefined ? undefined : modelOriginLabel(step.modelOrigin),
    step.effortOrigin === undefined ? undefined : effortOriginLabel(step.effortOrigin),
  ].filter((part): part is string => part !== undefined);
  return (
    <li className="policy-step">
      <div className="policy-step-head">
        <span className="policy-step-name">
          {job.id}/{step.id}
        </span>
        {step.agent === undefined ? null : (
          <span className="policy-step-current">
            {step.agent}
            {step.model === undefined ? '' : ` · ${step.model}`}
            {step.effort === undefined ? '' : ` · effort ${step.effort}`}
          </span>
        )}
      </div>
      {origins.length === 0 ? null : <div className="policy-origin">{origins.join(' · ')}</div>}
      {step.agentEntry?.mark === undefined ? null : (
        <div className="policy-mark">{entryMarkLabel(step.agentEntry.mark, pipeline.agentPolicy)}</div>
      )}
      {choices === undefined || pipeline.agentEntryName === undefined ? null : (
        <AgentSelector
          key={JSON.stringify(step.agentEntry ?? null)}
          target={{ pipeline: pipeline.agentEntryName, job: job.agentEntryJob, step: step.id }}
          entry={step.agentEntry}
          choices={choices}
          busy={busy}
          onApply={onApply}
        />
      )}
    </li>
  );
}

function PolicyCard({
  pipeline,
  choices,
  busy,
  onApply,
}: {
  readonly pipeline: PipelineView;
  readonly choices: ReturnType<typeof agentChoices> | undefined;
  readonly busy: boolean;
  readonly onApply: (target: PipelineAgentTarget, selection: PipelineAgentSelection | null) => void;
}): JSX.Element {
  const head = (
    <div className="policy-card-head">
      <h3 className="policy-card-title">{pipeline.name}</h3>
      <Truncate text={pipeline.file} mono className="policy-card-file" />
    </div>
  );
  if (pipeline.error !== undefined) {
    return (
      <Card className="policy-card">
        {head}
        {/* Неразобранный пайплайн не выпадает молча: политики и шагов у него нет, причина названа. */}
        <div className="policy-mark policy-mark--error">Could not be parsed — no policy or steps to show: {pipeline.error}</div>
      </Card>
    );
  }

  const steps = agentSteps(pipeline);
  const source = policySourceLabel(pipeline.agentPolicyFile);

  // Без агентских шагов выбирать нечего: четыре пустых поля и бейдж политики
  // на каждой такой карточке были шумом. Сохранённую запись всё же видно —
  // её можно снять.
  if (steps.length === 0 && pipeline.agentEntry === undefined) {
    return (
      <Card className="policy-card policy-card--quiet">
        <div className="policy-card-top">
          {head}
          <span className="policy-empty-steps">No agent steps</span>
        </div>
      </Card>
    );
  }

  return (
    <Card className="policy-card">
      <div className="policy-card-top">
        {head}
        <Tooltip content={source === undefined ? 'agent_policy of this pipeline' : `agent_policy from ${source}`}>
          <Badge variant="secondary" className="policy-badge" tabIndex={0}>
            policy: {pipeline.agentPolicy ?? 'force'}
          </Badge>
        </Tooltip>
      </div>
      {pipeline.agentEntry?.mark === undefined ? null : (
        <div className="policy-mark">{entryMarkLabel(pipeline.agentEntry.mark, pipeline.agentPolicy)}</div>
      )}
      {/* Без `name` документ записей выбора не читает — как и на «Pipelines». */}
      {pipeline.agentEntryName !== undefined ? null : (
        <div className="policy-mark">This pipeline has no name — add name: to the document to choose its agents here.</div>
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
      {steps.length === 0 ? (
        <div className="policy-empty-steps">No agent steps — command steps do not choose an agent.</div>
      ) : (
        <ul className="policy-steps" aria-label={`Agent steps of ${pipeline.name}`}>
          {steps.map((row) => (
            <StepRow
              key={`${row.job.id}/${row.step.id}`}
              pipeline={pipeline}
              row={row}
              choices={choices}
              busy={busy}
              onApply={onApply}
            />
          ))}
        </ul>
      )}
    </Card>
  );
}

export function AgentsPolicy({
  settings,
  pipelines,
  error,
  onPipelines,
  onRetry,
}: {
  readonly settings: Settings;
  /** `undefined` — ответ `/api/pipelines` ещё не пришёл. */
  readonly pipelines: readonly PipelineView[] | undefined;
  readonly error: string | undefined;
  /** Ответ записи — заново раскрытые пайплайны: запись могла проиграть документу. */
  readonly onPipelines: (pipelines: readonly PipelineView[]) => void;
  /** Повторить запрос пайплайнов после отказа. */
  readonly onRetry?: () => void;
}): JSX.Element {
  const [busy, setBusy] = useState(false);

  const apply = (target: PipelineAgentTarget, selection: PipelineAgentSelection | null): void => {
    setBusy(true);
    savePipelineAgent(target, selection)
      .then((data) => {
        onPipelines(data.pipelines);
        toast({ title: selection === null ? 'Agent selection cleared' : 'Agent selection saved', variant: 'success' });
      })
      .catch((failure: Error) => toast({ title: 'Could not save the selection', description: failure.message, variant: 'error' }))
      .finally(() => setBusy(false));
  };

  if (error !== undefined) {
    return (
      <ErrorState
        title="Couldn't load pipelines"
        description={error}
        {...(onRetry === undefined ? {} : { onRetry })}
      />
    );
  }
  if (pipelines === undefined) return <LoadingState variant="cards" rows={2} label="Loading pipelines…" />;
  if (pipelines.length === 0) {
    return (
      <EmptyState
        icon="workflow"
        title="No pipelines yet"
        description={
          <>
            Agent selection applies to pipelines the daemon can see. Add a project or create a pipeline with{' '}
            <code>burnex init</code>.
          </>
        }
      />
    );
  }

  const choices = agentChoices(settings);

  return (
    <div className="agents-policy">
      <p className="agents-intro">
        Choose the agent per pipeline or step. Entries are saved to your global config.
      </p>
      <details className="learn-more">
        <summary>Learn more</summary>
        <p>
          <code>agent_policy</code> says whether the pipeline document or these entries win: under <code>force</code> an
          entry only fills what the document left unset, under <code>fallback</code> it overrides the document. Entries
          are written to <code>{settings.file}</code>; the same selectors sit on each step card of the Pipelines screen.
        </p>
      </details>
      {groupByProject(pipelines).map((group) => (
        <Section
          key={group.projectKey}
          title={lastPathSegment(group.projectPath) || group.projectKey}
          count={group.pipelines.length}
          description={
            group.projectPath === '' ? unknownPathLabel(group.projectKey) : <Truncate text={group.projectPath} mono />
          }
        >
          <div className="policy-cards">
            {group.pipelines.map((pipeline) => (
              <PolicyCard
                key={`${pipeline.projectKey}/${pipeline.file}`}
                pipeline={pipeline}
                choices={choices}
                busy={busy}
                onApply={apply}
              />
            ))}
          </div>
        </Section>
      ))}
    </div>
  );
}
