/**
 * `@burnex/ui` — компоненты витрины исходниками в поставке (design.md
 * изменения `shared-module-table`, Решение 6). Исходники shadcn поверх Radix
 * и CSS-переменных, без Tailwind: браузерную половину плагина собирает демон
 * одним esbuild без прохода компилятора Tailwind, и утилитный класс в чужом
 * бандле не значил бы ничего (Риски design.md).
 *
 * Правятся как свой код репозитория, а не зависимость: тот, кому компонент не
 * подошёл, правит файл здесь, а не форкает пакет.
 */

export { Button, type ButtonProps, type ButtonSize, type ButtonVariant } from './button';
export { Card, CardHeader, CardTitle, CardDescription, CardContent, CardFooter } from './card';
export {
  Table,
  TableHeader,
  TableBody,
  TableFooter,
  TableRow,
  TableHead,
  TableCell,
  TableCaption,
  type TableProps,
  type TableRowProps,
  type TableHeadProps,
  type TableCellProps,
} from './table';
export { Dialog, DialogTrigger, DialogContent, DialogHeader, DialogFooter, DialogTitle, DialogDescription } from './dialog';
export { Tabs, TabsList, TabsTrigger, TabsContent } from './tabs';
export { Select, SelectTrigger, SelectValue, SelectContent, SelectItem, SelectGroup, SelectLabel } from './select';
export { Input } from './input';
export { Badge, CountBadge, statusBadgeVariant, type BadgeProps, type BadgeVariant, type CountBadgeProps } from './badge';
export { Label } from './label';
export { Separator, type SeparatorProps } from './separator';
export { Alert, AlertTitle, AlertDescription, type AlertProps, type AlertVariant } from './alert';
export { Switch, type SwitchProps } from './switch';
export { Combobox, type ComboboxOption, type ComboboxProps } from './combobox';
export { PageHeader, type PageHeaderProps } from './pageHeader';
export {
  Icon,
  IconValue,
  ICON_NAMES,
  IMAGE_ICON_PREFIX,
  TEXT_ICON_PREFIX,
  iconGlyphs,
  isIconName,
  type IconName,
  type IconProps,
  type IconValueProps,
} from './icon';
export { EmptyState, ErrorState, type EmptyStateProps, type ErrorStateProps } from './emptyState';
export {
  StatusBadge,
  StatusIcon,
  STATUS_KINDS,
  STATUS_LABEL,
  statusKind,
  statusLabel,
  type StatusBadgeProps,
  type StatusIconProps,
  type StatusKind,
} from './status';
export {
  Toaster,
  toast,
  dismissToast,
  type ToastAction,
  type ToastOptions,
  type ToastVariant,
} from './toast';
export { ConfirmDialog, type ConfirmDialogProps } from './confirmDialog';
export { Tooltip, Kbd, Truncate, type KbdProps, type TooltipProps, type TruncateProps } from './tooltip';
export {
  Page,
  Section,
  DescriptionList,
  type PageProps,
  type PageWidth,
  type SectionProps,
  type DescriptionListProps,
} from './page';
export { Skeleton, LoadingState, type SkeletonProps, type LoadingStateProps } from './skeleton';
export {
  Field,
  Textarea,
  Checkbox,
  SaveBar,
  type FieldProps,
  type CheckboxProps,
  type SaveBarProps,
} from './form';
