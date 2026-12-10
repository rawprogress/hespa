/**
 * Pure reducers for the routine run history (`job_runs` / `job_run_updated` frames):
 * newest first, capped at `MAX_JOB_RUNS`.
 */
import type { JobRun } from "./types";

export const MAX_JOB_RUNS = 100;

function newestFirst(runs: JobRun[]): JobRun[] {
  return runs
    .sort((a, b) => new Date(b.started_at).getTime() - new Date(a.started_at).getTime())
    .slice(0, MAX_JOB_RUNS);
}

/**
 * `job_runs`: with a `jobId` the runs of that routine are replaced and the others kept;
 * without one the whole history is replaced.
 */
export function mergeJobRuns(prev: JobRun[], runs: JobRun[], jobId: string | null | undefined): JobRun[] {
  if (!jobId) return runs;
  const others = prev.filter((r) => r.job_id !== jobId);
  return newestFirst([...runs, ...others]);
}

/** `job_run_updated`: replaces the run in place or adds it, then re-sorts. */
export function upsertJobRun(prev: JobRun[], run: JobRun): JobRun[] {
  const exists = prev.some((r) => r.id === run.id);
  const next = exists ? prev.map((r) => (r.id === run.id ? run : r)) : [run, ...prev];
  return newestFirst(next);
}
