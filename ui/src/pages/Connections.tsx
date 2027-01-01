import { useCallback, useEffect, useState, type FormEvent, type JSX } from 'react';

import {
  checkConnection,
  createConnection,
  fetchConnections,
  removeConnection,
  type ConnectionOffer,
  type ConnectionsOverview,
  type ConnectionToken,
  type ConnectionView,
} from '../api';
import { Alert, AlertDescription, AlertTitle, Badge, Button, EmptyState, Input, PageHeader } from '@burnex/ui';
import './connections.css';

/**
 * Экран «Connections»: подключения к внешним сервисам, которыми пользуются
 * пакеты. Пакет называет сервис и адреса, пользователь их одобряет и даёт
 * токен. Токен уходит ядру один раз, ядро кладёт его в хранилище системы и
 * обратно не отдаёт: поля для него в ответе нет.
 */

const PAGE_TITLE = 'Connections';
const PAGE_DESCRIPTION =
  'Access to external services for packages. A package names the hosts, you approve them and give a token. Tokens are stored in the system keychain and never shown.';

export function tokenTitle(token: ConnectionToken): string {
  if (token.kind === 'keychain') return `system keychain · ${token.service}`;
  if (token.kind === 'env') return `environment variable ${token.variable}`;
  return 'no token';
}

/** Итог проверки связи по строке подключения: `undefined` — проверка не запускалась. */
export type CheckResults = Readonly<Record<string, { readonly ok: boolean; readonly error?: string } | undefined>>;

export function ConnectionsTable({
  connections,
  checks,
  busy,
  onCheck,
  onRemove,
}: {
  readonly connections: readonly ConnectionView[];
  readonly checks: CheckResults;
  readonly busy: boolean;
  readonly onCheck: (name: string) => void;
  readonly onRemove: (name: string) => void;
}): JSX.Element {
  if (connections.length === 0) {
    return <EmptyState title="No connections" description="Create one for a package below." />;
  }
  return (
    <table className="connections-table">
      <thead>
        <tr>
          <th>Name</th>
          <th>Approved hosts</th>
          <th>Token</th>
          <th>Packages</th>
          <th>Check</th>
          <th />
        </tr>
      </thead>
      <tbody>
        {connections.map((connection) => {
          const check = checks[connection.name];
          return (
            <tr key={connection.name}>
              <td className="mono">{connection.name}</td>
              <td className="mono">{connection.hosts.join(', ')}</td>
              <td>{tokenTitle(connection.token)}</td>
              <td className="mono">{connection.packages.length === 0 ? <span className="dim">—</span> : connection.packages.join(', ')}</td>
              <td>
                {check === undefined ? (
                  <span className="dim">—</span>
                ) : check.ok ? (
                  <Badge variant="success">works</Badge>
                ) : (
                  <>
                    <Badge variant="destructive">failed</Badge> <span className="small">{check.error}</span>
                  </>
                )}
              </td>
              <td>
                <div className="connections-actions">
                  {connection.check ? (
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => onCheck(connection.name)}>
                      Check
                    </Button>
                  ) : null}
                  <Button variant="outline" size="sm" disabled={busy} onClick={() => onRemove(connection.name)}>
                    Remove
                  </Button>
                </div>
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

/** Пакет просит подключение: адреса перед глазами, согласие и токен — одним действием. */
export function ConnectionOfferCard({
  offer,
  busy,
  onConnect,
}: {
  readonly offer: ConnectionOffer;
  readonly busy: boolean;
  readonly onConnect: (offer: ConnectionOffer, token: string) => void;
}): JSX.Element {
  const [token, setToken] = useState('');
  const submit = (event: FormEvent): void => {
    event.preventDefault();
    onConnect(offer, token);
    setToken('');
  };
  return (
    <form className="connections-offer" onSubmit={submit}>
      <p>
        Package <span className="mono">{offer.package}</span> works with <span className="mono">{offer.service}</span> and asks
        for access to:
      </p>
      <ul className="connections-hosts mono">
        {offer.hosts.map((host) => (
          <li key={host}>{host}</li>
        ))}
      </ul>
      <div className="connections-form">
        <Input
          type="password"
          autoComplete="off"
          placeholder="Token"
          aria-label={`Token for ${offer.service}`}
          value={token}
          onChange={(event) => setToken(event.target.value)}
        />
        <Button type="submit" size="sm" disabled={busy || token.trim() === ''}>
          Approve hosts and connect
        </Button>
      </div>
      <p className="dim small connections-note">
        Requests of this connection go only to these hosts.{offer.check ? ' The token is checked against the service before it is saved.' : ''}
      </p>
    </form>
  );
}

export function Connections(): JSX.Element {
  const [overview, setOverview] = useState<ConnectionsOverview | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [checks, setChecks] = useState<CheckResults>({});

  const load = useCallback(async (): Promise<void> => {
    setOverview(await fetchConnections());
  }, []);

  /** Одно действие за раз: пока оно идёт, кнопки выключены; после — список перечитан. */
  const act = useCallback(
    (action: () => Promise<void>): void => {
      setBusy(true);
      setError(undefined);
      action()
        .then(load)
        .catch((failure: Error) => setError(failure.message))
        .finally(() => setBusy(false));
    },
    [load],
  );

  useEffect(() => act(async () => undefined), [act]);

  const connected = new Set(overview?.connections.map((connection) => connection.name));
  const offers = overview?.available.filter((offer) => !connected.has(offer.service)) ?? [];

  return (
    <>
      <PageHeader title={PAGE_TITLE} description={PAGE_DESCRIPTION} />
      {error !== undefined ? (
        <Alert variant="destructive">
          <AlertTitle>Connections</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      {overview === undefined ? (
        error === undefined ? <EmptyState title="Loading…" /> : null
      ) : (
        <>
          <ConnectionsTable
            connections={overview.connections}
            checks={checks}
            busy={busy}
            onCheck={(name) =>
              act(async () => {
                const result = await checkConnection(name);
                setChecks((previous) => ({ ...previous, [name]: result }));
              })
            }
            onRemove={(name) => act(() => removeConnection(name))}
          />
          {offers.length === 0 ? null : (
            <>
              <h2 className="connections-subhead">Packages that ask for a connection</h2>
              {offers.map((offer) => (
                <ConnectionOfferCard
                  key={offer.package}
                  offer={offer}
                  busy={busy}
                  onConnect={(chosen, token) => act(() => createConnection(chosen, token))}
                />
              ))}
            </>
          )}
        </>
      )}
    </>
  );
}
