import { useCallback, useEffect, useRef, useState, type JSX, type ReactNode } from 'react';

import {
  fetchModels,
  fetchSystem,
  fetchSystemLog,
  fetchSystemUpdate,
  setSystemAutostart,
  startSystemUpdate,
  type SystemActionKind,
  type SystemAutostart,
  type SystemBackend,
  type SystemEngine,
  type SystemOverview,
  type SystemProbe,
  type SystemRefusal,
  type SystemUpdate,
} from '../api';
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  Card,
  DescriptionList,
  ErrorState,
  Icon,
  LoadingState,
  Page,
  PageHeader,
  Section,
  StatusBadge,
  StatusIcon,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tooltip,
  Truncate,
  toast,
  type StatusKind,
} from '@burnex/ui';
import { RelativeTime } from '../components/RelativeTime';
import './system.css';

/**
 * Экран «System» (`ui-system-health`): версия и способ установки, демон,
 * автозапуск, бэкенды и модели без цены. Открытие экрана — чтение без сети и
 * без новых проб; сеть только по кнопке «Check for updates», пробы моделей
 * только по кнопке «Check models».
 *
 * Сверху — полоса сводки: четыре состояния одной строкой каждое; ниже —
 * разделы со сведениями парами «название — значение». Предупреждением
 * показывается только то, что требует действия.
 */

const PAGE_TITLE = 'System';
const PAGE_DESCRIPTION = 'Engine version, the daemon, autostart, backends and models without a price.';

/** Сколько ждать возвращения демона после действия, прежде чем показать журнал. */
export const RESTART_WAIT_MS = 60_000;
const POLL_MS = 1_000;

const AUTH_NOTE =
  'Authentication is not probed: a call to the model costs money and quota. A refusal shows up after the first run that hit it.';

/** Что набрать в терминале, если действие с экрана не довело дело до конца. */
export const TERMINAL_COMMAND: Readonly<Record<SystemActionKind, string>> = {
  update: 'burnex update',
  autostart: 'burnex up --install',
};

function autostartOn(autostart: SystemAutostart): boolean {
  return autostart.supported && autostart.plist && autostart.loaded;
}

interface Vital {
  readonly key: string;
  readonly label: string;
  readonly kind: StatusKind;
  readonly value: ReactNode;
  readonly note: ReactNode;
}

/** Четыре состояния сводки: каждое — значок своей формы, значение и одна строка пояснения. */
export function systemVitals(overview: SystemOverview, update: SystemUpdate | undefined): readonly Vital[] {
  const { engine, daemon, autostart } = overview;
  const check = update?.check;
  const updateVital: Vital =
    engine.error !== undefined
      ? { key: 'update', label: 'Updates', kind: 'failed', value: 'Unavailable', note: 'Install method is not known' }
      : update === undefined
        ? { key: 'update', label: 'Updates', kind: 'unknown', value: 'Not checked', note: 'Check on demand' }
        : update.error !== undefined || check === undefined
          ? { key: 'update', label: 'Updates', kind: 'failed', value: 'Check failed', note: update.error ?? 'No answer' }
          : check.status === 'available'
            ? { key: 'update', label: 'Updates', kind: 'waiting', value: 'Available', note: check.latest ?? 'Ready to install' }
            : check.status === 'up-to-date'
              ? { key: 'update', label: 'Updates', kind: 'success', value: 'Up to date', note: check.version }
              : { key: 'update', label: 'Updates', kind: 'failed', value: 'Blocked', note: check.reason };
  const on = autostartOn(autostart);
  return [
    {
      key: 'engine',
      label: 'Engine',
      kind: engine.error === undefined ? 'success' : 'failed',
      value: engine.version ?? 'unknown',
      note: engine.method ?? 'install method unknown',
    },
    { key: 'daemon', label: 'Daemon', kind: 'success', value: 'Running', note: `port ${daemon.port} · PID ${daemon.pid}` },
    {
      key: 'autostart',
      label: 'Autostart',
      kind: !autostart.supported ? 'skipped' : on ? 'success' : 'unknown',
      value: !autostart.supported ? 'Unsupported' : on ? 'On' : 'Off',
      note: !autostart.supported ? 'macOS only' : on ? 'Starts at login' : 'Not launched at login',
    },
    updateVital,
  ];
}

