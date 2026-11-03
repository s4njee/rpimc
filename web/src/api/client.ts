import type { Health } from './generated/Health';
import type { ReadyReport } from './generated/ReadyReport';

async function get<T>(path: string): Promise<T> {
  const res = await fetch(path);
  if (!res.ok) throw new Error(`${path}: ${res.status}`);
  return res.json() as Promise<T>;
}

async function post<T>(path: string, body: unknown): Promise<T> {
  const res = await fetch(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!res.ok) throw new Error(`${path}: ${res.status}`);
  return res.json() as Promise<T>;
}

export const api = {
  health: () => get<Health>('/api/health'),
  /** Tells the backend the page is up; the HDR handoff waits on this. */
  ready: (report: ReadyReport) => post('/api/ui/ready', report),
  bench: (result: unknown) => post('/api/bench', result),
};
