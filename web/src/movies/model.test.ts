import { describe, expect, it } from 'vitest';
import type { MovieCard } from '../api/generated/MovieCard';
import { badges, clock, progress, ratingLabel, runtime, titleInitial, versionLabel, view } from './model';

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
  genres: [],
  rating: null,
  last_played: null,
  ...over,
});

describe('view', () => {
  const movies = [
    card({ id: 1, sort_title: 'matrix', year: 1999, added_at: 5, height: 2160, hdr: 'hdr10', genres: ['Science Fiction'], rating: 8.7 }),
    card({ id: 2, sort_title: 'arrival', year: 2016, added_at: 9, watched: true, genres: ['Science Fiction'], rating: 8 }),
    card({ id: 3, sort_title: 'heat', year: 1995, added_at: 1 }),
  ];
  const ids = (list: MovieCard[]) => list.map((m) => m.id);

  it('sorts', () => {
    expect(ids(view(movies, 'all', 'title'))).toEqual([2, 3, 1]);
    expect(ids(view(movies, 'all', 'year'))).toEqual([2, 1, 3]);
    expect(ids(view(movies, 'all', 'added'))).toEqual([2, 1, 3]);
    expect(ids(view(movies, 'all', 'rating'))).toEqual([1, 2, 3]);
  });

  it('filters', () => {
    expect(ids(view(movies, 'unwatched', 'title'))).toEqual([3, 1]);
    expect(ids(view(movies, '4k', 'title'))).toEqual([1]);
    expect(ids(view(movies, 'hdr', 'title'))).toEqual([1]);
    expect(ids(view(movies, 'unmatched', 'title'))).toEqual([]);
    expect(ids(view(movies, 'unwatched', 'title', 'Science Fiction'))).toEqual([1]);
  });

  it('does not reorder the input', () => {
    view(movies, 'all', 'title');
    expect(ids(movies)).toEqual([1, 2, 3]);
  });

  it('groups accented and non-letter initials for the title jump', () => {
    expect(titleInitial('Été')).toBe('E');
    expect(titleInitial('2046')).toBe('#');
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

import { episodeCode, seasonLabel } from '../series/SeriesDetailPage';
import { view as seriesView } from '../series/SeriesPage';

describe('series helpers', () => {
  const ep = (over: object) => ({ id: 1, season: null, episode: null, episode_end: null, title: null, overview: null, air_date: null, has_still: false, runtime_min: null, duration_s: null, position_s: 0, watched: false, height: null, hdr: null, ...over });
  it('codes episodes', () => {
    expect(episodeCode(ep({ season: 2, episode: 5 }))).toBe('S02E05');
    expect(episodeCode(ep({ season: 1, episode: 3, episode_end: 4 }))).toBe('S01E03–04');
    expect(episodeCode(ep({ episode: 13 }))).toBe('13');
    expect(episodeCode(ep({ air_date: '2005-07-27' }))).toBe('2005-07-27');
    expect(seasonLabel(null)).toBe('Episodes');
    expect(seasonLabel(0)).toBe('Specials');
  });

  it('puts shows in progress first for Next up', () => {
    const s = (id: number, last_played: number | null, unwatched: number) =>
      ({ id, title: `T${id}`, sort_title: `t${id}`, year: null, added_at: id, has_poster: false, match_state: 'pending', format: null, episodes: 10, unwatched, last_played, alternate_titles: [] });
    const ids = seriesView([s(1, null, 10), s(2, 100, 3), s(3, 200, 0), s(4, 50, 5)], 'all', 'next').map((x) => x.id);
    expect(ids).toEqual([2, 4, 3, 1]);
  });
});
