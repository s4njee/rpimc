import { describe, expect, it } from 'vitest';
import type { SeriesCard } from '../api/generated/SeriesCard';
import { airing } from './SeriesDetailPage';
import { view } from './SeriesPage';

const card = (id: number, title: string, extra: Partial<SeriesCard> = {}): SeriesCard => ({
  id,
  title,
  sort_title: title.toLowerCase(),
  year: null,
  added_at: id,
  has_poster: false,
  match_state: 'matched',
  format: 'TV',
  episodes: 12,
  unwatched: 12,
  last_played: null,
  alternate_titles: [],
  ...extra,
});

describe('series grid', () => {
  it('filters anime films by format', () => {
    const all = [card(1, 'Frieren'), card(2, 'Your Name', { format: 'MOVIE', episodes: 1 }), card(3, 'Akira', { format: 'MOVIE' })];
    expect(view(all, 'films', 'title').map((s) => s.title)).toEqual(['Akira', 'Your Name']);
    expect(view(all, 'all', 'title')).toHaveLength(3);
  });
});

describe('airing', () => {
  const now = Date.UTC(2026, 10, 4);
  it('names the next episode while it is still ahead', () => {
    const at = now / 1000 + 3 * 86400;
    expect(airing({ next_episode: 13, next_airing_at: at }, now)).toMatch(/^Episode 13 · /);
    expect(airing({ next_episode: null, next_airing_at: at }, now)).not.toContain('Episode');
  });
  it('says nothing once it has aired or when nothing is scheduled', () => {
    expect(airing({ next_episode: 13, next_airing_at: now / 1000 - 60 }, now)).toBeNull();
    expect(airing({ next_episode: null, next_airing_at: null }, now)).toBeNull();
  });
});

import { candidateMeta } from './SeriesDetailPage';

describe('fix-match candidates', () => {
  it('describe format, size and the other name', () => {
    const c = { id: 1, title: 'ERASED', original_title: 'Boku dake ga Inai Machi', year: 2016, format: 'TV', episodes: 12, poster_url: null };
    expect(candidateMeta(c)).toBe('2016 · TV · 12 episodes · Boku dake ga Inai Machi');
    expect(candidateMeta({ ...c, format: 'MOVIE', episodes: 1, original_title: 'ERASED' })).toBe('2016 · Film');
    expect(candidateMeta({ ...c, format: null, episodes: null, year: null, original_title: 'ERASED' })).toBe('');
  });
});
