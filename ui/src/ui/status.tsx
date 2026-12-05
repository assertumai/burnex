import type { HTMLAttributes, JSX, ReactNode } from 'react';

import { cn } from './utils';
import './status.css';

/**
 * Язык состояний витрины — один на прогон, работу, шаг и пункт очереди
 * (`ui-components`): каждое состояние несёт значок своей формы, слово и цвет
 * разом, и ни одно из трёх не обязано работать в одиночку. Цвет не различит
 * дальтоник и чёрно-белая печать, значок без слова не прочтёт новичок, слово
 * без значка не найти взглядом в длинной таблице.
 *
 * Янтарный занят одним смыслом — `waiting`, «нужен человек»; идущая работа
 * синяя. Движется только `running`, и у того, кто просил движение убрать
 * (`prefers-reduced-motion`), стоит на месте.
 *
 * Значки нарисованы здесь, а не взяты из набора `Icon`: завершённые и
 * требующие внимания состояния залиты, не начатые — контуром, и список
 * читается даже в оттенках серого.
 */

export type StatusKind =
  | 'running'
  | 'waiting'
  | 'success'
  | 'failed'
  | 'canceled'
  | 'skipped'
  | 'queued'
  | 'blocked'
  | 'unknown';

export const STATUS_KINDS: readonly StatusKind[] = [
  'running',
  'waiting',
  'success',
  'failed',
  'canceled',
  'skipped',
  'queued',
  'blocked',
  'unknown',
];

/** Слово состояния — закрытый словарь, один на всю витрину: синонимы между экранами не плодятся. */
export const STATUS_LABEL: Readonly<Record<StatusKind, string>> = {
  running: 'Running',
  waiting: 'Needs input',
  success: 'Succeeded',
  failed: 'Failed',
  canceled: 'Canceled',
  skipped: 'Skipped',
  queued: 'Queued',
  blocked: 'Blocked',
  unknown: 'Unknown',
};

/**
 * Состояние по статусу журнала, прогона или пункта очереди. Незнакомое слово
 * даёт `unknown`, а не чужой цвет: выдать неизвестный статус за успех или
 * отказ значило бы соврать.
 */
export function statusKind(status: string | undefined): StatusKind {
  switch (status) {
    case 'running':
    case 'in_progress':
      return 'running';
    case 'waiting':
    case 'awaiting':
    case 'needs_input':
      return 'waiting';
    case 'success':
    case 'done':
    case 'accepted':
      return 'success';
    case 'failed':
    case 'budget_exceeded':
    case 'rejected':
      return 'failed';
    case 'canceled':
    case 'cancelled':
    case 'interrupted':
    case 'abandoned':
      return 'canceled';
    case 'skipped':
    case 'all_skipped':
      return 'skipped';
    case 'pending':
    case 'queued':
      return 'queued';
    case 'blocked':
      return 'blocked';
    default:
      return 'unknown';
  }
}

/** Статусы, у которых слово точнее общего слова своего состояния. */
const STATUS_WORD: Readonly<Record<string, string>> = {
  budget_exceeded: 'Budget exceeded',
  interrupted: 'Interrupted',
  all_skipped: 'Nothing ran',
  abandoned: 'Interrupted',
  rejected: 'Rejected',
  accepted: 'Accepted',
  in_progress: 'In progress',
  done: 'Done',
};

/** Слово для статуса: уточнённое, где оно есть, иначе общее слово состояния. */
export function statusLabel(status: string | undefined): string {
  if (status !== undefined && Object.hasOwn(STATUS_WORD, status)) return STATUS_WORD[status]!;
  const kind = statusKind(status);
  // Неизвестный статус называется своим словом из журнала, а не безликим «Unknown».
  return kind === 'unknown' && status !== undefined && status !== '' ? status : STATUS_LABEL[kind];
}