function VitalsStrip({ vitals }: { readonly vitals: readonly Vital[] }): JSX.Element {
  return (
    <div className="system-vitals" role="list" aria-label="System summary">
      {vitals.map((vital) => (
        <div key={vital.key} className="system-vital" role="listitem" data-vital={vital.key}>
          <span className="system-vital-label">{vital.label}</span>
          <span className="system-vital-value">
            <StatusIcon kind={vital.kind} />
            {vital.value}
          </span>
          <span className="system-vital-note">{vital.note}</span>
        </div>
      ))}
    </div>
  );
}

function Path({ value }: { readonly value: string }): JSX.Element {
  return <Truncate text={value} mono />;
}

export function EngineCard({ engine }: { readonly engine: SystemEngine }): JSX.Element {
  const items: { term: string; description: ReactNode; key: string }[] = [
    { key: 'version', term: 'Version', description: <span className="mono">{engine.version ?? 'unknown'}</span> },
    {
      key: 'method',
      term: 'Install method',
      description:
        engine.method === undefined ? (
          <span className="dim">unknown</span>
        ) : (
          <>
            <span className="mono">{engine.method}</span>{' '}
            <span className="dim small">
              {engine.source === 'manifest' ? '(install passport)' : '(inferred from the engine path)'}
            </span>
          </>
        ),
    },
  ];
  if (engine.managed !== undefined) {
    items.push({
      key: 'ref',
      term: 'Ref',
      description: (
        <>
          <span className="mono">{engine.managed.ref}</span> <span className="dim small">version {engine.managed.version}</span>
        </>
      ),
    });
    items.push({
      key: 'release',
      term: 'Current release',
      description:
        engine.managed.release === undefined ? (
          <span className="dim">current does not point to a release</span>
        ) : (
          <span className="mono">{engine.managed.release}</span>
        ),
    });
    if (engine.managed.installedAt !== undefined) {
      items.push({ key: 'installed', term: 'Installed', description: <RelativeTime value={engine.managed.installedAt} /> });
    }
  }
  if (engine.checkoutDir !== undefined) items.push({ key: 'checkout', term: 'Checkout', description: <Path value={engine.checkoutDir} /> });
  if (engine.npmPackage !== undefined) {
    items.push({ key: 'package', term: 'Package', description: <span className="mono">{engine.npmPackage}</span> });
  }
  items.push({ key: 'root', term: 'Root', description: <Path value={engine.root} /> });
  return (
    <Section title="Install & version">
      <Card className="system-card">
        <DescriptionList items={items} />
        {engine.error === undefined ? null : (
          <Alert variant="destructive" className="system-note">
            <AlertTitle>Install method is not known</AlertTitle>
            <AlertDescription>{engine.error}</AlertDescription>
          </Alert>
        )}
      </Card>
    </Section>
  );
}

export function DaemonCard({ daemon }: { readonly daemon: SystemOverview['daemon'] }): JSX.Element {
  return (
    <Section title="Daemon" actions={daemon.underLaunchd ? <Badge variant="outline">started by the launchd agent</Badge> : undefined}>
      <Card className="system-card">
        <DescriptionList
          items={[
            { key: 'pid', term: 'PID', description: <span className="mono">{daemon.pid}</span> },
            { key: 'since', term: 'Up since', description: <RelativeTime value={daemon.startedAt} /> },
            { key: 'port', term: 'Port', description: <span className="mono">{daemon.port}</span> },
            {
              key: 'project',
              term: 'Project',
              description: daemon.projectRoot === undefined ? <span className="dim">not set</span> : <Path value={daemon.projectRoot} />,
            },
            { key: 'entry', term: 'Entry', description: <Path value={daemon.entry} /> },
          ]}
        />
      </Card>
    </Section>
  );
}

export interface AutostartCardProps {
  readonly autostart: SystemAutostart;
  readonly engineMethod: SystemEngine['method'];
  readonly busy: boolean;
  readonly onToggle: (enabled: boolean) => void;
}

