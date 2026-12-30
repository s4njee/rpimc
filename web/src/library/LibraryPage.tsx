import { For, Show, batch, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { ContinuingEpisode } from '../api/generated/ContinuingEpisode';
import type { MovieCard } from '../api/generated/MovieCard';
import type { SeriesCard } from '../api/generated/SeriesCard';
import type { SourceKind } from '../api/generated/SourceKind';
import { clock } from '../movies/model';
import { nav, onFocus, trap } from '../ui';
import { nearbyIndex, storedView } from '../viewState';

import { EmptyLibrary } from './EmptyLibrary';
import type { SourceStatus } from './sourceStatus';

export type MediaSection = 'movies' | 'shows' | 'anime';
type ShelfPlace = { shelf: string; key: string; index: number; scroll: number; top?: number };
export type Selection = { section: MediaSection; id: number; episodeId?: number; fixMatch?: boolean; origin?: ShelfPlace };

type Card = {
  selection: Selection;
  title: string;
  meta?: string;
  poster?: string;
  lastPlayed?: number;
};

const LETTERS = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ', ...'0123456789'];
const KANA = [...'あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをんー'];
const toSearch = (title: string) => title.normalize('NFKC').toLocaleLowerCase().trim();
const latinFold = (title: string) =>
  toSearch(title).normalize('NFD').replace(/(\p{Script=Latin})\p{Mark}+/gu, '$1');

export function matchesTitle(titles: string[], query: string): boolean {
  const words = latinFold(query).split(/\s+/).filter(Boolean);
  return words.length > 0 && titles.some((title) => {
    const normalized = latinFold(title);
    return words.every((word) => normalized.includes(word));
  });
}

function movie(m: MovieCard): Card {
  return {
    selection: { section: 'movies', id: m.id },
    title: m.title,
    meta: m.year?.toString(),
    poster: m.has_poster ? api.posterUrl(m.id) : undefined,
  };
}

function series(s: SeriesCard, section: 'shows' | 'anime'): Card {
  return {
    selection: { section, id: s.id },
    title: s.title,
    meta: s.format === 'MOVIE' ? 'Film' : s.year?.toString(),
    poster: s.has_poster ? api.seriesPosterUrl(s.id) : undefined,
  };
}

function episode(e: ContinuingEpisode): Card {
  const code = e.episode === null ? undefined : e.season === null ? `Episode ${e.episode}` : `S${e.season} · E${e.episode}`;
  return {
    selection: { section: e.kind === 'anime' ? 'anime' : 'shows', id: e.series_id, episodeId: e.id },
    title: e.series_title,
    meta: [e.title ?? code, clock(e.position_s)].filter(Boolean).join(' · '),
    poster: e.has_poster ? api.seriesPosterUrl(e.series_id) : undefined,
    lastPlayed: e.last_played,
  };
}

const byAdded = <T extends { added_at: number }>(items: T[]) =>
  [...items].sort((a, b) => b.added_at - a.added_at).slice(0, 8);

function selectionKey(s: Selection): string {
  return `${s.section}-${s.id}-${s.episodeId ?? ''}`;
}

function shelfPlace(el: HTMLElement, page: HTMLElement): ShelfPlace | undefined {
  const shelf = el.closest<HTMLElement>('[data-shelf]')?.dataset.shelf;
  const key = el.dataset.selection;
  if (!shelf || !key) return;
  const scroll = page.scrollTop;
  const top = el.getBoundingClientRect().top - page.getBoundingClientRect().top + scroll;
  return { shelf, key, index: Number(el.dataset.shelfIndex ?? 0), scroll, top };
}

export function LibraryPage(props: {
  mode: 'home' | 'search';
  hidden: boolean;
  sourceStatus: SourceStatus;
  onSetup: (kind: SourceKind) => void;
  onOpen: (selection: Selection) => void;
  ref: (focus: (s: Selection) => void) => void;
}) {
  const [movies, setMovies] = createSignal<MovieCard[]>([]);
  const [shows, setShows] = createSignal<SeriesCard[]>([]);
  const [anime, setAnime] = createSignal<SeriesCard[]>([]);
  const [episodes, setEpisodes] = createSignal<ContinuingEpisode[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [failure, setFailure] = createSignal(false);
  const [query, setQuery] = storedView('search.query', '');
  const [kana, setKana] = storedView('search.kana', false);
  const [place, setPlace] = storedView<ShelfPlace | null>(`${props.mode}.shelf`, null);
  let page!: HTMLElement;
  let timer = 0;
  let disposed = false;
  let request = 0;
  let pending: (() => void) | undefined;

  function restore(saved: ShelfPlace | null | undefined, key?: string) {
    const requestedFrom = nav.current;
    const focus = () => {
      if (disposed || props.hidden || trap()) return;
      if (nav.current !== requestedFrom && nav.available(nav.current) && !nav.current.closest('.rail')) return;
      const all = Array.from(page.querySelectorAll<HTMLElement>('[data-selection]'));
      const shelf = saved ? all.filter((el) => el.closest<HTMLElement>('[data-shelf]')?.dataset.shelf === saved.shelf) : [];
      const wanted = key ?? saved?.key;
      if (saved) page.scrollTop = saved.scroll;
      const index = nearbyIndex(shelf, (el) => el.dataset.selection === wanted, saved?.index ?? 0);
      const matching = all.filter((el) => el.dataset.selection === wanted);
      const candidates = matching.length ? matching : all;
      let nearest = candidates[0];
      if (index < 0 && saved?.top !== undefined) {
        const top = saved.top + page.getBoundingClientRect().top - page.scrollTop;
        let distance = Infinity;
        for (const candidate of candidates) {
          const next = Math.abs(candidate.getBoundingClientRect().top - top);
          if (next < distance) {
            nearest = candidate;
            distance = next;
          }
        }
      }
      const target = shelf[index] ?? nearest ?? page.querySelector<HTMLElement>('[data-focusable]');
      nav.focus(target);
    };
    if (loading()) pending = focus;
    else queueMicrotask(focus);
  }

  function open(selection: Selection, card: HTMLElement) {
    nav.focus(card);
    props.onOpen({ ...selection, origin: shelfPlace(card, page) });
  }

  async function refresh() {
    const id = ++request;
    try {
      const [m, s, a, e] = await Promise.all([
        api.movies(), api.series('shows'), api.series('anime'),
        props.mode === 'home' ? api.continuingEpisodes() : Promise.resolve([]),
      ]);
      if (disposed || id !== request) return;
      const focused = nav.current;
      const previous = focused && page.contains(focused) ? shelfPlace(focused, page) : undefined;
      batch(() => {
        setMovies(m);
        setShows(s);
        setAnime(a);
        setEpisodes(e);
        setFailure(false);
        setLoading(false);
      });
      const queued = pending;
      pending = undefined;
      if (queued) queueMicrotask(queued);
      else if (previous) queueMicrotask(() => {
        if (nav.current === focused && !nav.available(focused)) restore(previous);
      });
    } catch {
      if (!disposed && id === request) setFailure(true);
    } finally {
      if (!disposed && id === request) setLoading(false);
    }
  }

  onMount(() => {
    props.ref((selection) => restore(selection.origin ?? place(), selectionKey(selection)));
    if (!props.hidden && place()) restore(place());
    void refresh();
    const unsubscribe = subscribe((event) => {
      if (event.type === 'library' || event.type === 'scanned' || event.type === 'player' && event.status.state === 'idle') {
        clearTimeout(timer);
        timer = window.setTimeout(refresh, 400);
      }
    }, refresh);
    const stopFocus = onFocus((el) => {
      if (!page.contains(el)) return;
      el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      const saved = shelfPlace(el, page);
      if (saved) setPlace(saved);
    });
    onCleanup(() => {
      disposed = true;
      clearTimeout(timer);
      unsubscribe();
      stopFocus();
    });
  });

  const featured = createMemo(() => movies().find((m) => m.rating !== null && m.has_poster) ?? movies()[0]);
  const continuing = createMemo(() => [
    ...movies().filter((m) => !m.watched && m.position_s >= 30)
      .map((m) => ({ ...movie(m), meta: clock(m.position_s), lastPlayed: m.last_played ?? 0 })),
    ...episodes().map(episode),
  ].sort((a, b) => (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0)).slice(0, 8));
  const next = createMemo(() => [
    ...shows().map((s) => ({ row: s, section: 'shows' as const })),
    ...anime().map((s) => ({ row: s, section: 'anime' as const })),
  ].filter(({ row }) => row.unwatched && row.format !== 'MOVIE')
    .sort((a, b) => (b.row.last_played ?? 0) - (a.row.last_played ?? 0) || b.row.added_at - a.row.added_at)
    .slice(0, 8).map(({ row, section }) => series(row, section)));

  const results = createMemo(() => {
    const text = query();
    return [
      { title: 'Movies', items: movies().filter((m) => matchesTitle([m.title], text)).map(movie) },
      { title: 'TV Shows', items: shows().filter((s) => matchesTitle([s.title, ...s.alternate_titles], text)).map((s) => series(s, 'shows')) },
      { title: 'Anime', items: anime().filter((s) => matchesTitle([s.title, ...s.alternate_titles], text)).map((s) => series(s, 'anime')) },
    ];
  });

  return (
    <main class="page library-page" style={{ display: props.hidden ? 'none' : undefined }} ref={page}>
      <h1>{props.mode === 'home' ? 'Home' : 'Search'}</h1>
      <Show when={loading()}><p class="sub">Loading library…</p></Show>
      <Show when={failure()}><p class="sub">Library unavailable. Reconnecting…</p></Show>
      <Show when={props.mode === 'search'}>
        <div class="search-controls" data-region="grid">
          <input class="search-input" data-focusable aria-label="Search titles" placeholder="Search titles" maxLength={120} value={query()} onInput={(e) => setQuery(e.currentTarget.value)} />
          <div class="search-keys">
            <For each={kana() ? KANA : LETTERS}>
              {(key) => <Key label={key} act={() => setQuery((s) => (s + key).slice(0, 120))} />}
            </For>
          </div>
          <div class="search-actions">
            <Key label="Space" act={() => setQuery((s) => (s + ' ').slice(0, 120))} />
            <Key label="Delete" act={() => setQuery((s) => Array.from(s).slice(0, -1).join(''))} />
            <Key label="Clear" act={() => setQuery('')} />
            <Key label={kana() ? 'ABC' : 'かな'} act={() => setKana(!kana())} />
          </div>
        </div>
        <Show when={query().trim() && !loading()}>
          <For each={['movies', 'shows', 'anime']}>{(id, i) => (
            <Shelf id={id} title={results()[i()].title} items={results()[i()].items} open={open} />
          )}</For>
          <Show when={results().every((group) => !group.items.length)}><p class="sub">No titles found.</p></Show>
        </Show>
      </Show>
      <Show when={props.mode === 'home'}>
        <Show when={featured()}>
          {(m) => (
            <button type="button" class="home-featured" data-shelf="featured" data-region="grid" data-focusable data-action="View details" data-selection={selectionKey(movie(m()).selection)}
              onClick={(e) => open(movie(m()).selection, e.currentTarget)} on:activate={(e) => open(movie(m()).selection, e.currentTarget)}>
              <img src={api.backdropUrl(m().id)} alt="" onError={(event) => { event.currentTarget.hidden = true; }} />
              <span>{m().title}</span>
            </button>
          )}
        </Show>
        <Shelf id="continue" title="Continue watching" items={continuing()} open={open} />
        <Shelf id="next" title="Next up" items={next()} open={open} />
        <Shelf id="movies" title="Recently added movies" items={byAdded(movies()).map(movie)} open={open} />
        <Shelf id="shows" title="Recently added shows" items={byAdded(shows()).map((s) => series(s, 'shows'))} open={open} />
        <Shelf id="anime" title="Recently added anime" items={byAdded(anime()).map((s) => series(s, 'anime'))} open={open} />
        <Show when={!loading() && !failure() && !movies().length && !shows().length && !anime().length}>
          <EmptyLibrary status={props.sourceStatus} onSetup={props.onSetup} />
        </Show>
      </Show>
    </main>
  );
}

function Key(props: { label: string; act: () => void }) {
  return <button type="button" class="chip" data-focusable onClick={props.act} on:activate={props.act}>{props.label}</button>;
}

function Shelf(props: { id: string; title: string; items: Card[]; open: (selection: Selection, element: HTMLElement) => void }) {
  const byKey = createMemo(() => new Map(props.items.map((card) => [selectionKey(card.selection), card])));
  return (
    <Show when={props.items.length}>
      <section class="library-shelf" data-shelf={props.id} data-region={props.title} data-exit-left="rail">
        <h2>{props.title}</h2>
        <div class="shelf-cards">
          <For each={[...byKey().keys()]}>{(key, index) => {
            const initial = byKey().get(key)!;
            const card = () => byKey().get(key) ?? initial;
            return (
              <button type="button" class="shelf-card" data-focusable data-action="View details" data-selection={key} data-shelf-index={index()}
                  onClick={(e) => props.open(card().selection, e.currentTarget)} on:activate={(e) => props.open(card().selection, e.currentTarget)}>
                  <span class="shelf-poster">
                    <Show when={card().poster} keyed fallback={<span>{card().title}</span>}>
                      {(poster) => <img src={poster} loading="lazy" alt="" onError={(event) => { event.currentTarget.hidden = true; }} />}
                    </Show>
                  </span>
                  <strong>{card().title}</strong>
                  <Show when={card().meta}><small>{card().meta}</small></Show>
                </button>
            );
          }}</For>
        </div>
      </section>
    </Show>
  );
}
