import { screenRow } from '../registry.js';
import { declaration } from './declaration.js';

/**
 * Экран «Connections». Своих маршрутов у него в этом сервере нет: подключения
 * держит ядро на Rust, и `/api/kernel/connections` исполняет передний сервер
 * (`rust/crates/burnex-server`), не доходя сюда (docs/rust-decisions.md, этап П5).
 */
export const row = screenRow(declaration.id, ['screens'], (ctx) => {
  ctx.screens.register(declaration);
});
