import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';

import './sharedRuntime';
import { createBrowserKernel } from './kernel';
import { bindRouterKernel } from './router';
import { KernelRoot } from './slots.tsx';
import routes from './plugins/routes';
import screens from './plugins/screens';
import shell from './plugins/shell';
import './styles.css';

/**
 * Ядро поднимается здесь, вне дерева React и до первой отрисовки (design.md
 * `cordis-kernel-browser`, Решение 13) — тем же порядком «сначала то, что
 * обязано быть единственным, потом отрисовка», что и публикация React для
 * виджетов выше. `StrictMode` в разработке вызывает эффекты дважды: ядро,
 * заводимое эффектом, удвоило бы регистрации или подняло бы второе.
 *
 * `shell` — встроенный плагин каркаса (design.md, Решение 8); `screens` —
 * плагин, который спрашивает состав экранов у демона и применяет встроенные
 * половины (`ui-screens`, «Витрина узнаёт действующий состав экранов у
 * демона»). Отказ любого из них, если случится, соберёт `settle()` рендерера
 * корня (`KernelRoot`), а не прервёт загрузку здесь (design.md, Решение 6—
 * отказы собираются, а не бросаются из вызова).
 *
 * `bindRouterKernel` — до применения плагинов: `screens` уже на первом шаге
 * своей асинхронной работы пишет в `ctx.screens`, а маршрутизатор
 * (`ui/src/router.tsx`) не имеет собственного способа получить контекст.
 */
const kernel = createBrowserKernel();
bindRouterKernel(kernel.ctx);
kernel.ctx.plugin(shell);
kernel.ctx.plugin(routes);
kernel.ctx.plugin(screens);

const container = document.getElementById('root');
if (container === null) throw new Error('Dashboard markup has no root element');

createRoot(container).render(
  <StrictMode>
    <KernelRoot kernel={kernel} />
  </StrictMode>,
);
