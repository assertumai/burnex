import { useState, type JSX } from 'react';

import { diffLines, type DiffLine } from '../../../src/parts/pipeline/domain/textDiff.ts';
import {
  decideProposal,
  type ProjectProposalsPayload,
  type ProposalApiRecord,
  type ProposalsOverview,
} from '../api';
import { RelativeTime } from '../components/RelativeTime';
import { TargetLink } from '../routeLink';
import { RUN_TARGET } from '../screens/run';
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  EmptyState,
  Icon,
  LoadingState,
  Page,
  PageHeader,
  Section,
  StatusBadge,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Tooltip,
  Truncate,
  toast,
  type StatusKind,
} from '@burnex/ui';
import './proposals.css';

/**
 * Экран «Proposals» (`ui-proposals`, design.md Решение 8, 15; `ui-overhaul`):
 * правки файлов кабинета, предложенные агентом, дифом — по проектам и по
 * прогону-источнику. Открытые записи развёрнуты с кнопками решения, решённые
 * собраны таблицей на своей вкладке. Диф считает браузер построчным LCS
 * (`src/parts/pipeline/domain/textDiff.ts`) из содержимого цели на диске сейчас
 * и предложенного текста — оба уже пришли с `GET /api/proposals`.
 *
 * Проект без единой записи не показывается: раздел «queue is empty» на
 * каждый известный демону каталог превращал экран в перечень хэшей.
 */

export interface ProposalGroup {
  /** `undefined` — записи, поставленные вручную, вне прогона. */
  readonly runId: string | undefined;
  readonly records: readonly ProposalApiRecord[];
}

/** Группировка записей проекта по прогону-источнику, в порядке появления первой записи группы. */
export function groupByRun(records: readonly ProposalApiRecord[]): readonly ProposalGroup[] {
  const order: (string | undefined)[] = [];
  const byRun = new Map<string | undefined, ProposalApiRecord[]>();
  for (const record of records) {
    const key = record.origin.run;
    if (!byRun.has(key)) {
      byRun.set(key, []);
      order.push(key);
    }
    (byRun.get(key) as ProposalApiRecord[]).push(record);
  }
  return order.map((runId) => ({ runId, records: byRun.get(runId) as ProposalApiRecord[] }));
}

export function projectName(path: string | undefined, projectKey: string): string {
  if (path === undefined) return projectKey;
  const parts = path.split('/').filter((part) => part.length > 0);
  return parts.length === 0 ? path : (parts[parts.length - 1] as string);
}

const DIFF_MARKER: Record<DiffLine['kind'], string> = { added: '+', removed: '-', same: ' ' };

export function DiffView({ before, after }: { readonly before: string; readonly after: string }): JSX.Element {
  const lines = diffLines(before, after);
  const added = lines.filter((line) => line.kind === 'added').length;
  const removed = lines.filter((line) => line.kind === 'removed').length;
  return (
    <figure className="proposal-diff">
      <figcaption className="proposal-diff-stat">
        <span className="proposal-diff-plus">+{added}</span>
        <span className="proposal-diff-minus">−{removed}</span>
      </figcaption>
      <pre className="proposal-diff-body">
        {lines.map((line, index) => (
          <div key={index} className={`diff-line diff-${line.kind}`}>
            <span className="diff-marker" aria-hidden="true">
              {DIFF_MARKER[line.kind]}
            </span>
            <span className="diff-text">{line.text}</span>
          </div>
        ))}
      </pre>
    </figure>
  );
}

const DECIDED_TOAST: Record<'accept' | 'reject', string> = { accept: 'Proposal accepted', reject: 'Proposal rejected' };