export function AutostartCard({ autostart, engineMethod, busy, onToggle }: AutostartCardProps): JSX.Element {
  const on = autostartOn(autostart);
  return (
    <Section title="Autostart">
      <Card className="system-card">
        <div className="system-switch">
          <Switch
            id="system-autostart"
            aria-describedby="system-autostart-help"
            checked={on}
            disabled={!autostart.supported || busy}
            onCheckedChange={onToggle}
          />
          <label htmlFor="system-autostart" className="system-switch-label">
            Launch at login
            <span className="system-switch-state">{on ? 'On' : 'Off'}</span>
          </label>
        </div>
        <p id="system-autostart-help" className="system-help">
          Starts the dashboard when you log in (launchd, macOS only).
        </p>
        {!autostart.supported ? (
          <p className="system-help" data-hint="unsupported">
            {autostart.reason}
          </p>
        ) : null}
        {autostart.supported && autostart.plist && !autostart.loaded ? (
          <p className="system-help" data-hint="not-loaded">
            The agent is installed but not loaded (for example after <code>burnex down</code>). Run{' '}
            <code>burnex up --install</code> or switch autostart on to load it.
          </p>
        ) : null}
        {autostart.supported && autostart.loaded && autostart.entryStable === false && engineMethod === 'managed' ? (
          <Alert variant="warning" className="system-note" data-hint="pinned-release">
            <AlertDescription>
              The agent points at a specific release (<code>{autostart.entry}</code>), not at <code>current</code>: an
              update would leave it on the old code. Switch autostart off and on again, or run{' '}
              <code>burnex up --install</code>, to pin it to <code>current</code>.
            </AlertDescription>
          </Alert>
        ) : null}
        {autostart.supported && autostart.loaded && !autostart.thisDaemon ? (
          <p className="system-help" data-hint="other-daemon">
            This dashboard was not started by the agent: the agent runs as PID <code>{autostart.pid ?? '?'}</code>.
          </p>
        ) : null}
      </Card>
    </Section>
  );
}

function describeCheck(update: SystemUpdate | undefined): { readonly text: string; readonly tone: 'ok' | 'warn' | 'info' } | undefined {
  if (update === undefined) return undefined;
  if (update.error !== undefined) return { text: update.error, tone: 'warn' };
  const check = update.check;
  if (check === undefined) return undefined;
  switch (check.status) {
    case 'available':
      if (check.latest !== undefined) return { text: `Update available: ${check.current} → ${check.latest}`, tone: 'info' };
      if (check.commits !== undefined) return { text: `Update available: ${check.commits} new commit${check.commits === 1 ? '' : 's'} upstream`, tone: 'info' };
      return { text: 'Update may be available: the install method checks on its own', tone: 'info' };
    case 'up-to-date':
      return { text: `Up to date (${check.version})`, tone: 'ok' };
    case 'blocked':
    case 'no-tags':
      return { text: check.hint === undefined ? check.reason : `${check.reason}. ${check.hint}`, tone: 'warn' };
    case 'unknown':
      return { text: `Could not check: ${check.reason}`, tone: 'warn' };
  }
}

/** Причина, по которой «Update» неактивна, либо `undefined`, если её можно нажать. */
export function updateDisabledReason(engine: SystemEngine, update: SystemUpdate | undefined): string | undefined {
  if (engine.error !== undefined) return engine.error;
  if (update === undefined) return 'Check for updates first';
  if (update.error !== undefined) return update.error;
  const check = update.check;
  if (check === undefined) return 'Check for updates first';
  switch (check.status) {
    case 'up-to-date':
      return `Already up to date (${check.version})`;
    case 'blocked':
    case 'no-tags':
      return check.reason;
    case 'available':
    case 'unknown':
      // `unknown` — решает человек: сеть могла моргнуть, а `burnex update` повторит проверку сам.
      return undefined;
  }
}

export interface ActionState {
  readonly kind: SystemActionKind;
  readonly phase: 'starting' | 'waiting' | 'finished' | 'timeout' | 'rejected';
  readonly error?: string;
  readonly log?: readonly string[];
  /** Для `finished`: процесс вышел, а демон остался прежним — перезапуска не было. */
  readonly exitCode?: number | null;
}

