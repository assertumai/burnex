import { faviconBadge, type AttentionEvent } from './attention';

/**
 * Сторона «тебя ждут», которой нужен браузер: значок вкладки с меткой и
 * уведомления рабочего стола. Правила — что и когда сообщать — в чистом
 * `attention.ts`; здесь только DOM и Notification API, и каждая функция
 * безвредна там, где их нет (тесты в Node, браузер без уведомлений).
 */

/** Включены ли уведомления человеком — привычка этого браузера, как тема и ширина меню. */
export const NOTIFICATIONS_STORAGE_KEY = 'burnex.notifications';

export type NotificationSupport = 'unsupported' | 'default' | 'granted' | 'denied';

export function notificationSupport(): NotificationSupport {
  if (typeof Notification === 'undefined') return 'unsupported';
  return Notification.permission;
}

export function readNotificationsEnabled(): boolean {
  try {
    return globalThis.localStorage?.getItem(NOTIFICATIONS_STORAGE_KEY) === '1';
  } catch {
    return false;
  }
}

export function writeNotificationsEnabled(enabled: boolean): void {
  try {
    if (enabled) globalThis.localStorage?.setItem(NOTIFICATIONS_STORAGE_KEY, '1');
    else globalThis.localStorage?.removeItem(NOTIFICATIONS_STORAGE_KEY);
  } catch {
    // Нет хранилища — выбор живёт до перезагрузки.
  }
}

/**
 * Уведомления действуют, только когда совпало и то и другое: человек включил
 * их здесь и браузер разрешил. Разрешение, отозванное в настройках браузера,
 * выключает их без нашего участия.
 */
export function notificationsActive(): boolean {
  return readNotificationsEnabled() && notificationSupport() === 'granted';
}

/**
 * Спросить разрешение браузера. Зовётся ТОЛЬКО из обработчика нажатия на
 * переключатель настроек: запрос при загрузке страницы браузеры режут, а
 * человека он раздражает.
 */
export async function requestNotifications(): Promise<NotificationSupport> {
  if (typeof Notification === 'undefined') return 'unsupported';
  if (Notification.permission !== 'default') return Notification.permission;
  try {
    return await Notification.requestPermission();
  } catch {
    return Notification.permission;
  }
}

/** Человек сейчас не смотрит на витрину: вкладка скрыта или окно не в фокусе. */
export function pageUnattended(): boolean {
  if (typeof document === 'undefined') return false;
  return document.hidden || !document.hasFocus();
}

/**
 * Показать уведомление рабочего стола. `tag` — ключ события: второе
 * уведомление с тем же ключом (другая вкладка витрины) заменяет первое, а не
 * встаёт рядом. Нажатие возвращает окно витрины и открывает прогон.
 */
export function showNotification(event: AttentionEvent, open: () => void): void {
  if (typeof Notification === 'undefined' || Notification.permission !== 'granted') return;
  try {
    const notification = new Notification(event.title, { body: event.body, tag: event.key });
    notification.onclick = () => {
      window.focus();
      open();
      notification.close();
    };
  } catch {
    // Некоторые браузеры (мобильные) разрешают уведомления только из service worker — молчим, а не роняем страницу.
  }
}

const FAVICON_SIZE = 64;
let originalFavicon: string | undefined;
let paintedBadge = '';

/**
 * Значок вкладки с меткой числа ожиданий. Исходный значок запоминается при
 * первом вызове и возвращается, когда ожиданий не осталось. Рисуется на
 * канве поверх исходного: отдельного файла значка у страницы нет — она отдаётся
 * одним файлом, и значок вшит в неё data-URI.
 */
export function paintFaviconBadge(decisions: number): void {
  if (typeof document === 'undefined') return;
  const link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (link === null) return;
  originalFavicon ??= link.href;

  const text = faviconBadge(decisions);
  if (text === paintedBadge) return;
  paintedBadge = text;
  if (text === '') {
    link.href = originalFavicon;
    return;
  }

  const source = originalFavicon;
  const image = new Image();
  image.onload = () => {
    // Пока значок грузился, число могло смениться — рисует только последний вызов.
    if (paintedBadge !== text) return;
    const canvas = document.createElement('canvas');
    canvas.width = FAVICON_SIZE;
    canvas.height = FAVICON_SIZE;
    const context = canvas.getContext('2d');
    if (context === null) return;
    context.drawImage(image, 0, 0, FAVICON_SIZE, FAVICON_SIZE);
    const radius = text.length > 1 ? 21 : 18;
    const centerX = FAVICON_SIZE - radius - 1;
    const centerY = radius + 1;
    context.beginPath();
    context.arc(centerX, centerY, radius, 0, Math.PI * 2);
    // Янтарь «тебя ждут» — тот же, что у счётчика меню (`--status-waiting-solid`); у значка вкладки нет доступа к токенам темы.
    context.fillStyle = '#d99a1b';
    context.fill();
    context.lineWidth = 3;
    context.strokeStyle = '#1c1917';
    context.stroke();
    context.fillStyle = '#1c1917';
    context.font = `700 ${text.length > 1 ? 24 : 28}px system-ui, sans-serif`;
    context.textAlign = 'center';
    context.textBaseline = 'middle';
    context.fillText(text, centerX, centerY + 1);
    link.href = canvas.toDataURL('image/png');
  };
  image.src = source;
}
