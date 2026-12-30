import type { Event } from './generated/Event';
import type { Folder } from './generated/Folder';
import type { ContinuingEpisode } from './generated/ContinuingEpisode';
import type { GameCard } from './generated/GameCard';
import type { Health } from './generated/Health';
import type { MatchCandidate } from './generated/MatchCandidate';
import type { MatchResponse } from './generated/MatchResponse';
import type { MovieCard } from './generated/MovieCard';
import type { MovieDetail } from './generated/MovieDetail';
import type { PlayResponse } from './generated/PlayResponse';
import type { ReadyReport } from './generated/ReadyReport';
import type { SeriesCard } from './generated/SeriesCard';
import type { SeriesCandidate } from './generated/SeriesCandidate';
import type { SeriesDetail } from './generated/SeriesDetail';
import type { SeriesMatchResponse } from './generated/SeriesMatchResponse';
import type { ShareList } from './generated/ShareList';
import type { Source } from './generated/Source';
import type { SourceKind } from './generated/SourceKind';
import type { Preferences } from './generated/Preferences';
import type { StreetlightStatus } from './generated/StreetlightStatus';
import type { SettingsView } from './generated/SettingsView';
import type { PhonePairing } from './generated/PhonePairing';

/** The server's error body, surfaced with its message. */
export class ApiError extends Error {
  constructor(message: string, readonly status: number) { super(message); }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, init);
  if (!res.ok) {
    const body = await res.json().catch(() => ({}));
    throw new ApiError(body.error ?? `${path}: ${res.status}`, res.status);
  }
  return res.status === 204 || res.status === 202 ? (undefined as T) : (res.json() as Promise<T>);
}

const post = <T>(path: string, body: unknown = {}) =>
  request<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });

const accent = () => getComputedStyle(document.documentElement).getPropertyValue('--accent-text').trim();

export const api = {
  health: () => request<Health>('/api/health'),
  movies: () => request<MovieCard[]>('/api/movies'),
  continuingEpisodes: () => request<ContinuingEpisode[]>('/api/library/continuing-episodes'),
  movie: (id: number) => request<MovieDetail>(`/api/movies/${id}`),
  posterUrl: (id: number) => `/api/movies/${id}/poster`,
  backdropUrl: (id: number) => `/api/movies/${id}/backdrop`,
  logoUrl: (id: number) => `/api/movies/${id}/logo`,
  play: (id: number, fromStart: boolean, fileId: number | null = null) =>
    post<PlayResponse>(`/api/movies/${id}/play`, { from_start: fromStart, file_id: fileId, accent: accent() }),
  stop: () => post<void>('/api/player/stop'),
  setWatched: (id: number, watched: boolean) => post<void>(`/api/movies/${id}/watched`, { watched }),
  candidates: (id: number, q?: string, year?: number) => {
    const params = new URLSearchParams();
    if (q) params.set('q', q);
    if (year) params.set('year', String(year));
    return request<MatchCandidate[]>(`/api/movies/${id}/candidates?${params}`);
  },
  match: (id: number, tmdbId: number) => post<MatchResponse>(`/api/movies/${id}/match`, { tmdb_id: tmdbId }),
  refresh: (id: number) => post<void>(`/api/movies/${id}/refresh`),
  rescan: () => post<void>('/api/library/scan'),
  sources: () => request<Source[]>('/api/library/sources'),
  artSize: () => request<number>('/api/library/art-size'),
  recentErrors: () => request<string[]>('/api/diagnostics/errors'),
  settings: () => request<SettingsView>('/api/settings'),
  savePreferences: (body: Preferences) => post<void>('/api/settings', body),
  saveKeys: (body: { tmdb?: string; omdb?: string }) => post<void>('/api/settings/keys', body),
  pairPhone: () => post<PhonePairing>('/api/settings/phone'),
  restart: () => post<void>('/api/settings/restart'),
  addSource: (body: { name: string; path: string; kind: SourceKind }) => post<void>('/api/library/sources', body),
  disableSource: (id: number) => post<void>(`/api/library/sources/${id}/disable`),
  series: (kind: 'shows' | 'anime') => request<SeriesCard[]>(`/api/${kind}`),
  seriesDetail: (id: number) => request<SeriesDetail>(`/api/series/${id}`),
  seriesPosterUrl: (id: number) => `/api/series/${id}/poster`,
  seriesBackdropUrl: (id: number) => `/api/series/${id}/backdrop`,
  seriesLogoUrl: (id: number) => `/api/series/${id}/logo`,
  refreshSeries: (id: number) => post<void>(`/api/series/${id}/refresh`, {}),
  episodeStillUrl: (id: number) => `/api/episodes/${id}/still`,
  seriesCandidates: (id: number, q?: string, year?: number) => {
    const params = new URLSearchParams();
    if (q) params.set('q', q);
    if (year) params.set('year', String(year));
    return request<SeriesCandidate[]>(`/api/series/${id}/candidates?${params}`);
  },
  matchSeries: (id: number, providerId: number) =>
    post<SeriesMatchResponse>(`/api/series/${id}/match`, { id: providerId }),
  playEpisode: (id: number, fromStart: boolean) =>
    post<PlayResponse>(`/api/episodes/${id}/play`, { from_start: fromStart, file_id: null, accent: accent() }),
  setEpisodeWatched: (id: number, watched: boolean) => post<void>(`/api/episodes/${id}/watched`, { watched }),
  games: () => request<GameCard[]>('/api/games'),
  playGame: (id: number) => post<void>(`/api/games/${id}/play`),
  shares: () => request<ShareList>('/api/files/shares'),
  searchShares: () => post<void>('/api/files/search'),
  folder: (share: string, path: string) => request<Folder>(`/api/files/list?${new URLSearchParams({ share, path })}`),
  playFile: (share: string, path: string, fromStart: boolean) =>
    post<PlayResponse>('/api/files/play', { share, path, from_start: fromStart }),
  setFileWatched: (share: string, path: string, watched: boolean) =>
    post<void>('/api/files/watched', { share, path, watched }),
  streetlight: () => request<StreetlightStatus>('/api/streetlight'),
  openStreetlight: () => post<void>('/api/streetlight/open'),
  /** Tells the backend the page is up; the HDR handoff waits on this. */
  ready: (report: ReadyReport) => post('/api/ui/ready', report),
  bench: (result: unknown) => post('/api/bench', result),
};

type Listener = (e: Event) => void;
const listeners = new Set<Listener>();
const connectListeners = new Set<() => void>();
let socket: WebSocket | null = null;

/**
 * Server events. One socket for the page, shared by every screen, which
 * reconnects with backoff (the backend restarts on deploys); `onConnect`
 * runs after each (re)connect so a screen can refetch what it missed.
 */
export function subscribe(onEvent: Listener, onConnect: () => void = () => {}): () => void {
  listeners.add(onEvent);
  connectListeners.add(onConnect);
  if (!socket) connect(500);
  return () => {
    listeners.delete(onEvent);
    connectListeners.delete(onConnect);
  };
}

function connect(delay: number) {
  socket = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/events`);
  socket.onopen = () => {
    delay = 500;
    connectListeners.forEach((fn) => fn());
  };
  socket.onmessage = (msg) => {
    const event = JSON.parse(msg.data) as Event;
    listeners.forEach((fn) => fn(event));
  };
  socket.onclose = () => {
    setTimeout(() => connect(Math.min(delay * 2, 10_000)), delay);
  };
}
