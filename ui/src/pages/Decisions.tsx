import type { JSX } from 'react';

import type { Overview } from '../api';
import { GateCard } from '../components/GateCard';
import { fmtTime } from '../format';
import { gateRows, type GateRow } from '../gate';
import { runHref } from '../runTargets';
import { useNow } from '../useNow';
import { EmptyState, PageHeader } from '@burnex/ui';
import { lastPathSegment } from '../../../src/parts/ui/runsView';
import './decisions.css';

/**
 * Экран «Решения» (`user-decision-steps`, design.md решение 11): очередь
 * ожидающих прогонов, собранная из обзора, который витрина уже получает
 * живьём по `GET /api/events` (`overview`) — свой маршрут чтения экран не
 * заводит. Каждое ожидание — та же карточка, что на странице прогона
 * (`GateCard`): кнопки строятся только по исходам, объявленным самим
 * ожиданием (design.md, решение 1). Самое давнее ожидание стоит первым.
 */

export type Row = GateRow;
export { canSubmit, restartTargets } from '../gate';
export const rows = gateRows;

/** Ссылка на страницу прогона с выбранным ждущим шагом; без маршрута — просто текст. */
function RunLink({ row, navigate }: { readonly row: Row; readonly navigate: (href: string) => void }): JSX.Element {
  const href = runHref(row.projectKey, row.run.runId, { job: row.awaiting.job, step: row.awaiting.step });
  if (href === undefined) return <span className="mono">{row.run.shortId}</span>;
  return (
    <a
      href={href}
      className="decision-run-link"
      onClick={(event) => {
        if (event.metaKey || event.ctrlKey || event.button !== 0) return;
        event.preventDefault();
        navigate(href);
      }}
    >
      run <span className="mono">{row.run.shortId}</span>
    </a>
  );
}

export function Decisions({
  overview,
  navigate,
  now: fixedNow,
}: {
  readonly overview: Overview | undefined;
  readonly navigate: (href: string) => void;
  /** «Сейчас» для проверок; без него экран тикает сам. */
  readonly now?: number;
}): JSX.Element {
  const list = rows(overview);
  const ticking = useNow(1000, fixedNow === undefined && list.length > 0);
  const now = fixedNow ?? ticking;

  const header = (
    <PageHeader
      title="Decisions"
      description="Runs paused at a step that waits for a human answer, longest-waiting first. Pick one of the outcomes the step declared, or open the run for context."
    />
  );

  if (list.length === 0) {
    return (
      <>
        {header}
        <EmptyState title="Nothing to decide" description="No run is waiting for a decision." />
      </>
    );
  }

  return (
    <>
      {header}
      <p className="small dim decisions-count" role="status" aria-live="polite">
        {list.length} {list.length === 1 ? 'decision is' : 'decisions are'} waiting
      </p>
      <ol className="decisions-list">
        {list.map((row) => (
          <li key={`${row.projectKey}/${row.run.runId}/${row.awaiting.wait_id}`}>
            <GateCard
              address={`${row.projectKey}/${row.run.runId}`}
              awaiting={row.awaiting}
              now={now}
              {...(row.run.abandoned ? { abandoned: { shortId: row.run.shortId } } : {})}
              context={
                <>
                  <span title={row.projectPath ?? row.projectKey}>
                    {row.projectPath === undefined ? row.projectKey : lastPathSegment(row.projectPath)}
                  </span>
                  {' · '}
                  {row.run.pipeline || 'unnamed'}
                  {' · '}
                  <RunLink row={row} navigate={navigate} />
                  {' · step '}
                  <span className="mono">
                    {row.awaiting.job}/{row.awaiting.step}
                  </span>
                  {row.awaiting.deadline === undefined ? null : <> · deadline {fmtTime(row.awaiting.deadline)}</>}
                </>
              }
            />
          </li>
        ))}
      </ol>
    </>
  );
}
