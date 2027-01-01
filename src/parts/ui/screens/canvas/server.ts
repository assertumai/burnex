import { screenRow } from '../registry.js';
import { declaration } from './declaration.js';

/**
 * Экран «Canvas». Своих маршрутов у него в этом сервере нет: доски держит
 * встроенный пакет на Rust, и `/api/canvas/` исполняет передний сервер
 * (`rust/crates/burnex-server/src/canvas.rs`).
 */
export const row = screenRow(declaration.id, ['screens'], (ctx) => {
  ctx.screens.register(declaration);
});
