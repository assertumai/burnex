//! Дорожки прогона и их сведение: годность дорожки, файл пункта, запись исхода,
//! наложение, проверка, коммит и публикация. Соответствует
//! `src/parts/pipeline/domain/lanes/*.ts` и команде `merge-lanes`.
//!
//! Сведение работает с git внешним процессом, с теми же доводами, что у Node.
//! Составной прогон (`project.nested_repos`) не перенесён: команда отдаёт его
//! движку на Node.

#[macro_use]
extern crate burnex_base;

pub mod apply;
pub mod backlog;
pub mod check;
mod command;
pub mod events;
mod git;
pub mod item;
pub mod lanes;
pub mod live;
pub mod lockfile;
pub mod merge;
pub mod publication;
pub mod record;
pub mod tree;
mod util;
pub mod worktrees;

pub use command::run;
pub use git::GitFailure;
pub use item::{LaneItem, has_lane_item, read_lane_item, taken_lanes};
pub use lanes::{LaneJobStatus, LaneOutcome, evaluate_lane, known_lanes, lane_jobs};
pub use merge::{LaneMergeResult, Lanes, MergeLanesOptions, assert_onto_applicable, merge_lanes};
pub use record::{LaneMergeRecord, merged_lanes, read_lane_merge, write_lane_merge};
