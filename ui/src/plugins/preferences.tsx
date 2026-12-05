import { useId, useState, type JSX } from 'react';

import {
  notificationSupport,
  readNotificationsEnabled,
  requestNotifications,
  showNotification,
  writeNotificationsEnabled,
  type NotificationSupport,
} from '../attentionEffects';
import type { GotoBinding } from '../shortcuts';
import { applyThemePreference, readThemePreference, THEME_PREFERENCES, type ThemePreference } from '../theme';
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Icon,
  Kbd,
  Switch,
  type IconName,
} from '@burnex/ui';

/**
 * Настройки этого браузера (`ui-dashboard`, «Тема выбирается человеком»,
 * «Сигналы внимания»): тема и уведомления рабочего стола. Обе — привычки
 * человека за этим браузером и живут в `localStorage`, а не в файлах проекта.
 *
 * Разрешение на уведомления спрашивается только нажатием на переключатель
 * здесь — ни загрузка страницы, ни первое событие его не спрашивают.
 */

const THEME_LABEL: Readonly<Record<ThemePreference, string>> = { system: 'System', light: 'Light', dark: 'Dark' };
const THEME_ICON: Readonly<Record<ThemePreference, IconName>> = { system: 'monitor', light: 'sun', dark: 'moon' };

function ThemeControl(): JSX.Element {
  const [theme, setTheme] = useState<ThemePreference>(readThemePreference);
  const labelId = useId();
  const choose = (next: ThemePreference): void => {
    applyThemePreference(next);
    setTheme(next);
  };
  return (
    <div className="pref-row">
      <div className="pref-text">
        <div className="pref-title" id={labelId}>
          Theme
        </div>
        <div className="pref-hint">System follows your operating system setting.</div>
      </div>
      <div className="segmented" role="radiogroup" aria-labelledby={labelId}>
        {THEME_PREFERENCES.map((option) => (
          <button
            key={option}
            type="button"
            role="radio"
            aria-checked={theme === option}
            className={theme === option ? 'segmented-option selected' : 'segmented-option'}
            // Группа переключателей — одна остановка Tab; внутри ходят стрелками.
            tabIndex={theme === option ? 0 : -1}
            onClick={() => choose(option)}
            onKeyDown={(event) => {
              const step = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : 0;
              if (step === 0) return;
              event.preventDefault();
              const next = THEME_PREFERENCES[(THEME_PREFERENCES.indexOf(theme) + step + THEME_PREFERENCES.length) % THEME_PREFERENCES.length];
              if (next === undefined) return;
              choose(next);
              const buttons = event.currentTarget.parentElement?.querySelectorAll<HTMLElement>('[role="radio"]');
              buttons?.[THEME_PREFERENCES.indexOf(next)]?.focus();
            }}
          >
            <Icon name={THEME_ICON[option]} size={14} />
            {THEME_LABEL[option]}
          </button>
        ))}
      </div>
    </div>
  );
}

const NOTIFICATION_HINT: Readonly<Record<NotificationSupport, string>> = {
  unsupported: 'This browser does not support desktop notifications.',
  denied: 'Blocked by the browser. Allow notifications for this site in the browser settings, then turn this on.',
  default: 'When a run needs your input, fails, or finishes while you are in another window.',
  granted: 'When a run needs your input, fails, or finishes while you are in another window.',
};

function NotificationsControl(): JSX.Element {
  const [support, setSupport] = useState<NotificationSupport>(notificationSupport);
  const [enabled, setEnabled] = useState(readNotificationsEnabled);
  const [asking, setAsking] = useState(false);
  const labelId = useId();
  const hintId = useId();
  const active = enabled && support === 'granted';

  const toggle = (next: boolean): void => {
    if (!next) {
      writeNotificationsEnabled(false);
      setEnabled(false);
      return;
    }
    setAsking(true);
    // Запрос идёт из обработчика нажатия: только так браузер его показывает.
    void requestNotifications().then((result) => {
      setSupport(result);
      setAsking(false);
      const granted = result === 'granted';
      writeNotificationsEnabled(granted);
      setEnabled(granted);
    });
  };

  return (
    <div className="pref-row">
      <div className="pref-text">
        <div className="pref-title" id={labelId}>
          Desktop notifications
        </div>
        <div className="pref-hint" id={hintId}>
          {NOTIFICATION_HINT[support]}
        </div>
        {active ? (
          <Button
            variant="link"
            size="sm"
            className="pref-link"
            onClick={() =>
              showNotification(
                {
                  kind: 'decision',
                  key: 'burnex-test',
                  projectKey: '',
                  runId: '',
                  title: 'Notifications are on',
                  body: 'burnex will tell you when a run needs your input.',
                },
                () => undefined,
              )
            }
          >
            Send a test notification
          </Button>
        ) : null}
      </div>
      <Switch
        checked={active}
        disabled={asking || support === 'unsupported' || support === 'denied'}
        aria-labelledby={labelId}
        aria-describedby={hintId}
        onCheckedChange={toggle}
      />
    </div>
  );
}

export function PreferencesDialog({
  open,
  onOpenChange,
  onShowShortcuts,
}: {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly onShowShortcuts: () => void;
}): JSX.Element {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="preferences">
        <DialogHeader>
          <DialogTitle>Preferences</DialogTitle>
          <DialogDescription>Saved in this browser only.</DialogDescription>
        </DialogHeader>
        <ThemeControl />
        <NotificationsControl />
        <div className="pref-row">
          <div className="pref-text">
            <div className="pref-title">Keyboard shortcuts</div>
            <div className="pref-hint">
              Press <Kbd>?</Kbd> anywhere outside a text field.
            </div>
          </div>
          <Button variant="secondary" size="sm" onClick={onShowShortcuts}>
            Show shortcuts
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function ShortcutsDialog({
  open,
  onOpenChange,
  paletteKeys,
  bindings,
}: {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** Подпись сочетания палитры для этой платформы: `⌘K` либо `Ctrl K`. */
  readonly paletteKeys: string;
  readonly bindings: readonly GotoBinding[];
}): JSX.Element {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="shortcuts">
        <DialogHeader>
          <DialogTitle>Keyboard shortcuts</DialogTitle>
          <DialogDescription>Single keys work anywhere outside a text field.</DialogDescription>
        </DialogHeader>
        <h3 className="shortcuts-heading">General</h3>
        <dl className="shortcuts-list">
          <div className="shortcuts-row">
            <dt>Search and commands</dt>
            <dd>
              {paletteKeys.split(' ').map((key) => (
                <Kbd key={key}>{key}</Kbd>
              ))}
            </dd>
          </div>
          <div className="shortcuts-row">
            <dt>Show this help</dt>
            <dd>
              <Kbd>?</Kbd>
            </dd>
          </div>
          <div className="shortcuts-row">
            <dt>Close a dialog or the menu</dt>
            <dd>
              <Kbd>esc</Kbd>
            </dd>
          </div>
        </dl>
        {bindings.length === 0 ? null : (
          <>
            <h3 className="shortcuts-heading">Go to</h3>
            <dl className="shortcuts-list">
              {bindings.map((binding) => (
                <div className="shortcuts-row" key={binding.id}>
                  <dt>{binding.title}</dt>
                  <dd>
                    <Kbd>g</Kbd>
                    <span className="shortcuts-then">then</span>
                    <Kbd>{binding.key}</Kbd>
                  </dd>
                </div>
              ))}
            </dl>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
