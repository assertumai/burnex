import { useState, type JSX } from 'react';

import type { ConfigProblem } from '../../../src/parts/ui/configProblemShape.ts';
import { Button, Icon } from '@burnex/ui';
import './configNotice.css';

/**
 * Одно спокойное уведомление каркаса о беде конфигурации (`ui-dashboard`):
 * заголовок по-английски, файл и место, текст движка — под «Details», и
 * «Recheck», который спрашивает демона заново. Экраны, которым без
 * конфигурации нечего показать, ограничиваются одним пустым состоянием и
 * причину не повторяют.
 */

/** Что не так с файлом — одной фразой по виду отказа, без слов движка. */
export function configProblemSummary(problem: ConfigProblem): string {
  if (problem.kind === 'syntax') return 'The file is not valid YAML, so burnex ignores it until it is fixed.';
  if (problem.kind === 'schema') return 'A setting in the file is not valid, so burnex ignores the file until it is fixed.';
  return 'burnex could not apply it and ignores it until it is fixed.';
}

/** Файл и место: `путь:строка:колонка`, как в выводе CLI. */
export function configProblemPlace(problem: ConfigProblem): string | undefined {
  if (problem.file === undefined) return undefined;
  return problem.at === undefined ? problem.file : `${problem.file}:${problem.at}`;
}

export function ConfigNotice({
  problem,
  onRecheck,
}: {
  readonly problem: ConfigProblem;
  readonly onRecheck: () => Promise<void>;
}): JSX.Element {
  const [busy, setBusy] = useState(false);
  const place = configProblemPlace(problem);

  const recheck = (): void => {
    setBusy(true);
    void onRecheck().finally(() => setBusy(false));
  };

  return (
    <section className="config-notice" role="alert" aria-labelledby="config-notice-title">
      <Icon name="triangle-alert" size={18} className="config-notice-icon" />
      <div className="config-notice-body">
        <h2 id="config-notice-title" className="config-notice-title">
          Your burnex config has a problem
        </h2>
        <p className="config-notice-text">{configProblemSummary(problem)}</p>
        {place === undefined ? null : <p className="config-notice-place mono">{place}</p>}
        <details className="config-notice-details">
          <summary>Details</summary>
          <pre>{problem.hint === undefined ? problem.message : `${problem.message}\n${problem.hint}`}</pre>
        </details>
      </div>
      <Button size="sm" variant="secondary" className="config-notice-action" disabled={busy} aria-busy={busy} onClick={recheck}>
        <Icon name="refresh-cw" size={14} />
        {busy ? 'Checking…' : 'Recheck'}
      </Button>
    </section>
  );
}
