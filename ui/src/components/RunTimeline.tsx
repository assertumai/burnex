import type { JSX } from 'react';

import type { RunSnapshot } from '../api';
import { fmtDuration } from '../format';
import { runTimeline, type TimelineSegment } from '../runView';
import './runTimeline.css';

/**
 * Шкала времени прогона рядом с графом: строка на работу, внутри — отрезки
 * шагов в масштабе всего прогона. Граф отвечает «что от чего зависит»,
 * шкала — «где ушло время и где ждали человека». Ожидание решения
 * заштриховано: это время не агента и не команды.
 */

function pct(value: number, start: number, span: number): number {
  return Math.max(0, Math.min(100, ((value - start) / span) * 100));
}

function segmentTitle(segment: TimelineSegment): string {
  const what = segment.kind === 'human' ? 'waiting for a person' : segment.state.label.toLowerCase();
  const retries = segment.retries === 0 ? '' : ` · ${segment.retries} ${segment.retries === 1 ? 'retry' : 'retries'}`;
  return `${segment.step} · ${fmtDuration(segment.end - segment.start)} · ${what}${retries}`;
}

export function RunTimeline({
  run,
  now,
  selected,
  onSelect,
}: {
  readonly run: RunSnapshot;
  readonly now: number;
  readonly selected?: string | undefined;
  readonly onSelect?: (jobId: string) => void;
}): JSX.Element {
  const timeline = runTimeline(run, now);
  if (timeline === undefined) {
    return <p className="timeline-empty">No job has started yet.</p>;
  }
  const span = timeline.end - timeline.start;

  return (
    <div className="timeline">
      <ol className="timeline-rows">
        {timeline.rows.map((row) => {
          const left = pct(row.start, timeline.start, span);
          const width = Math.max(0.5, pct(row.end, timeline.start, span) - left);
          return (
            <li key={row.job} className={row.job === selected ? 'timeline-row selected' : 'timeline-row'}>
              <button
                type="button"
                className="timeline-job"
                aria-current={row.job === selected ? 'true' : undefined}
                onClick={() => onSelect?.(row.job)}
              >
                <span className="timeline-job-name">{row.job}</span>
                <span className="timeline-job-time">{fmtDuration(row.end - row.start)}</span>
              </button>
              <div className="timeline-track" aria-hidden="true">
                <div
                  className={`timeline-bar tone-${row.state.kind}${row.open ? ' open' : ''}`}
                  style={{ left: `${left}%`, width: `${width}%` }}
                >
                  {row.segments.map((segment) => {
                    const rowSpan = Math.max(1, row.end - row.start);
                    const segLeft = ((segment.start - row.start) / rowSpan) * 100;
                    const segWidth = Math.max(1, ((segment.end - segment.start) / rowSpan) * 100);
                    return (
                      <span
                        key={segment.step}
                        className={`timeline-seg kind-${segment.kind} tone-${segment.state.kind}`}
                        style={{ left: `${Math.max(0, segLeft)}%`, width: `${Math.min(100, segWidth)}%` }}
                        title={segmentTitle(segment)}
                      />
                    );
                  })}
                </div>
              </div>
            </li>
          );
        })}
      </ol>
      <div className="timeline-foot">
        <span>0s</span>
        <span className="timeline-legend">
          <span className="timeline-key kind-work" /> work
          <span className="timeline-key kind-human" /> waiting for a person
        </span>
        <span>{fmtDuration(span)}</span>
      </div>
      {timeline.notStarted === 0 ? null : (
        <p className="timeline-note">
          {timeline.notStarted} {timeline.notStarted === 1 ? 'job has' : 'jobs have'} not started.
        </p>
      )}
    </div>
  );
}
