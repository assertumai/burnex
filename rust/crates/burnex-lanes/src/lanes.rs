//! Годность дорожки к сведению — по меткам `lane` работ и их исходам, не по
//! именам работ (`src/parts/pipeline/domain/lanes/lanes.ts`).

use burnex_journal::{JobRecord, SkipKind, StatusValue};

/// Работа дорожки и её исход.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneJobStatus {
    pub id: String,
    pub status: StatusValue,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LaneOutcome {
    /// Каждая непропущенная работа дорожки успешна, и такая работа есть.
    Ready,
    /// Хотя бы одна работа завершилась иначе, чем успехом или пропуском.
    Unfit { jobs: Vec<LaneJobStatus> },
    /// Все работы дорожки пропущены: слот, которому не достался пункт очереди.
    Empty,
    /// В прогоне нет ни одной работы с этой меткой.
    Unknown { known: Vec<String> },
}

/// Работы дорожки в порядке `status.jobs`.
pub fn lane_jobs<'a>(jobs: &'a [JobRecord], lane: &str) -> Vec<&'a JobRecord> {
    jobs.iter().filter(|job| job.lane.as_deref() == Some(lane)).collect()
}

/// Дорожки, известные прогону, в порядке первого появления.
pub fn known_lanes(jobs: &[JobRecord]) -> Vec<String> {
    let mut lanes: Vec<String> = Vec::new();
    for lane in jobs.iter().filter_map(|job| job.lane.as_ref()) {
        if !lanes.contains(lane) {
            lanes.push(lane.clone());
        }
    }
    lanes
}

/// Пропуск по условию графа и пропуск, объявленный самим шагом, годности не
/// отменяют; пропуск по остановке прогона считается наравне с отказом.
pub fn evaluate_lane(jobs: &[JobRecord], lane: &str) -> LaneOutcome {
    let records = lane_jobs(jobs, lane);
    if records.is_empty() {
        return LaneOutcome::Unknown { known: known_lanes(jobs) };
    }
    if records.iter().all(|job| job.status == StatusValue::Skipped) {
        return LaneOutcome::Empty;
    }
    let attempted: Vec<&JobRecord> = records.into_iter().filter(|job| !(job.status == StatusValue::Skipped && matches!(job.skip, Some(SkipKind::Condition | SkipKind::Declared)))).collect();
    if attempted.iter().all(|job| job.status == StatusValue::Success) {
        return LaneOutcome::Ready;
    }
    LaneOutcome::Unfit { jobs: attempted.into_iter().filter(|job| job.status != StatusValue::Success).map(|job| LaneJobStatus { id: job.id.clone(), status: job.status }).collect() }
}

/// Слово исхода, как оно записано в журнале.
pub(crate) fn status_word(status: StatusValue) -> String {
    serde_json::to_value(status).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
}