export interface UpdateCardProps {
  readonly engine: SystemEngine;
  readonly update: SystemUpdate | undefined;
  readonly checking: boolean;
  readonly action: ActionState | undefined;
  readonly onCheck: () => void;
  readonly onUpdate: () => void;
}

export function UpdateCard({ engine, update, checking, action, onCheck, onUpdate }: UpdateCardProps): JSX.Element {
  const summary = describeCheck(update);
  const disabledReason = updateDisabledReason(engine, update);
  const running = action !== undefined && (action.phase === 'starting' || action.phase === 'waiting');
  const updateButton = (
    <Button
      variant={disabledReason === undefined ? 'primary' : 'secondary'}
      size="sm"
      disabled={disabledReason !== undefined || running}
      onClick={onUpdate}
    >
      {running && action.kind === 'update' ? 'Updating…' : 'Update'}
    </Button>
  );
  return (
    <Section title="Updates">
      <Card className="system-card">
        {summary === undefined ? null : (
          <p className={`system-check system-check--${summary.tone}`} data-check={update?.check?.status ?? 'error'}>
            {summary.text}
            {update === undefined ? null : (
              <span className="dim">
                {' '}
                · checked <RelativeTime value={update.checkedAt} />
                {update.held ? ' (remembered by the daemon; Check for updates asks again)' : ''}
              </span>
            )}
          </p>
        )}
        <div className="system-buttons">
          <Button variant="secondary" size="sm" disabled={checking || running || engine.error !== undefined} onClick={onCheck}>
            {checking ? 'Checking…' : 'Check for updates'}
          </Button>
          {disabledReason === undefined ? updateButton : <Tooltip content={disabledReason}>{updateButton}</Tooltip>}
        </div>
        {/* Исход проверки сам называет причину в строке выше; здесь — то, что иначе осталось бы без слов. */}
        {disabledReason !== undefined && (summary === undefined || engine.error !== undefined) ? (
          <p className="system-help" data-reason="update-disabled">
            Update is unavailable: {disabledReason}
          </p>
        ) : null}
        <p className="system-help">Updating restarts the dashboard: this page goes away for a few seconds and reconnects on its own.</p>
      </Card>
    </Section>
  );
}

function ActionLog({ log }: { readonly log: readonly string[] | undefined }): JSX.Element | null {
  if (log === undefined || log.length === 0) return null;
  return <pre className="system-log">{log.join('\n')}</pre>;
}

/** Ход действия с экрана: ожидание нового pid, отказ и таймаут с журналом. */
export function ActionStatus({ action }: { readonly action: ActionState }): JSX.Element {
  if (action.phase === 'starting' || action.phase === 'waiting') {
    return (
      <Alert role="status" className="system-note" data-action={action.phase}>
        <AlertTitle>{action.kind === 'update' ? 'Updating' : 'Switching autostart'}…</AlertTitle>
        <AlertDescription>Waiting for the daemon to come back with a new PID (up to {RESTART_WAIT_MS / 1000} s).</AlertDescription>
      </Alert>
    );
  }
  if (action.phase === 'finished') {
    const ok = action.exitCode === 0;
    return (
      <Alert variant={ok ? 'default' : 'destructive'} className="system-note" data-action="finished">
        <AlertTitle>
          {ok
            ? 'The command finished without restarting the daemon'
            : `The command failed (${action.exitCode === null || action.exitCode === undefined ? 'killed or not started' : `exit code ${action.exitCode}`})`}
        </AlertTitle>
        <AlertDescription>
          {ok ? (
            'Nothing was changed that needs a restart — see the log below.'
          ) : (
            <>
              The daemon was not restarted. Run it in a terminal: <code>{TERMINAL_COMMAND[action.kind]}</code>
            </>
          )}
        </AlertDescription>
        <ActionLog log={action.log} />
      </Alert>
    );
  }
  if (action.phase === 'rejected') {
    return (
      <Alert variant="destructive" className="system-note" data-action="rejected">
        <AlertTitle>The daemon refused the action</AlertTitle>
        <AlertDescription>{action.error}</AlertDescription>
      </Alert>
    );
  }
  return (
    <Alert variant="destructive" className="system-note" data-action="timeout">
      <AlertTitle>The daemon did not come back in {RESTART_WAIT_MS / 1000} s</AlertTitle>
      <AlertDescription>
        Run it in a terminal: <code>{TERMINAL_COMMAND[action.kind]}</code>
        {action.kind === 'autostart' ? (
          <>
            {' '}
            (to switch off: <code>burnex down --uninstall && burnex up</code>)
          </>
        ) : null}
      </AlertDescription>
      <ActionLog log={action.log} />
    </Alert>
  );
}

