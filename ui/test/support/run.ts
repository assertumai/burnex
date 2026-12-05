import type { JobSnapshot, RunSnapshot, StepSnapshot } from '../../src/api';

/**
 * Заготовки снимка прогона для проверок страницы прогона: шаг, работа и снимок
 * с осмысленными умолчаниями, чтобы проверка называла только то, о чём она.
 */

export function step(id: string, overrides: Partial<StepSnapshot> = {}): StepSnapshot {
  return {
    id,
    kind: 'run',
    attemptModels: [],
    attempts: 0,
    context: [],
    files: [],
    usage: { billableTokens: null, wallclockMs: null, costUsd: null },
    ...overrides,
  };
}

export function job(id: string, overrides: Partial<JobSnapshot> = {}): JobSnapshot {
  return {
    id,
    needs: [],
    on: 'success',
    context: [],
    inputs: [],
    outputDeclared: false,
    steps: [],
    usage: { billableTokens: 0, wallclockMs: 0, costUsd: null },
    ...overrides,
  };
}

export function snapshot(overrides: Partial<RunSnapshot> = {}): RunSnapshot {
  return {
    runId: '20260101-000000-ab12cd',
    projectKey: 'proj',
    pipeline: 'demo',
    status: 'running',
    jobs: [],
    graph: { nodes: [], edges: [], columns: 0 },
    swept: false,
    filesGone: false,
    ...overrides,
  };
}

export const AWAITING = {
  wait_id: 'w1',
  job: 'gate',
  step: 'ask',
  outcomes: {
    approve: { effect: 'continue' as const, label: 'Approve' },
    deny: { effect: 'reject' as const, label: 'Reject' },
    redo: { effect: 'restart' as const, label: 'Redo' },
  },
  prompt: 'Apply the change?',
  since: '2026-01-01T00:00:00.000Z',
  restart_targets: [{ from: 'prep/build', scope: 'step' as const, label: 'Build the change again' }],
};
