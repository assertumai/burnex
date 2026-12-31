import { createRoot } from 'react-dom/client';

import './sharedRuntime';
import { WidgetModule } from './widgetHost';
import type { FrameHeight, FrameReply, FrameRequest } from './widgetFrameProtocol';
import './styles.css';

/**
 * Документ рамки для кода пакета из внешнего источника. Источника витрины у
 * него нет, сеть закрыта политикой страницы (`FRAME_POLICY`), поэтому `fetch`
 * здесь — сообщение витрине; она пропускает только API самого пакета.
 */

type Settle = { readonly resolve: (response: Response) => void; readonly reject: (error: Error) => void };
const waiting = new Map<number, Settle>();
let lastId = 0;

window.addEventListener('message', (event: MessageEvent<FrameReply>) => {
  if (event.source !== window.parent) return;
  const { id, response, error } = event.data;
  const settle = waiting.get(id);
  waiting.delete(id);
  if (settle === undefined) return;
  if (response === undefined) {
    settle.reject(new TypeError(error ?? 'Request failed'));
    return;
  }
  // Ответу без тела (204, 304) `Response` запрещает даже пустое тело.
  const empty = response.body.byteLength === 0;
  settle.resolve(
    new Response(empty ? null : response.body, {
      status: response.status,
      ...(response.contentType === undefined ? {} : { headers: { 'content-type': response.contentType } }),
    }),
  );
});

globalThis.fetch = async (input, init) => {
  const request = new Request(input, init);
  const body = await request.arrayBuffer();
  const contentType = request.headers.get('content-type');
  lastId += 1;
  const message: FrameRequest = {
    kind: 'request',
    id: lastId,
    path: request.url,
    method: request.method,
    ...(contentType === null ? {} : { contentType }),
    ...(body.byteLength === 0 ? {} : { body }),
  };
  return new Promise((resolve, reject) => {
    waiting.set(message.id, { resolve, reject });
    window.parent.postMessage(message, '*');
  });
};

const container = document.getElementById('root');
if (container === null) throw new Error('Frame markup has no root element');

new ResizeObserver(() => {
  window.parent.postMessage({ kind: 'height', height: container.offsetHeight + 2 } satisfies FrameHeight, '*');
}).observe(container);

createRoot(container).render(<WidgetModule href={`${location.pathname.replace(/\.html$/, '.js')}${location.search}`} />);
