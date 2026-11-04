import { describe, expect, it } from 'vitest';
import type { MovieCard } from '../api/generated/MovieCard';
import { badges, clock, progress, ratingLabel, runtime, versionLabel, view } from './model';

const card = (over: Partial<MovieCard>): MovieCard => ({
  id: 1,
  title: 'T',
  sort_title: 't',
  year: 2000,
  added_at: 0,
  has_poster: false,
  match_state: 'matched',
  height: 1080,
  hdr: null,
  duration_s: 6000,
  position_s: 0,
  watched: false,
  ...over,
});

describe('view', () => {
  const movies = [
    card({ id: 1, sort_title: 'matrix', year: 1999, added_at: 5, height: 2160, hdr: 'hdr10' }),
    card({ id: 2, sort_title: 'arrival', year: 2016, added_at: 9, watched: true }),
    card({ id: 3, sort_title: 'heat', year: 1995, added_at: 1 }),
  ];
  const ids = (list: MovieCard[]) => list.map((m) => m.id);

  it('sorts', () => {
    expect(ids(view(movies, 'all', 'title'))).toEqual([2, 3, 1]);
    expect(ids(view(movies, 'all', 'year'))).toEqual([2, 1, 3]);
    expect(ids(view(movies, 'all', 'added'))).toEqual([2, 1, 3]);
  });

  it('filters', () => {
    expect(ids(view(movies, 'unwatched', 'title'))).toEqual([3, 1]);
    expect(ids(view(movies, '4k', 'title'))).toEqual([1]);
    expect(ids(view(movies, 'hdr', 'title'))).toEqual([1]);
    expect(ids(view(movies, 'unmatched', 'title'))).toEqual([]);
  });

  it('does not reorder the input', () => {
    view(movies, 'all', 'title');
    expect(ids(movies)).toEqual([1, 2, 3]);
  });
});

describe('cards', () => {
  it('badges resolution and dynamic range', () => {
    expect(badges(card({ height: 2160, hdr: 'dv8' }))).toEqual(['4K', 'DV']);
    expect(badges(card({ hdr: 'hlg' }))).toEqual(['HLG']);
    expect(badges(card({}))).toEqual([]);
  });

  it('shows progress only for an unfinished film', () => {
    expect(progress(card({ position_s: 1500 }))).toBe(0.25);
    expect(progress(card({ position_s: 1500, watched: true }))).toBeNull();
    expect(progress(card({}))).toBeNull();
  });

  it('formats clock times', () => {
    expect(clock(3733)).toBe('1:02:13');
    expect(clock(75)).toBe('1:15');
  });
});

describe('detail helpers', () => {
  it('formats runtimes', () => {
    expect(runtime(170)).toBe('2h 50m');
    expect(runtime(120)).toBe('2h');
    expect(runtime(45)).toBe('45m');
  });

  it('labels ratings and versions', () => {
    expect(ratingLabel('imdb', 8.3)).toBe('IMDb 8.3');
    expect(ratingLabel('rotten_tomatoes', 88)).toBe('Rotten Tomatoes 88%');
    const file = (height: number, hdr: string | null, edition: string | null) =>
      ({ edition, part: 0, probe: { video: { height, hdr } } });
    expect(versionLabel(file(2160, 'hdr10', 'Final Cut'))).toBe('4K HDR10 · Final Cut');
    expect(versionLabel(file(1080, null, null))).toBe('1080p');
    expect(versionLabel(file(2160, 'dv8', null))).toBe('4K Dolby Vision');
  });
});
