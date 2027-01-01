/** Сообщения между витриной и рамкой чужого пакета. */

export interface FrameRequest {
  readonly kind: 'request';
  readonly id: number;
  readonly path: string;
  readonly method: string;
  readonly contentType?: string;
  readonly body?: ArrayBuffer;
}

export interface FrameHeight {
  readonly kind: 'height';
  readonly height: number;
}

export interface FrameResponse {
  readonly status: number;
  readonly contentType?: string;
  readonly body: ArrayBuffer;
}

export interface FrameReply {
  readonly id: number;
  readonly response?: FrameResponse;
  readonly error?: string;
}

/** Сообщение пишет чужой код: каждое поле проверяется, прежде чем им пользоваться. */
export function isFrameMessage(data: unknown): data is FrameRequest | FrameHeight {
  if (typeof data !== 'object' || data === null) return false;
  const message = data as Record<string, unknown>;
  if (message['kind'] === 'height') return Number.isFinite(message['height']);
  return (
    message['kind'] === 'request' &&
    typeof message['id'] === 'number' &&
    typeof message['path'] === 'string' &&
    typeof message['method'] === 'string' &&
    (message['contentType'] === undefined || typeof message['contentType'] === 'string') &&
    (message['body'] === undefined || message['body'] instanceof ArrayBuffer)
  );
}

/**
 * Адрес запроса рамки, если он ведёт к собственному API пакета, иначе
 * `undefined`. Проверяется уже разобранный адрес: `..` и чужой узел после
 * разбора видны как есть.
 */
export function packageApiPath(owner: string, path: string, origin: string): string | undefined {
  let url: URL;
  try {
    url = new URL(path, origin);
  } catch {
    return undefined;
  }
  const own = `/api/packages/${encodeURIComponent(owner)}/`;
  return url.origin === origin && url.pathname.startsWith(own) ? `${url.pathname}${url.search}` : undefined;
}