function ProbeCell({ probe }: { readonly probe: SystemProbe }): JSX.Element {
  if (probe.status === 'not-probed') return <span className="dim">not probed</span>;
  if (probe.status === 'ok') return <StatusBadge kind="success" size="sm" label={`${probe.modelCount ?? 0} models`} />;
  if (probe.status === 'unsupported') return <span className="dim">cannot list models</span>;
  return (
    <>
      <StatusBadge kind="failed" size="sm" label={probe.status.replace('_', ' ')} />
      {probe.message === undefined ? null : <div className="system-message">{probe.message}</div>}
    </>
  );
}

function RefusalLine({ refusal }: { readonly refusal: SystemRefusal }): JSX.Element {
  return (
    <div className="system-refusal" data-refusal={refusal.class}>
      <div className="system-refusal-head">
        <StatusBadge kind="failed" size="sm" label={refusal.class === 'unauthenticated' ? 'Unauthenticated' : 'Rate limit'} />
        <RelativeTime value={refusal.at} />
      </div>
      <div className="system-message">{refusal.message}</div>
      <div className="system-refusal-where">
        {refusal.project} · run <span className="mono">{refusal.run}</span> · {refusal.job}/{refusal.step}
        {refusal.statusCode === undefined ? '' : ` · HTTP ${refusal.statusCode}`}
      </div>
    </div>
  );
}

function BackendRow({ backend }: { readonly backend: SystemBackend }): JSX.Element {
  return (
    <TableRow>
      <TableCell>
        <div className="system-backend">
          <span className="mono">{backend.id}</span>
          {backend.enabled ? null : <Badge variant="outline">disabled</Badge>}
          {backend.adapter ? null : <Badge variant="outline">no adapter</Badge>}
        </div>
      </TableCell>
      <TableCell data-label="Command">
        <div className="system-command">
          <span className="mono">{backend.command}</span>
          {backend.commandState.status === 'found' ? (
            <StatusBadge kind="success" size="sm" plain label="found" />
          ) : (
            // Нет CLI у неподключённого бэкенда — сведение, а не беда: красным только тот, кого движок позовёт.
            <StatusBadge kind={backend.enabled && backend.adapter ? 'failed' : 'unknown'} size="sm" plain label="missing" />
          )}
        </div>
        {backend.commandState.status === 'found' ? (
          <div className="system-command-path">
            <Truncate text={backend.commandState.path} mono />
          </div>
        ) : null}
      </TableCell>
      <TableCell data-label="Models">
        <ProbeCell probe={backend.probe} />
      </TableCell>
      <TableCell data-label="Last refusal">
        {backend.refusals.length === 0 ? (
          <span className="dim">—</span>
        ) : (
          backend.refusals.map((refusal) => <RefusalLine key={refusal.class} refusal={refusal} />)
        )}
      </TableCell>
    </TableRow>
  );
}

export interface BackendsSectionProps {
  readonly overview: SystemOverview;
  readonly probing: boolean;
  readonly onProbe: () => void;
}

