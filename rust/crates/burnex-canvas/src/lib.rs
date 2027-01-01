//! Встроенный пакет «холст»: бесконечная доска, на которой человек в браузере и агент
//! через команды правят одни и те же объекты (`docs/canvas-design.md`).
//!
//! Крейт держит модель, хранение, раскладку, выгрузку и команды. Маршруты сервера и
//! поток правок — `burnex-server/src/canvas.rs`, экран — `ui/src/canvas/`.

mod command;
mod export;
mod geometry;
mod layout;
mod model;
mod palette;
mod store;
mod text;

pub use command::{SKILL, run};
pub use export::{extent, png, select, svg};
pub use geometry::{Rect, arrow_head, arrow_tips, connector_route, label_point, route};
pub use layout::{Direction, layout};
pub use model::{Applied, Arrow, Conflict, End, HUMAN, Kind, Line, Object, Objects, Op, Refusal, Shape, apply, is_id};
pub use palette::{COLORS, Theme, base, tone};
pub use store::{Board, MAX_IMAGE, Store, layout_ops};
