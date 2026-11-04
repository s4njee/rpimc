import type { Event } from './generated/Event';
import type { Health } from './generated/Health';
import type { MovieCard } from './generated/MovieCard';
import type { PlayResponse } from './generated/PlayResponse';
import type { ReadyReport } from './generated/ReadyReport';

/** The server's error body, surfaced with its message. */
export class ApiError extends Error {}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, init);
  if (!res.ok) {
    const body = await res.json().catch(() => ({}));
    throw new ApiError(body.error ?? `${path}: ${res.status}`);
  }
  return res.status === 204 || res.status === 202 ? (undefined as T) : (res.json() as Promise<T>);
}

const post = <T>(path: string, body: unknown = {}) =>
  request<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });

export const api = {
  health: () => request<Health>('/api/health'),
  movies: () => request<MovieCard[]>('/api/movies'),
  posterUrl: (id: number) => `/api/movies/${id}/poster`,
  play: (id: number, fromStart: boolean) => post<PlayResponse>(`/api/movies/${id}/play`, { from_start: fromStart }),
  stop: () => post<void>('/api/player/stop'),
  setWatched: (id: number, watched: boolean) => post<void>(`/api/movies/${id}/watched`, { watched }),
  rescan: () => post<void>('/api/library/scan'),
  /** Tells the backend the page is up; the HDR handoff waits on this. */
  ready: (report: ReadyReport) => post('/api/ui/ready', report),
  bench: (result: unknown) => post('/api/bench', result),
};

/** Server events, reconnecting with backoff; the backend restarts on deploys. */
export function subscribe(onEvent: (e: Event) => void, onConnect: () => void): () => void {
  let socket: WebSocket | null = null;
  let closed = false;
  let delay = 500;
  const connect = () => {
    socket = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/events`);
    socket.onopen = () => {
      delay = 500;
      onConnect();
    };
    socket.onmessage = (msg) => onEvent(JSON.parse(msg.data) as Event);
    socket.onclose = () => {
      if (closed) return;
      setTimeout(connect, delay);
      delay = Math.min(delay * 2, 10_000);
    };
  };
  connect();
  return () => {
    closed = true;
    socket?.close();
  };
}
