import { useState, type JSX } from 'react';

import { Button, ConfirmDialog, Icon, Tooltip, toast } from '@burnex/ui';
import { cancelRun } from '../api';

/** Исход отмены как данные: отказ демона — заметка с его фразой, а не исключение. */
export async function requestCancel(
  address: string,
  cancel: typeof cancelRun = cancelRun,
): Promise<{ readonly failed: boolean; readonly text: string }> {
  try {
    const accepted = await cancel(address);
    // `pending` — сигнал принят, шаги ещё останавливаются: исход принесёт снимок.
    return accepted.result === 'pending'
      ? { failed: false, text: 'Stopping the run… Steps and services are shutting down.' }
      : { failed: false, text: 'Run canceled. You can resume it later.' };
  } catch (cause) {
    return { failed: true, text: cause instanceof Error ? cause.message : String(cause) };
  }
}

/** Вопрос перед отменой: что остановится и что отмена обратима возобновлением. */
export const CANCEL_RUN_QUESTION = 'Cancel this run?';
export const CANCEL_RUN_CONSEQUENCE = 'Running steps and services are stopped. You can resume it later.';

/**
 * Отмена живого прогона — тихое действие шапки: главным оно не бывает (у
 * ждущего прогона главное — решение, у идущего главного нет). Спрашивает
 * окном подтверждения; исход — всплывающим сообщением (отказ — с фразой
 * демона), а состояние «canceled» с возобновлением приносит следующий снимок потока.
 */
export function CancelRunButton({
  address,
  compact = false,
  shortId,
}: {
  readonly address: string;
  /** Строка списка: одна иконка с подсказкой вместо подписи. */
  readonly compact?: boolean;
  /** Короткий идентификатор — имя прогона в подписи иконки. */
  readonly shortId?: string;
}): JSX.Element {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);

  return (
    <>
      {compact ? (
        <Tooltip content="Cancel run">
          <Button
            variant="ghost"
            size="sm"
            className="runs-cancel"
            aria-label={shortId === undefined ? 'Cancel run' : `Cancel run ${shortId}`}
            disabled={busy}
            aria-busy={busy}
            onClick={() => setAsking(true)}
          >
            <Icon name="circle-x" size={15} />
          </Button>
        </Tooltip>
      ) : (
        <Button size="sm" variant="ghost" className="run-cancel" disabled={busy} aria-busy={busy} onClick={() => setAsking(true)}>
          <Icon name="circle-x" />
          {busy ? 'Canceling…' : 'Cancel run'}
        </Button>
      )}
      <CancelRunDialog address={address} open={asking} onOpenChange={setAsking} onBusyChange={setBusy} />
    </>
  );
}

/**
 * Окно подтверждения отмены — общее для кнопки шапки, строки списка и палитры
 * команд. Пока запрос идёт, окно не закрывается; исход — всплывающим сообщением.
 */
export function CancelRunDialog({
  address,
  open,
  onOpenChange,
  onBusyChange,
}: {
  readonly address: string;
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly onBusyChange?: (busy: boolean) => void;
}): JSX.Element {
  const [busy, setBusy] = useState(false);
  const pending = (value: boolean): void => {
    setBusy(value);
    onBusyChange?.(value);
  };

  const confirm = (): void => {
    pending(true);
    void requestCancel(address).then((result) => {
      pending(false);
      onOpenChange(false);
      toast(
        result.failed
          ? { id: 'run-cancel', title: 'Could not cancel the run', description: result.text, variant: 'error', duration: 10_000 }
          : { id: 'run-cancel', title: result.text, variant: 'success' },
      );
    });
  };

  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      variant="danger"
      busy={busy}
      title={CANCEL_RUN_QUESTION}
      description={CANCEL_RUN_CONSEQUENCE}
      cancelLabel="Keep running"
      confirmLabel={busy ? 'Canceling…' : 'Cancel run'}
      onConfirm={confirm}
    />
  );
}
