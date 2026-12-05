import { useState, type JSX, type ReactNode } from 'react';

import {
  deleteRuns,
  deleteUsageRecords,
  selectRuns,
  selectUsageRecords,
  type CleanupTrait,
  type Overview,
  type RemovalSummary,
  type RunCandidate,
  type RunSelection,
  type StatsOutcome,
  type UsageRecordCandidate,
  type UsageRecordRemovalSummary,
  type UsageRecordSelection,
} from '../api';
import { fmtBytes, fmtDuration } from '../format';
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  Card,
  Checkbox,
  ConfirmDialog,
  EmptyState,
  Field,
  Icon,
  Input,
  Page,
  PageHeader,
  Section,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  StatusBadge,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Truncate,
  toast,
} from '@burnex/ui';
import { RelativeTime } from '../components/RelativeTime';
import './cleanup.css';

/**
 * Уборка: две отдельные цели, и один запрос не смешивает их (design.md
 * изменения run-stats-retention, Решение 14) — файлы прогонов (этот раздел, в
 * основном как раньше) и записи хранилища расхода (раздел ниже). Отбор
 * (`GET`) ничего не трогает на диске и отвечает списком с числом и объёмом,
 * удаление (`DELETE`) идёт по явному списку адресов, увиденных в этом ответе:
 * признак между показом и подтверждением мог захватить новый прогон —
 * удалиться должно ровно то, что человек видел.
 *
 * Снятие статистики вместе с файлами — отдельная кнопка со своим
 * подтверждением: умолчание «сохранить» отвечает и на вопрос, что происходит,
 * когда человек про статистику вообще не думал (Решение 10, 11).
 */

const TRAITS: readonly { readonly id: CleanupTrait; readonly title: string; readonly hint: string }[] = [
  { id: 'abandoned', title: 'Abandoned', hint: 'The engine process died before recording an outcome' },
  { id: 'failed', title: 'Failed', hint: 'Failed, canceled or budget exceeded' },
];

const OUTCOME_TITLE: Readonly<Record<string, string>> = {
  removed: 'removed',
  skipped_missing: 'already gone',
  skipped_alive: 'running — left alone',
  failed: 'failed',
};

/** Судьба записи хранилища у прогона: третий исход — «записи и не было». */
const STATS_TITLE: Readonly<Record<StatsOutcome, string>> = {
  kept: 'kept',
  removed: 'removed',
  missing: 'no record',
};

/**
 * Значение пункта «все проекты» в выпадающем списке: у Radix пункт с пустой
 * строкой запрещён, а вернуться к «всем» после выбора проекта нужно уметь —
 * поэтому пустой фильтр представлен своим ключом, который наружу уходит
 * пустой строкой, как и раньше.
 */
const ALL_PROJECTS = '__all__';

type ProjectOption = { readonly key: string; readonly path?: string };

/** Прогон в адресе `<проект>/<прогон>`: на экране проекта достаточно один раз. */
function runIdOf(address: string): string {
  return address.slice(address.indexOf('/') + 1);
}

/** Сколько прогонов словами: «1 run», «12 runs». */
function runsWord(count: number): string {
  return `${count} run${count === 1 ? '' : 's'}`;
}

function recordsWord(count: number): string {
  return `${count} usage record${count === 1 ? '' : 's'}`;
}