/** Узлы значка в квадрате 16×16. Заливка и обводка — `currentColor`; «вырез» — цветом подложки бейджа. */
function glyph(kind: StatusKind): ReactNode {
  switch (kind) {
    case 'running':
      // Три четверти кольца: вращается, пока работа идёт.
      return <path className="sc-status-spin" d="M8 2.25a5.75 5.75 0 1 1-5.75 5.75" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />;
    case 'waiting':
      // Залитый ромб с восклицательным знаком: единственная не круглая заливка — «нужен ты».
      return (
        <>
          <path d="M8 .9 15.1 8 8 15.1.9 8Z" fill="currentColor" stroke="currentColor" strokeWidth="1" strokeLinejoin="round" />
          <path d="M8 4.6v4" fill="none" stroke="var(--sc-status-knockout)" strokeWidth="1.6" strokeLinecap="round" />
          <circle cx="8" cy="11.1" r=".95" fill="var(--sc-status-knockout)" />
        </>
      );
    case 'success':
      return (
        <>
          <circle cx="8" cy="8" r="7" fill="currentColor" />
          <path d="m4.9 8.2 2.1 2.1 4.1-4.4" fill="none" stroke="var(--sc-status-knockout)" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
        </>
      );
    case 'failed':
      return (
        <>
          <circle cx="8" cy="8" r="7" fill="currentColor" />
          <path d="m5.4 5.4 5.2 5.2m0-5.2-5.2 5.2" fill="none" stroke="var(--sc-status-knockout)" strokeWidth="1.6" strokeLinecap="round" />
        </>
      );
    case 'canceled':
      // Восьмиугольник знака «стоп» с чертой: остановлено, не отказало.
      return (
        <>
          <path d="M5.3 1.5h5.4l3.8 3.8v5.4l-3.8 3.8H5.3l-3.8-3.8V5.3Z" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />
          <path d="M5.2 8h5.6" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
        </>
      );
    case 'skipped':
      // Перечёркнутый круг: мимо этого прошли.
      return (
        <>
          <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="m3.8 12.2 8.4-8.4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </>
      );
    case 'queued':
      // Пунктирный круг: ещё не начато.
      return <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray="2.3 2.6" strokeLinecap="round" />;
    case 'blocked':
      // Замок: дальше не пускает то, что стоит раньше.
      return (
        <>
          <rect x="3" y="7.2" width="10" height="7.3" rx="1.6" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="M5.4 7V5.1a2.6 2.6 0 0 1 5.2 0V7" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </>
      );
    case 'unknown':
      return (
        <>
          <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <circle cx="8" cy="8" r="1.4" fill="currentColor" />
        </>
      );
  }
}

export interface StatusIconProps {
  readonly kind: StatusKind;
  /** Сторона значка в пикселях: 16 в списках и меню, 14 в узлах графа, 20 в шапке. */
  readonly size?: number;
  /**
   * Доступное имя значка, когда рядом нет видимого слова. Без него значок
   * декоративен (`aria-hidden`) — имя состоянию даёт слово бейджа.
   */
  readonly label?: string;
  readonly className?: string | undefined;
}

/** Значок состояния сам по себе — для мест, где слово стоит рядом своим элементом (узел графа, строка меню). */
export function StatusIcon({ kind, size = 16, label, className }: StatusIconProps): JSX.Element {
  return (
    <svg
      className={cn('sc-status-icon', `sc-status-icon--${kind}`, className)}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      {...(label === undefined ? { 'aria-hidden': true } : { role: 'img', 'aria-label': label })}
    >
      {glyph(kind)}
    </svg>
  );
}

export interface StatusBadgeProps extends Omit<HTMLAttributes<HTMLSpanElement>, 'children'> {
  /** Статус как он записан в журнале или очереди: `running`, `success`, `budget_exceeded`… */
  readonly status?: string | undefined;
  /** Состояние явно — когда его решает не статус (прогон `running`, который ждёт решения человека). */
  readonly kind?: StatusKind;
  /** Слово вместо слова по умолчанию: «Needs input · 6m». Состояние и значок при этом прежние. */
  readonly label?: ReactNode;
  /** `sm` — плотная таблица. */
  readonly size?: 'default' | 'sm';
  /** Без подложки-пилюли: значок и слово в строке текста. */
  readonly plain?: boolean;
}

/**
 * Бейдж состояния: значок, слово и цвет. Единственный способ показать статус
 * прогона, работы, шага или пункта очереди — экран не собирает его сам из
 * `Badge` и точки.
 */
export function StatusBadge({
  status,
  kind,
  label,
  size = 'default',
  plain = false,
  className,
  ...props
}: StatusBadgeProps): JSX.Element {
  const resolved = kind ?? statusKind(status);
  const text = label ?? (kind !== undefined && status === undefined ? STATUS_LABEL[kind] : statusLabel(status));
  return (
    <span
      className={cn(
        'sc-status',
        `sc-status--${resolved}`,
        size === 'sm' && 'sc-status--sm',
        plain && 'sc-status--plain',
        className,
      )}
      data-status={resolved}
      {...props}
    >
      <StatusIcon kind={resolved} size={size === 'sm' ? 12 : 14} />
      <span className="sc-status-label">{text}</span>
    </span>
  );
}
