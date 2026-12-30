import type { MovieCard } from '../api/generated/MovieCard';

export type Sort = 'title' | 'year' | 'added' | 'rating';
export type Filter = 'all' | 'unwatched' | '4k' | 'hdr' | 'unmatched';

export const SORT_LABELS: Record<Sort, string> = { title: 'A–Z', year: 'Year', added: 'Recently added', rating: 'Rating' };
export const FILTER_LABELS: Record<Filter, string> = {
  all: 'All',
  unwatched: 'Unwatched',
  '4k': '4K',
  hdr: 'HDR',
  unmatched: 'Unmatched',
};

const is4k = (m: MovieCard) => (m.height ?? 0) >= 2000;

export function view(movies: MovieCard[], filter: Filter, sort: Sort, genre?: string): MovieCard[] {
  const kept = movies.filter((m) => {
    if (genre && !m.genres.includes(genre)) return false;
    switch (filter) {
      case 'unwatched': return !m.watched;
      case '4k': return is4k(m);
      case 'hdr': return m.hdr !== null;
      case 'unmatched': return m.match_state === 'unmatched';
      default: return true;
    }
  });
  const byTitle = (a: MovieCard, b: MovieCard) => a.sort_title.localeCompare(b.sort_title) || (a.year ?? 0) - (b.year ?? 0);
  switch (sort) {
    case 'title':
      return kept.sort(byTitle);
    case 'year':
      return kept.sort((a, b) => (b.year ?? 0) - (a.year ?? 0) || byTitle(a, b));
    case 'added':
      return kept.sort((a, b) => b.added_at - a.added_at || byTitle(a, b));
    case 'rating':
      return kept.sort((a, b) => (b.rating ?? -1) - (a.rating ?? -1) || byTitle(a, b));
  }
}

export function titleInitial(title: string): string {
  const first = title.normalize('NFD').replace(/\p{Mark}/gu, '').trim().charAt(0).toUpperCase();
  return /^[A-Z]$/.test(first) ? first : '#';
}

/** Short badges for a card: resolution and dynamic range. */
export function badges(m: MovieCard): string[] {
  const out: string[] = [];
  if (is4k(m)) out.push('4K');
  if (m.hdr) out.push(m.hdr.startsWith('dv') ? 'DV' : m.hdr === 'hlg' ? 'HLG' : 'HDR');
  return out;
}

/** Share watched, for the resume bar; null when there is nothing to resume. */
export function progress(m: MovieCard): number | null {
  if (m.watched || m.position_s <= 0 || !m.duration_s) return null;
  return Math.min(1, m.position_s / m.duration_s);
}

export function clock(seconds: number): string {
  const s = Math.floor(seconds);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const pad = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

/** Synthetic cards (`?fake=N`) for benchmarking without a library. */
export function fakeMovies(count: number): MovieCard[] {
  const a = ['Silent', 'Last', 'Hollow', 'Crimson', 'Northern', 'Paper', 'Glass', 'Distant'];
  const b = ['Harbor', 'Signal', 'Garden', 'Frontier', 'Engine', 'Orchard', 'Station', 'Tide'];
  return Array.from({ length: count }, (_, i) => {
    const title = `The ${a[i % 8]} ${b[(i * 3 + (i >> 3)) % 8]}`;
    return {
      id: -1 - i,
      title,
      sort_title: title.slice(4).toLowerCase(),
      year: 1968 + ((i * 7) % 57),
      added_at: i,
      has_poster: false,
      match_state: 'matched',
      height: i % 3 === 0 ? 2160 : 1080,
      hdr: i % 5 === 0 ? 'hdr10' : null,
      duration_s: 6000,
      position_s: i % 7 === 0 ? 1800 : 0,
      watched: i % 11 === 0,
      genres: [],
      rating: null,
      last_played: null,
    };
  });
}

/** "2h 50m" from minutes. */
export function runtime(minutes: number): string {
  const h = Math.floor(minutes / 60);
  const m = Math.round(minutes % 60);
  return h > 0 ? (m > 0 ? `${h}h ${m}m` : `${h}h`) : `${m}m`;
}

const RATING_LABELS: Record<string, (v: number) => string> = {
  imdb: (v) => `IMDb ${v.toFixed(1)}`,
  rotten_tomatoes: (v) => `Rotten Tomatoes ${Math.round(v)}%`,
  metacritic: (v) => `Metacritic ${Math.round(v)}`,
  tmdb: (v) => `TMDB ${v.toFixed(1)}`,
};

export function ratingLabel(source: string, value: number): string {
  return (RATING_LABELS[source] ?? ((v: number) => `${source} ${v}`))(value);
}

interface VersionLike {
  edition: string | null;
  part: number;
  probe: { video: { height: number; hdr: string | null } | null } | null;
}

/** "2160p HDR10 · Final Cut", for the version picker. */
export function versionLabel(f: VersionLike): string {
  const v = f.probe?.video;
  const parts: string[] = [];
  if (v) parts.push(`${v.height >= 2000 ? '4K' : `${v.height}p`}${v.hdr ? ` ${v.hdr.startsWith('dv') ? 'Dolby Vision' : v.hdr.toUpperCase()}` : ''}`);
  if (f.edition) parts.push(f.edition);
  if (f.part > 0) parts.push(`part ${f.part}`);
  return parts.join(' · ') || 'Version';
}
