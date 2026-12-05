import {
  forwardRef,
  type HTMLAttributes,
  type TdHTMLAttributes,
  type ThHTMLAttributes,
} from 'react';

import { cn } from './utils';
import './table.css';

export interface TableProps extends HTMLAttributes<HTMLTableElement> {
  /**
   * Шапка прилипает к верху окна при прокрутке длинного списка. На широком
   * окне таблица тогда не прокручивается вбок своим блоком — колонки
   * обязаны помещаться (длинное укорачивают `Truncate`).
   */
  readonly sticky?: boolean;
  /**
   * На узком окне (до 48rem) строка складывается в карточку: первая ячейка —
   * заголовком, остальные — парами «подпись: значение» по `data-label`
   * ячейки. Шапка остаётся программе чтения.
   */
  readonly stack?: boolean;
  /** `compact` — плотные строки для длинных перечней. */
  readonly density?: 'default' | 'compact';
}

export const Table = forwardRef<HTMLTableElement, TableProps>(function Table(
  { className, sticky = false, stack = false, density = 'default', ...props },
  ref,
) {
  return (
    <div className={cn('sc-table-scroll', sticky && 'sc-table-scroll--sticky')}>
      <table
        ref={ref}
        className={cn(
          'sc-table',
          sticky && 'sc-table--sticky',
          stack && 'sc-table--stack',
          density === 'compact' && 'sc-table--compact',
          className,
        )}
        {...props}
      />
    </div>
  );
});

export const TableHeader = forwardRef<HTMLTableSectionElement, HTMLAttributes<HTMLTableSectionElement>>(
  function TableHeader({ className, ...props }, ref) {
    return <thead ref={ref} className={cn('sc-table-header', className)} {...props} />;
  },
);

export const TableBody = forwardRef<HTMLTableSectionElement, HTMLAttributes<HTMLTableSectionElement>>(
  function TableBody({ className, ...props }, ref) {
    return <tbody ref={ref} className={cn('sc-table-body', className)} {...props} />;
  },
);

export const TableFooter = forwardRef<HTMLTableSectionElement, HTMLAttributes<HTMLTableSectionElement>>(
  function TableFooter({ className, ...props }, ref) {
    return <tfoot ref={ref} className={cn('sc-table-footer', className)} {...props} />;
  },
);

export interface TableRowProps extends HTMLAttributes<HTMLTableRowElement> {
  /** Строка открывает что-то целиком: указатель-рука и подсветка. Ссылка в первой ячейке остаётся путём клавиатуры. */
  readonly interactive?: boolean;
}

export const TableRow = forwardRef<HTMLTableRowElement, TableRowProps>(function TableRow(
  { className, interactive = false, ...props },
  ref,
) {
  return <tr ref={ref} className={cn('sc-table-row', interactive && 'sc-table-row--interactive', className)} {...props} />;
});

export interface TableHeadProps extends ThHTMLAttributes<HTMLTableCellElement> {
  /** Колонка чисел: по правому краю, цифры одной ширины. */
  readonly numeric?: boolean;
}

export const TableHead = forwardRef<HTMLTableCellElement, TableHeadProps>(function TableHead(
  { className, numeric = false, ...props },
  ref,
) {
  return <th ref={ref} className={cn('sc-table-head', numeric && 'sc-table-numeric', className)} {...props} />;
});

export interface TableCellProps extends TdHTMLAttributes<HTMLTableCellElement> {
  /** Число: по правому краю, цифры одной ширины. */
  readonly numeric?: boolean;
}

export const TableCell = forwardRef<HTMLTableCellElement, TableCellProps>(function TableCell(
  { className, numeric = false, ...props },
  ref,
) {
  return <td ref={ref} className={cn('sc-table-cell', numeric && 'sc-table-numeric', className)} {...props} />;
});

export const TableCaption = forwardRef<HTMLTableCaptionElement, HTMLAttributes<HTMLTableCaptionElement>>(
  function TableCaption({ className, ...props }, ref) {
    return <caption ref={ref} className={cn('sc-table-caption', className)} {...props} />;
  },
);