export function BackendsSection({ overview, probing, onProbe }: BackendsSectionProps): JSX.Element {
  return (
    <Section
      title="Backends"
      count={overview.backends.length}
      description="Agent CLIs the engine can call. Checking lists each backend's models with one short process."
      actions={
        <Button variant="secondary" size="sm" disabled={probing} onClick={onProbe}>
          <Icon name="refresh-cw" size={14} />
          {probing ? 'Checking…' : 'Check models'}
        </Button>
      }
    >
      <details className="system-learn-more">
        <summary>Why authentication is not checked</summary>
        <p>{AUTH_NOTE}</p>
      </details>
      {overview.backendsError === undefined ? null : (
        <Alert variant="destructive">
          <AlertTitle>Backends cannot be read</AlertTitle>
          <AlertDescription>{overview.backendsError}</AlertDescription>
        </Alert>
      )}
      {overview.backends.length === 0 ? null : (
        <Table sticky stack className="system-table">
          <TableHeader>
            <TableRow>
              <TableHead>Backend</TableHead>
              <TableHead>Command</TableHead>
              <TableHead>Models</TableHead>
              <TableHead>Last refusal</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {overview.backends.map((backend) => (
              <BackendRow key={backend.id} backend={backend} />
            ))}
          </TableBody>
        </Table>
      )}
      {overview.unattributedRefusals.length === 0 ? null : (
        <div className="system-unattributed" data-section="unattributed">
          <h3>Refusals without a backend</h3>
          <p className="system-help">
            The run usage summary names no attempt for these steps, so the refusal is not blamed on any backend.
          </p>
          {overview.unattributedRefusals.map((refusal) => (
            <RefusalLine key={refusal.class} refusal={refusal} />
          ))}
        </div>
      )}
    </Section>
  );
}