export function ProposalActions({
  projectKey,
  record,
  onDecided,
  initialError,
}: {
  readonly projectKey: string;
  readonly record: ProposalApiRecord;
  readonly onDecided: () => void;
  /** Отказ, показанный сразу при первом рендере — только для проверки без имитации клика (`ui/test/proposals.test.tsx`). */
  readonly initialError?: string;
}): JSX.Element {
  const [busy, setBusy] = useState<'accept' | 'reject' | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(initialError);

  const decide = (decision: 'accept' | 'reject'): void => {
    setBusy(decision);
    setError(undefined);
    decideProposal({ project: projectKey, id: record.id, decision })
      .then(() => {
        setBusy(undefined);
        toast({
          title: DECIDED_TOAST[decision],
          description: decision === 'accept' ? `${record.target} is written.` : `${record.target} is left as it was.`,
          variant: 'success',
        });
        onDecided();
      })
      .catch((cause: unknown) => {
        setBusy(undefined);
        // Отказ решения показан на месте этой записи, не гася остальные
        // (`ui-proposals`, «Отказ решения локален»).
        setError(cause instanceof Error ? cause.message : String(cause));
      });
  };

  return (
    <div className="proposal-actions">
      {error === undefined ? null : (
        <Alert variant="destructive" className="proposal-error">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      <Button size="sm" variant="secondary" disabled={busy !== undefined} onClick={() => decide('reject')}>
        {busy === 'reject' ? 'Rejecting…' : 'Reject'}
      </Button>
      <Button size="sm" variant="primary" disabled={busy !== undefined} onClick={() => decide('accept')}>
        {busy === 'accept' ? 'Accepting…' : 'Accept'}
      </Button>
    </div>
  );
}

function OriginLabel({
  projectKey,
  runId,
  navigate,
}: {
  readonly projectKey: string;
  readonly runId: string | undefined;
  readonly navigate: (href: string) => void;
}): JSX.Element {
  if (runId === undefined) return <span>proposed manually</span>;
  return (
    <TargetLink target={RUN_TARGET} params={{ projectKey, runId }} navigate={navigate}>
      run {runId}
    </TargetLink>
  );
}

const ACTION_LABEL: Record<string, string> = { create: 'new file', update: 'edit', delete: 'delete' };

function PendingCard({
  projectKey,
  record,
  onDecided,
}: {
  readonly projectKey: string;
  readonly record: ProposalApiRecord;
  readonly onDecided: () => void;
}): JSX.Element {
  return (
    <article className="proposal-card" aria-label={record.target}>
      <header className="proposal-head">
        <Icon name="file-diff" size={16} className="proposal-icon" />
        <code className="proposal-target">{record.target}</code>
        <Badge variant="outline">{ACTION_LABEL[record.action] ?? record.action}</Badge>
        <span className="proposal-time">
          <RelativeTime value={record.createdAt} />
        </span>
      </header>
      {record.reason === undefined ? null : <p className="proposal-reason">{record.reason}</p>}
      <DiffView before={record.currentContent ?? ''} after={record.content} />
      <ProposalActions projectKey={projectKey} record={record} onDecided={onDecided} />
    </article>
  );
}

const DECISION: Record<Exclude<ProposalApiRecord['state'], 'pending'>, { readonly kind: StatusKind; readonly label: string }> = {
  accepted: { kind: 'success', label: 'Accepted' },
  rejected: { kind: 'canceled', label: 'Rejected' },
};

function ResolvedTable({
  projectKey,
  records,
  navigate,
}: {
  readonly projectKey: string;
  readonly records: readonly ProposalApiRecord[];
  readonly navigate: (href: string) => void;
}): JSX.Element {
  return (
    <Table className="proposals-resolved" stack>
      <TableHeader>
        <TableRow>
          <TableHead>Target</TableHead>
          <TableHead>Decision</TableHead>
          <TableHead>Origin</TableHead>
          <TableHead>Decided</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {records.map((record) => {
          const decision = record.state === 'pending' ? undefined : DECISION[record.state];
          return (
            <TableRow key={record.id}>
              <TableCell data-label="Target">
                <code className="proposal-target">{record.target}</code>
              </TableCell>
              <TableCell data-label="Decision">
                {decision === undefined ? null : <StatusBadge kind={decision.kind} label={decision.label} size="sm" />}
              </TableCell>
              <TableCell data-label="Origin" className="proposals-quiet">
                <OriginLabel projectKey={projectKey} runId={record.origin.run} navigate={navigate} />
              </TableCell>
              <TableCell data-label="Decided" className="proposals-quiet">
                <RelativeTime value={record.decidedAt} />
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}

function ModeBadge({ mode }: { readonly mode: ProjectProposalsPayload['mode'] }): JSX.Element {
  const direct = mode === 'direct';
  return (
    <Tooltip
      side="left"
      content={
        direct
          ? 'Agents write proposed changes straight to disk; this page only keeps the record.'
          : 'Proposed changes wait here until you accept or reject them.'
      }
    >
      <Badge variant={direct ? 'warning' : 'outline'} tabIndex={0}>
        {direct ? 'direct write' : 'queue'}
      </Badge>
    </Tooltip>
  );
}

function ProjectProposals({
  project,
  navigate,
  onDecided,
}: {
  readonly project: ProjectProposalsPayload;
  readonly navigate: (href: string) => void;
  readonly onDecided: () => void;
}): JSX.Element {
  const pending = project.records.filter((record) => record.state === 'pending');
  const resolved = project.records.filter((record) => record.state !== 'pending');
  const groups = groupByRun(pending);
  const path: string | undefined = project.projectPath;

  return (
    <Section
      title={projectName(path, project.projectKey)}
      count={pending.length}
      description={path === undefined ? undefined : <Truncate text={path} mono className="proposals-path" />}
      actions={<ModeBadge mode={project.mode} />}
      className="proposals-project"
    >
      {project.invalid.map((item) => (
        <Alert variant="destructive" key={item.file} className="proposals-invalid">
          <AlertDescription>
            <span className="mono">{item.file}</span> can’t be read: {item.reason}
          </AlertDescription>
        </Alert>
      ))}
      <Tabs defaultValue={pending.length > 0 || resolved.length === 0 ? 'pending' : 'resolved'}>
        <TabsList>
          <TabsTrigger value="pending">Pending ({pending.length})</TabsTrigger>
          <TabsTrigger value="resolved">Resolved ({resolved.length})</TabsTrigger>
        </TabsList>
        <TabsContent value="pending">
          {groups.length === 0 ? (
            <EmptyState size="compact" icon="circle-check" title="Nothing is waiting for a decision." />
          ) : null}
          {groups.map((group) => (
            <div className="proposal-group" key={group.runId ?? 'manual'}>
              <div className="proposal-group-head">
                <OriginLabel projectKey={project.projectKey} runId={group.runId} navigate={navigate} />
              </div>
              {group.records.map((record) => (
                <PendingCard key={record.id} projectKey={project.projectKey} record={record} onDecided={onDecided} />
              ))}
            </div>
          ))}
        </TabsContent>
        <TabsContent value="resolved">
          {resolved.length === 0 ? (
            <EmptyState size="compact" icon="history" title="No decisions yet." />
          ) : (
            <ResolvedTable projectKey={project.projectKey} records={resolved} navigate={navigate} />
          )}
        </TabsContent>
      </Tabs>
    </Section>
  );
}

const TITLE = 'Proposals';
const DESCRIPTION = 'Changes agents proposed to a project’s .burnex/ files. Nothing is written until you accept.';

export function Proposals({
  overview,
  navigate,
  onDecided = () => {},
}: {
  readonly overview: ProposalsOverview | undefined;
  readonly navigate: (href: string) => void;
  readonly onDecided?: () => void;
}): JSX.Element {
  const header = <PageHeader title={TITLE} description={DESCRIPTION} />;
  if (overview === undefined) {
    return (
      <Page>
        {header}
        <LoadingState variant="cards" rows={2} label="Loading…" />
      </Page>
    );
  }
  const projects = overview.projects.filter((project) => project.records.length > 0 || project.invalid.length > 0);
  if (projects.length === 0) {
    return (
      <Page>
        {header}
        <EmptyState
          icon="git-pull-request-arrow"
          title="No proposals yet"
          description={
            <>
              When an agent proposes a change to widgets, dashboards or plugins, it shows up here as a diff to accept or
              reject. Agents queue one with <code>burnex propose &lt;target&gt; --from &lt;file&gt;</code>.
            </>
          }
        />
      </Page>
    );
  }
  return (
    <Page>
      {header}
      {projects.map((project) => (
        <ProjectProposals key={project.projectKey} project={project} navigate={navigate} onDecided={onDecided} />
      ))}
    </Page>
  );
}
