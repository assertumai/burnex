import type { BackendFailure, BackendRefusal, BackendRefusalClass } from './types.js';

/**
 * Общая для адаптеров классификация отказа бэкенда по коду состояния ответа
 * и по тексту ошибки.
 *
 * Слова здесь не зависят от конкретного CLI: коды ошибок сокетов называет
 * Node и операционная система, формулировки 5xx — HTTP, а переполнение окна
 * контекста провайдеры моделей называют одними и теми же словами. Своё —
 * упор в лимит подписки и отказ аутентификации — каждый адаптер по-прежнему
 * узнаёт сам: там формулировки у каждого CLI собственные.
 *
 * Перечни закрыты. Расширять их — как менять коды возврата: ложное
 * `transient` стоит прогону нескольких пауз, ложное `context_overflow` —
 * отказа без повтора.
 */

/** Запрос не помещается в окно контекста модели. */
const CONTEXT_OVERFLOW = [
  /prompt is too long/i,
  /input is too long/i,
  /context_length_exceeded|maximum context length/i,
  /exceeds? (?:the |this model's )?(?:maximum )?context (?:window|length)/i,
  /context (?:window|length) (?:is )?exceeded/i,
];

/** Перегрузка и сбой на стороне сервера, обрыв соединения, DNS. */
const TRANSIENT = [
  /\boverloaded(?:_error)?\b/i,
  /internal server error|service unavailable|bad gateway|gateway time-?out/i,
  // «API Error: 529», «last status: 500», «unexpected status 503», «HTTP 502».
  /\b(?:status(?: code)?|api error|error code|http(?: error)?)[: ]{1,3}(?:5\d\d|408)\b/i,
  /\bE(?:CONNRESET|CONNREFUSED|CONNABORTED|TIMEDOUT|NOTFOUND|AI_AGAIN|HOSTUNREACH|NETUNREACH|NETDOWN)\b/,
  /socket hang up|fetch failed|getaddrinfo|could not resolve host|tls handshake/i,
  /connection (?:error|reset|refused|closed|aborted|timed out)/i,
  /network (?:error|is unreachable|unreachable)/i,
  /request timed out|stream (?:disconnected|closed) before/i,
];

/**
 * Класс отказа по тексту ошибки: временный сбой либо переполнение окна
 * контекста. Переполнение проверяется первым — ответ API о нём приходит с
 * кодом 400 и словом `error`, и формулировка точнее кода.
 */
export function classifyFailureText(text: string): 'transient' | 'context_overflow' | undefined {
  if (CONTEXT_OVERFLOW.some((pattern) => pattern.test(text))) return 'context_overflow';
  if (TRANSIENT.some((pattern) => pattern.test(text))) return 'transient';
  return undefined;
}

/**
 * Класс отказа по коду состояния ответа API. Код, не входящий в узнаваемые
 * (например 402), класса не получает: бэкенд его назвал, и угадывать поверх
 * названного нельзя.
 */
export function classifyFailureStatus(statusCode: number, text: string): BackendRefusalClass | undefined {
  if (statusCode === 429) return 'rate_limit';
  if (statusCode === 401 || statusCode === 403) return 'unauthenticated';
  if (statusCode === 408 || statusCode >= 500) return 'transient';
  if (statusCode === 413) return 'context_overflow';
  if (statusCode === 400 || statusCode === 404 || statusCode === 422) {
    return classifyFailureText(text) === 'context_overflow' ? 'context_overflow' : 'invalid_request';
  }
  return undefined;
}

/** Сколько хвоста stderr смотрит классификация: причина отказа — в последних строках. */
const STDERR_TAIL_CHARS = 4_000;

/**
 * Готовая реализация `BackendAdapter.classifyFailure` для CLI, чей отказ без
 * конверта результата различим только по тексту: сообщение об ошибке из
 * потока, если оно было, иначе хвост stderr.
 */
export function classifyFailureOutput(failure: BackendFailure): BackendRefusal | undefined {
  for (const source of [failure.message, failure.stderr.slice(-STDERR_TAIL_CHARS)]) {
    if (source === undefined || source.trim() === '') continue;
    const refusalClass = classifyFailureText(source);
    if (refusalClass !== undefined) return { class: refusalClass, message: lastLines(source) };
  }
  return undefined;
}

/** Последние непустые строки текста — то, что уйдёт в причину шага. */
function lastLines(text: string): string {
  return text
    .trim()
    .split('\n')
    .filter((line) => line.trim() !== '')
    .slice(-3)
    .join('\n');
}