export function UnpricedSection({ unpriced }: { readonly unpriced: SystemOverview['unpriced'] }): JSX.Element {
  return (
    <Section
      title="Models without a price"
      count={unpriced.models.length}
      description={
        <>
          The budget cannot see these calls in money: the backend reports no cost and the price catalog does not know the
          model.{unpriced.asOf === undefined ? ' The price catalog could not be read.' : ` Price catalog as of ${unpriced.asOf}.`}
        </>
      }
    >
      {unpriced.models.length === 0 ? (
        <p className="system-ok">
          <Icon name="circle-check" size={14} />
          Every model named in the configuration has a price.
        </p>
      ) : (
        <Table sticky stack className="system-table">
          <TableHeader>
            <TableRow>
              <TableHead>Model</TableHead>
              <TableHead>Backend</TableHead>
              <TableHead>Configured at</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {unpriced.models.map((row) => (
              <TableRow key={`${row.backend}:${row.path ?? ''}`}>
                <TableCell>{row.model === null ? <span className="dim">CLI default model</span> : <span className="mono">{row.model}</span>}</TableCell>
                <TableCell data-label="Backend" className="mono">
                  {row.backend}
                </TableCell>
                <TableCell data-label="Configured at" className="mono small">
                  {row.path ?? <span className="dim">—</span>}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </Section>
  );
}

export interface SystemPanelsProps {
  readonly overview: SystemOverview;
  readonly update: SystemUpdate | undefined;
  readonly checking: boolean;
  readonly probing: boolean;
  readonly action: ActionState | undefined;
  readonly onCheck: () => void;
  readonly onUpdate: () => void;
  readonly onToggleAutostart: (enabled: boolean) => void;
  readonly onProbe: () => void;
}

/** Разметка по готовым ответам — отдельно от загрузки, чтобы проверяться статическим рендером. */
export function SystemPanels(props: SystemPanelsProps): JSX.Element {
  const { overview, action } = props;
  const running = action !== undefined && (action.phase === 'starting' || action.phase === 'waiting');
  return (
    <>
      {action === undefined ? null : <ActionStatus action={action} />}
      <VitalsStrip vitals={systemVitals(overview, props.update)} />
      <div className="system-grid">
        <EngineCard engine={overview.engine} />
        <DaemonCard daemon={overview.daemon} />
        <AutostartCard
          autostart={overview.autostart}
          engineMethod={overview.engine.method}
          busy={running}
          onToggle={props.onToggleAutostart}
        />
        <UpdateCard
          engine={overview.engine}
          update={props.update}
          checking={props.checking}
          action={action}
          onCheck={props.onCheck}
          onUpdate={props.onUpdate}
        />
      </div>
      <BackendsSection overview={overview} probing={props.probing} onProbe={props.onProbe} />
      <UnpricedSection unpriced={overview.unpriced} />
    </>
  );
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

export function System(): JSX.Element {
  const [overview, setOverview] = useState<SystemOverview | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [update, setUpdate] = useState<SystemUpdate | undefined>(undefined);
  const [checking, setChecking] = useState(false);
  const [probing, setProbing] = useState(false);
  const [action, setAction] = useState<ActionState | undefined>(undefined);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const load = useCallback((): void => {
    fetchSystem()
      .then((data) => {
        setOverview(data);
        setError(undefined);
      })
      .catch((failure: Error) => setError(failure.message));
  }, []);

  useEffect(load, [load]);

  const check = useCallback((): void => {
    setChecking(true);
    // Кнопка спрашивает заново: удержанное демоном — для автоматического чтения, не для явного клика.
    fetchSystemUpdate(true)
      .then((next) => {
        setUpdate(next);
        if (next.check?.status === 'up-to-date') toast({ title: 'Already up to date', variant: 'success' });
      })
      .catch((failure: Error) => setUpdate({ checkedAt: new Date().toISOString(), held: false, error: failure.message }))
      .finally(() => setChecking(false));
  }, []);

  const probe = useCallback((): void => {
    setProbing(true);
    fetchModels(true)
      .catch((failure: Error) => toast({ title: 'Could not check the models', description: failure.message, variant: 'error' }))
      .finally(() => {
        setProbing(false);
        load();
      });
  }, [load]);

  /**
   * Действие перезапускает демон: ответ `202` — только порождение процесса.
   * Вернувшимся демон считается, когда `GET /api/system` отвечает другим pid;
   * ошибки запросов в это окно — норма, пока порт пуст. Если прежний демон
   * отвечает, а его процесс обслуживания уже вышел, перезапуска не будет
   * («обновлять нечего», отказ, сбой) — ждать до таймаута незачем.
   */
  const perform = useCallback(
    async (kind: SystemActionKind, start: () => Promise<unknown>): Promise<void> => {
      const before = overview?.daemon.pid;
      setAction({ kind, phase: 'starting' });
      try {
        await start();
      } catch (failure) {
        setAction({ kind, phase: 'rejected', error: (failure as Error).message });
        return;
      }
      setAction({ kind, phase: 'waiting' });

      const deadline = Date.now() + RESTART_WAIT_MS;
      while (Date.now() < deadline) {
        await sleep(POLL_MS);
        if (!alive.current) return;
        try {
          const next = await fetchSystem();
          if (next.daemon.pid !== before) {
            setOverview(next);
            setUpdate(undefined);
            setAction(undefined);
            toast({
              title: kind === 'update' ? 'Dashboard updated' : autostartOn(next.autostart) ? 'Autostart is on' : 'Autostart is off',
              description: kind === 'update' && next.engine.version !== undefined ? `Now running ${next.engine.version}.` : undefined,
              variant: 'success',
            });
            return;
          }
          const journal = await fetchSystemLog(kind);
          if (journal.run !== undefined && !journal.run.running) {
            if (!alive.current) return;
            setOverview(next);
            setUpdate(undefined);
            setAction({ kind, phase: 'finished', exitCode: journal.run.exitCode ?? null, log: journal.lines });
            return;
          }
        } catch {
          // Демон ещё не вернулся.
        }
      }

      let log: readonly string[] = [];
      try {
        log = (await fetchSystemLog(kind)).lines;
      } catch {
        // Журнал недоступен — команда для терминала всё равно показана.
      }
      if (alive.current) setAction({ kind, phase: 'timeout', log });
    },
    [overview?.daemon.pid],
  );

  return (
    <Page>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
      {overview !== undefined ? (
        <SystemPanels
          overview={overview}
          update={update}
          checking={checking}
          probing={probing}
          action={action}
          onCheck={check}
          onUpdate={() => void perform('update', startSystemUpdate)}
          onToggleAutostart={(enabled) => void perform('autostart', () => setSystemAutostart(enabled))}
          onProbe={probe}
        />
      ) : error !== undefined ? (
        <ErrorState title="Couldn't load the system state" description={error} onRetry={load} />
      ) : (
        <LoadingState variant="cards" rows={4} label="Loading system state…" />
      )}
    </Page>
  );
}