/** Таблица отобранных прогонов: прогон, отметки, объём, конец и возраст. */
export function CandidateTable({ runs }: { readonly runs: readonly RunCandidate[] }): JSX.Element {
  return (
    <Table sticky stack density="compact" className="cleanup-table">
      <TableHeader>
        <TableRow>
          <TableHead>Run</TableHead>
          <TableHead>Statistics</TableHead>
          <TableHead numeric>Size</TableHead>
          <TableHead>Ended</TableHead>
          <TableHead numeric>Age</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {runs.map((run) => (
          <TableRow key={run.address} data-usage-record={run.hasUsageRecord ? 'yes' : 'no'}>
            <TableCell>
              <span className="cleanup-run">
                <Truncate text={runIdOf(run.address)} mono />
                {run.unreadable ? <Badge variant="warning">unreadable</Badge> : null}
              </span>
            </TableCell>
            <TableCell data-label="Statistics">
              {run.hasUsageRecord ? (
                <span className="cleanup-stats">stays in history</span>
              ) : (
                <Badge variant="outline">no record</Badge>
              )}
            </TableCell>
            <TableCell numeric data-label="Size">
              {fmtBytes(run.sizeBytes)}
            </TableCell>
            <TableCell data-label="Ended">
              <RelativeTime value={run.endedAt} />
            </TableCell>
            <TableCell numeric data-label="Age">
              {fmtDuration(run.ageMs)}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

/** Таблица отобранных записей хранилища: прогон, исход, конец и возраст. */
export function RecordTable({ records }: { readonly records: readonly UsageRecordCandidate[] }): JSX.Element {
  return (
    <Table sticky stack density="compact" className="cleanup-table">
      <TableHeader>
        <TableRow>
          <TableHead>Run</TableHead>
          <TableHead>Status</TableHead>
          <TableHead>Ended</TableHead>
          <TableHead numeric>Age</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {records.map((record) => (
          <TableRow key={record.address}>
            <TableCell>
              <span className="cleanup-run">
                <Truncate text={runIdOf(record.address)} mono />
              </span>
            </TableCell>
            <TableCell data-label="Status">
              <StatusBadge status={record.status} size="sm" />
            </TableCell>
            <TableCell data-label="Ended">
              <RelativeTime value={record.endedAt} />
            </TableCell>
            <TableCell numeric data-label="Age">
              {fmtDuration(record.ageMs)}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

/**
 * Поле «старше» и «проект» — общий вид для обоих разделов уборки.
 *
 * `idPrefix` строит собственные `id` для каждого раздела (`files-cleanup-age`,
 * `stats-cleanup-age`): без него оба вызова компонента называли бы поля
 * одинаковым `id`, и подпись нижнего раздела ставила бы курсор в поле
 * верхнего (design.md, Решение 5).
 */
export function AgeAndProjectFields({
  idPrefix,
  olderThan,
  onOlderThan,
  project,
  onProject,
  projects,
}: {
  readonly idPrefix: string;
  readonly olderThan: string;
  readonly onOlderThan: (value: string) => void;
  readonly project: string;
  readonly onProject: (value: string) => void;
  readonly projects: readonly ProjectOption[];
}): JSX.Element {
  const ageId = `${idPrefix}-cleanup-age`;
  const projectId = `${idPrefix}-cleanup-project`;
  return (
    <div className="cleanup-fields">
      <Field label="Older than" help="For example 7d, 12h or 30m.">
        <Input
          id={ageId}
          className="mono cleanup-age"
          value={olderThan}
          placeholder="Any age"
          onChange={(event) => onOlderThan(event.target.value)}
        />
      </Field>
      <Field label="Project" htmlFor={projectId}>
        <Select value={project === '' ? ALL_PROJECTS : project} onValueChange={(value) => onProject(value === ALL_PROJECTS ? '' : value)}>
          <SelectTrigger id={projectId} className="cleanup-project">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL_PROJECTS}>All projects</SelectItem>
            {projects.map((item) => (
              <SelectItem key={item.key} value={item.key}>
                {item.path ?? item.key}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    </div>
  );
}

/** Признаки исхода — группа флажков с подписью над ней, тем же видом, что подпись поля. */
function TraitGroup({ children }: { readonly children: ReactNode }): JSX.Element {
  return (
    <fieldset className="cleanup-traits">
      <legend className="sc-field-label">Outcome</legend>
      <div className="cleanup-trait-list">{children}</div>
    </fieldset>
  );
}

/** Полоса «показать отбор»: кнопка и причина, по которой её нельзя нажать. */
function PreviewBar({
  busy,
  disabledReason,
  onPreview,
}: {
  readonly busy: boolean;
  readonly disabledReason: string | undefined;
  readonly onPreview: () => void;
}): JSX.Element {
  return (
    <div className="cleanup-preview-bar">
      <Button variant="secondary" disabled={busy || disabledReason !== undefined} onClick={onPreview}>
        <Icon name="search" size={14} />
        {busy ? 'Selecting…' : 'Preview selection'}
      </Button>
      {disabledReason === undefined ? null : <span className="cleanup-hint">{disabledReason}</span>}
    </div>
  );
}

export interface FilesPreviewProps {
  readonly selection: RunSelection;
  readonly busy: boolean;
  readonly onDelete: () => void;
  readonly onDeleteWithStats: () => void;
  readonly onClear: () => void;
}

/**
 * Показ отбора файлов до подтверждения: число прогонов, объём, судьба
 * статистики словами и две отдельные кнопки — обычное удаление сохраняет
 * статистику, снятие статистики — своё действие со своим подтверждением.
 */
export function FilesPreview({ selection, busy, onDelete, onDeleteWithStats, onClear }: FilesPreviewProps): JSX.Element {
  const recordCount = selection.runs.filter((run) => run.hasUsageRecord).length;
  return (
    <div className="cleanup-preview" data-preview="files">
      <div className="cleanup-summary" role="status">
        <strong>
          {runsWord(selection.count)} · {fmtBytes(selection.totalBytes)}
        </strong>{' '}
        {selection.count === 0 ? null : <span className="dim">selected · {recordsWord(recordCount)} in history</span>}
      </div>

      {/* Прогоны, которых отбор не назвал и проверить не смог: у отбора по
          сроку таких нет — срок берёт их по времени каталога, и они уже в
          списке (`uncheckedCount` в `src/parts/pipeline/run/cleanup.ts`). */}
      {selection.uncheckedCount === 0 ? null : (
        <p className="cleanup-hint">
          {selection.uncheckedCount} more run(s) are not listed — the journal is unreadable and the status could not be
          checked. Traits say nothing about them; they are selected by age (the “Older than” field).
        </p>
      )}

      {selection.count === 0 ? (
        <EmptyState size="compact" icon="circle-check" title="No run matches the conditions" description="Nothing was deleted." />
      ) : (
        <>
          <CandidateTable runs={selection.runs} />
          <p className="cleanup-hint">
            Deleting removes files only: the usage summary of{' '}
            {recordCount === selection.count ? 'every run stays' : `${recordCount} of ${selection.count} is already stored and stays`}{' '}
            in history.
          </p>
          <div className="cleanup-actions">
            <Button variant="danger" disabled={busy} onClick={onDelete}>
              <Icon name="trash-2" size={14} />
              Delete {runsWord(selection.count)} · free {fmtBytes(selection.totalBytes)}
            </Button>
            <Button variant="destructive" disabled={busy || recordCount === 0} onClick={onDeleteWithStats}>
              Delete files and statistics…
            </Button>
            <Button variant="ghost" disabled={busy} onClick={onClear}>
              Clear
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

function FilesOutcome({ summary }: { readonly summary: RemovalSummary }): JSX.Element {
  const removed = summary.outcomes.filter((item) => item.outcome === 'removed').length;
  return (
    <details className="cleanup-outcome" open={removed !== summary.outcomes.length}>
      <summary>
        Last cleanup: freed {fmtBytes(summary.freedBytes)}, removed {removed} of {summary.outcomes.length}
      </summary>
      <Table stack density="compact" className="cleanup-table">
        <TableHeader>
          <TableRow>
            <TableHead>Run</TableHead>
            <TableHead>Files</TableHead>
            <TableHead>Statistics</TableHead>
            <TableHead>Reason</TableHead>
            <TableHead numeric>Size</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {summary.outcomes.map((item) => (
            <TableRow key={item.address}>
              <TableCell>
                <span className="cleanup-run">
                  <Truncate text={runIdOf(item.address)} mono />
                </span>
              </TableCell>
              <TableCell data-label="Files">
                <StatusBadge
                  size="sm"
                  kind={item.outcome === 'removed' ? 'success' : item.outcome === 'failed' ? 'failed' : 'skipped'}
                  label={OUTCOME_TITLE[item.outcome] ?? item.outcome}
                />
              </TableCell>
              <TableCell data-label="Statistics">{item.stats === undefined ? '' : STATS_TITLE[item.stats]}</TableCell>
              <TableCell data-label="Reason" className="cleanup-reason">
                {item.reason ?? ''}
              </TableCell>
              <TableCell numeric data-label="Size">
                {item.sizeBytes === undefined ? '' : fmtBytes(item.sizeBytes)}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </details>
  );
}

/** Удаление файлов прогонов: отбор, подтверждение, отдельная кнопка со статистикой. */
function FilesSection({ projects }: { readonly projects: readonly ProjectOption[] }): JSX.Element {
  const [traits, setTraits] = useState<readonly CleanupTrait[]>([]);
  const [olderThan, setOlderThan] = useState('');
  const [project, setProject] = useState('');

  const [selection, setSelection] = useState<RunSelection | undefined>(undefined);
  const [confirming, setConfirming] = useState<'keep' | 'drop' | undefined>(undefined);
  const [summary, setSummary] = useState<RemovalSummary | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  // Всякая правка условий обесценивает прежний отбор: оставить его на экране
  // значило бы предложить подтвердить список, собранный по другим условиям.
  const invalidate = (): void => {
    setSelection(undefined);
    setSummary(undefined);
  };

  const toggle = (trait: CleanupTrait): void => {
    invalidate();
    setTraits((current) => (current.includes(trait) ? current.filter((item) => item !== trait) : [...current, trait]));
  };

  const runSelect = (): void => {
    setBusy(true);
    setError(undefined);
    setSummary(undefined);
    selectRuns({
      traits,
      ...(olderThan === '' ? {} : { olderThan }),
      ...(project === '' ? {} : { project }),
    })
      .then(setSelection)
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  };

  const confirm = (stats: 'keep' | 'drop'): void => {
    if (selection === undefined) return;
    setBusy(true);
    setError(undefined);
    deleteRuns(
      selection.runs.map((run) => run.address),
      stats,
    )
      .then((result) => {
        const removed = result.outcomes.filter((item) => item.outcome === 'removed').length;
        setSummary(result);
        setSelection(undefined);
        setConfirming(undefined);
        toast({
          title: `Deleted ${runsWord(removed)}, freed ${fmtBytes(result.freedBytes)}`,
          description: stats === 'drop' ? 'Their usage statistics were removed too.' : 'Usage statistics stay in history.',
          variant: removed === result.outcomes.length ? 'success' : 'default',
        });
      })
      .catch((failure: Error) => {
        setError(failure.message);
        toast({ title: 'Could not delete the runs', description: failure.message, variant: 'error' });
      })
      .finally(() => setBusy(false));
  };

  const nothingAsked = traits.length === 0 && olderThan === '';
  const recordCount = selection?.runs.filter((run) => run.hasUsageRecord).length ?? 0;

  return (
    <Section
      title="Run files"
      description="Free disk space. Outcomes combine with “or”; an age narrows them to older runs."
    >
      <Card className="cleanup-panel">
        <TraitGroup>
          {TRAITS.map((trait) => (
            <Checkbox
              key={trait.id}
              label={trait.title}
              description={trait.hint}
              checked={traits.includes(trait.id)}
              onChange={() => toggle(trait.id)}
            />
          ))}
        </TraitGroup>
        <AgeAndProjectFields
          idPrefix="files"
          olderThan={olderThan}
          onOlderThan={(value) => {
            setOlderThan(value);
            invalidate();
          }}
          project={project}
          onProject={(value) => {
            setProject(value);
            invalidate();
          }}
          projects={projects}
        />
        <PreviewBar
          busy={busy && selection === undefined}
          disabledReason={nothingAsked ? 'Pick an outcome or an age: a selection without conditions would delete everything.' : undefined}
          onPreview={runSelect}
        />
        {error === undefined ? null : (
          <Alert variant="destructive" className="cleanup-error">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {selection === undefined ? null : (
          <FilesPreview
            selection={selection}
            busy={busy}
            onDelete={() => setConfirming('keep')}
            onDeleteWithStats={() => setConfirming('drop')}
            onClear={() => setSelection(undefined)}
          />
        )}
      </Card>
      {summary === undefined ? null : <FilesOutcome summary={summary} />}
      <ConfirmDialog
        open={confirming !== undefined && selection !== undefined}
        onOpenChange={(open) => (open ? undefined : setConfirming(undefined))}
        title={
          confirming === 'drop'
            ? `Delete ${runsWord(selection?.count ?? 0)} and their statistics?`
            : `Delete ${runsWord(selection?.count ?? 0)}?`
        }
        description={
          confirming === 'drop'
            ? `Frees ${fmtBytes(selection?.totalBytes ?? 0)} and removes ${recordsWord(recordCount)} from the usage history for good. This cannot be undone.`
            : `Frees ${fmtBytes(selection?.totalBytes ?? 0)}. The run files cannot be restored; their usage statistics stay in history.`
        }
        confirmLabel={confirming === 'drop' ? 'Delete files and statistics' : 'Delete files'}
        variant="danger"
        busy={busy}
        onConfirm={() => (confirming === undefined ? undefined : confirm(confirming))}
      />
    </Section>
  );
}

export interface RecordsPreviewProps {
  readonly selection: UsageRecordSelection;
  readonly busy: boolean;
  readonly onRemove: () => void;
  readonly onClear: () => void;
}

export function RecordsPreview({ selection, busy, onRemove, onClear }: RecordsPreviewProps): JSX.Element {
  return (
    <div className="cleanup-preview" data-preview="records">
      <div className="cleanup-summary" role="status">
        <strong>{recordsWord(selection.count)}</strong> {selection.count === 0 ? null : <span className="dim">selected · run files are untouched</span>}
      </div>
      {selection.count === 0 ? (
        <EmptyState size="compact" icon="circle-check" title="No record matches the conditions" description="Nothing was removed." />
      ) : (
        <>
          <RecordTable records={selection.records} />
          <div className="cleanup-actions">
            <Button variant="danger" disabled={busy} onClick={onRemove}>
              <Icon name="trash-2" size={14} />
              Remove {recordsWord(selection.count)}
            </Button>
            <Button variant="ghost" disabled={busy} onClick={onClear}>
              Clear
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

/** Снятие записей хранилища расхода — отдельная цель, файлов не касается. */
function StatsSection({ projects }: { readonly projects: readonly ProjectOption[] }): JSX.Element {
  const [failed, setFailed] = useState(false);
  const [olderThan, setOlderThan] = useState('');
  const [project, setProject] = useState('');

  const [selection, setSelection] = useState<UsageRecordSelection | undefined>(undefined);
  const [confirming, setConfirming] = useState(false);
  const [summary, setSummary] = useState<UsageRecordRemovalSummary | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);

  const invalidate = (): void => {
    setSelection(undefined);
    setSummary(undefined);
  };

  const runSelect = (): void => {
    setBusy(true);
    setError(undefined);
    setSummary(undefined);
    selectUsageRecords({
      failed,
      ...(olderThan === '' ? {} : { olderThan }),
      ...(project === '' ? {} : { project }),
    })
      .then(setSelection)
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  };

  const confirm = (): void => {
    if (selection === undefined) return;
    setBusy(true);
    setError(undefined);
    deleteUsageRecords(selection.records.map((record) => record.address))
      .then((result) => {
        setSummary(result);
        setSelection(undefined);
        setConfirming(false);
        toast({ title: `Removed ${recordsWord(result.removed)}`, variant: 'success' });
      })
      .catch((failure: Error) => {
        setError(failure.message);
        toast({ title: 'Could not remove the records', description: failure.message, variant: 'error' });
      })
      .finally(() => setBusy(false));
  };

  // Проект — такой же признак отбора, как срок и исход: названный без них, он
  // отбирает свою область целиком (`selectUsageRecords` в
  // `parts/pipeline/run/journal/usageStore.ts`), и запрещать такой отбор нечем.
  const nothingAsked = !failed && olderThan === '' && project === '';

  return (
    <Section
      title="Usage records"
      description="Trim the usage history; run files are untouched. An outcome, an age and a project narrow the selection together."
    >
      <Card className="cleanup-panel">
        <TraitGroup>
          <Checkbox
            label="Failed"
            description="Failed, canceled or budget exceeded"
            checked={failed}
            onChange={() => {
              setFailed((value) => !value);
              invalidate();
            }}
          />
        </TraitGroup>
        <AgeAndProjectFields
          idPrefix="stats"
          olderThan={olderThan}
          onOlderThan={(value) => {
            setOlderThan(value);
            invalidate();
          }}
          project={project}
          onProject={(value) => {
            setProject(value);
            invalidate();
          }}
          projects={projects}
        />
        <PreviewBar
          busy={busy && selection === undefined}
          disabledReason={nothingAsked ? 'Pick an outcome, an age or a project: a selection without conditions removes no records.' : undefined}
          onPreview={runSelect}
        />
        {error === undefined ? null : (
          <Alert variant="destructive" className="cleanup-error">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {selection === undefined ? null : (
          <RecordsPreview selection={selection} busy={busy} onRemove={() => setConfirming(true)} onClear={() => setSelection(undefined)} />
        )}
      </Card>
      {summary === undefined ? null : (
        <details className="cleanup-outcome">
          <summary>Last cleanup: removed {recordsWord(summary.removed)}</summary>
          <ul className="cleanup-outcome-list">
            {summary.outcomes.map((item) => (
              <li key={item.address}>
                <span className="mono">{runIdOf(item.address)}</span> — {OUTCOME_TITLE[item.outcome] ?? item.outcome}
              </li>
            ))}
          </ul>
        </details>
      )}
      <ConfirmDialog
        open={confirming && selection !== undefined}
        onOpenChange={setConfirming}
        title={`Remove ${recordsWord(selection?.count ?? 0)}?`}
        description="Their runs disappear from usage history and spending totals for good. Run files are not touched."
        confirmLabel="Remove records"
        variant="danger"
        busy={busy}
        onConfirm={confirm}
      />
    </Section>
  );
}

export function Cleanup({ overview }: { readonly overview: Overview | undefined }): JSX.Element {
  const projects = overview?.projects ?? [];

  return (
    <Page>
      <PageHeader title="Cleanup" description="Delete run files or trim usage history. Every deletion is previewed first and applies only to the rows you saw." />
      <FilesSection projects={projects} />
      <StatsSection projects={projects} />
      <p className="cleanup-footnote">
        Projects whose folder no longer exists are forgotten automatically when the daemon starts: their run directories
        and usage records are removed.
      </p>
    </Page>
  );
}
