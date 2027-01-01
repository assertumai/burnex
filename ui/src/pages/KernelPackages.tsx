import { useCallback, useEffect, useState, type FormEvent, type JSX } from 'react';

import {
  enableKernelPackage,
  fetchKernelPackages,
  installKernelPackage,
  removeKernelPackage,
  type KernelPackage,
  type KernelPermissions,
} from '../api';
import { Alert, AlertDescription, AlertTitle, Badge, Button, Input, type BadgeVariant } from '@burnex/ui';

/**
 * Пакеты ядра на Rust на экране «Packages»: установка одной кнопкой, согласие
 * на права, удаление. Установка код не запускает; пакет с кодом включается
 * только после того, как пользователь увидел его права и согласился.
 * Без переднего сервера (`burnex serve`) раздела нет: ядро не отвечает.
 */

const STATE_VARIANT: Readonly<Record<KernelPackage['status']['state'], BadgeVariant>> = {
  active: 'success',
  disabled: 'secondary',
  'needs-consent': 'outline',
  blocked: 'destructive',
};

export function permissionsText(permissions: KernelPermissions): string {
  const parts = [
    ...(permissions.connections?.length ? [`network through connections: ${permissions.connections.join(', ')}`] : []),
    ...(permissions.packages?.length ? [`calls to packages: ${permissions.packages.join(', ')}`] : []),
    ...(permissions.events?.length ? [`events: ${permissions.events.join(', ')}`] : []),
    ...(permissions.files ?? []).map(({ path, mode }) => `${mode === 'write' ? 'reads and writes' : 'reads'} files in ${path}`),
    ...(permissions.secrets?.length ? [`secret values: ${permissions.secrets.join(', ')}`] : []),
    ...(permissions.programs?.length ? [`programs outside the sandbox with your rights: ${permissions.programs.join(', ')}`] : []),
  ];
  return parts.length === 0 ? 'nothing: no network, no files, no other packages' : parts.join('; ');
}

/** Пакет ждёт согласия на код вне песочницы: одной кнопки прав ему мало. */
function untrusted(pack: KernelPackage): boolean {
  return pack.native.length > 0;
}

export function nativeText(native: readonly string[]): string {
  return `runs outside the sandbox with your rights: ${native.join(', ')}`;
}

export function KernelPackagesTable({
  packages,
  busy,
  onEnable,
  onRemove,
}: {
  readonly packages: readonly KernelPackage[];
  readonly busy: boolean;
  readonly onEnable: (pack: KernelPackage) => void;
  readonly onRemove: (pack: KernelPackage) => void;
}): JSX.Element {
  const [trusted, setTrusted] = useState<ReadonlySet<string>>(new Set());
  // Отметка относится к показанному запросу: пакет сменился — доверие спрашивается заново.
  const trust = (digest: string, agreed: boolean): void =>
    setTrusted((current) => new Set(agreed ? [...current, digest] : [...current].filter((other) => other !== digest)));
  return (
    <table className="connections-table">
      <thead>
        <tr>
          <th>Package</th>
          <th>Version</th>
          <th>Status</th>
          <th>Asks for</th>
          <th />
        </tr>
      </thead>
      <tbody>
        {packages.map((pack) => {
          const waits = pack.status.state === 'disabled' || pack.status.state === 'needs-consent';
          return (
            <tr key={pack.name}>
              <td>
                <span className="mono">{pack.name}</span>
                <span className="dim small"> · {pack.description}</span>
              </td>
              <td className="mono">{pack.version}</td>
              <td>
                <Badge variant={STATE_VARIANT[pack.status.state]}>{pack.status.state}</Badge>
                {pack.status.reason === undefined ? null : <span className="small"> {pack.status.reason}</span>}
              </td>
              <td className="small">
                {pack.code ? (
                  `${permissionsText(pack.permissions)}; up to ${Math.ceil(pack.limits.call_ms / 1000)} s and ${pack.limits.memory_mb} MB per call`
                ) : untrusted(pack) ? null : (
                  <span className="dim">no code</span>
                )}
                {untrusted(pack) ? <div>{nativeText(pack.native)}</div> : null}
                {untrusted(pack) && waits ? (
                  <label>
                    <input
                      type="checkbox"
                      checked={trusted.has(pack.digest)}
                      onChange={(event) => trust(pack.digest, event.target.checked)}
                    />{' '}
                    I trust this code
                  </label>
                ) : null}
              </td>
              <td>
                <div className="connections-actions">
                  {waits ? (
                    <Button size="sm" disabled={busy || (untrusted(pack) && !trusted.has(pack.digest))} onClick={() => onEnable(pack)}>
                      {pack.code || untrusted(pack) ? 'Allow and enable' : 'Enable'}
                    </Button>
                  ) : null}
                  {pack.scope === 'home' || pack.scope === 'added' ? (
                    <Button variant="outline" size="sm" disabled={busy} onClick={() => onRemove(pack)}>
                      Remove
                    </Button>
                  ) : null}
                </div>
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

export function KernelPackages(): JSX.Element | null {
  const [packages, setPackages] = useState<readonly KernelPackage[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [source, setSource] = useState('');
  const [sha256, setSha256] = useState('');

  const act = useCallback((action: () => Promise<void>): void => {
    setBusy(true);
    setError(undefined);
    // Список обновляется и после отказа: пакет мог смениться, пока страница была открыта.
    action()
      .catch((failure: Error) => setError(failure.message))
      .then(async () => setPackages(await fetchKernelPackages()))
      .catch((failure: Error) => setError(failure.message))
      .finally(() => setBusy(false));
  }, []);

  // Ядро не отвечает — раздела нет: экран остаётся прежним списком пакетов движка.
  useEffect(() => {
    fetchKernelPackages().then(setPackages, () => setPackages(undefined));
  }, []);

  if (packages === undefined) return null;

  const install = (event: FormEvent): void => {
    event.preventDefault();
    act(async () => {
      await installKernelPackage(source.trim(), sha256.trim() === '' ? undefined : sha256.trim());
      setSource('');
      setSha256('');
    });
  };

  return (
    <section>
      <h2 className="connections-subhead">Kernel packages</h2>
      {error === undefined ? null : (
        <Alert variant="destructive">
          <AlertTitle>Packages</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      <KernelPackagesTable
        packages={packages}
        busy={busy}
        // Нажатие и есть согласие на права из той же строки; код вне песочницы пользователь
        // подтвердил отметкой, без неё кнопка недоступна.
        onEnable={(pack) => act(() => enableKernelPackage(pack, untrusted(pack)))}
        onRemove={(pack) => act(() => removeKernelPackage(pack.name))}
      />
      <form className="connections-form" onSubmit={install}>
        <Input
          placeholder="Folder, git repository or .tar.gz archive"
          aria-label="Package source"
          value={source}
          onChange={(event) => setSource(event.target.value)}
        />
        <Input placeholder="SHA-256 of the archive" aria-label="Archive SHA-256" value={sha256} onChange={(event) => setSha256(event.target.value)} />
        <Button type="submit" size="sm" disabled={busy || source.trim() === ''}>
          Install
        </Button>
      </form>
      <p className="dim small connections-note">
        Installing does not run package code. A package with code starts only after you allow what it asks for.
      </p>
    </section>
  );
}
