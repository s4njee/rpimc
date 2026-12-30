import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { SeriesCard } from '../api/generated/SeriesCard';
import { type GridCard, PosterGrid } from '../movies/PosterGrid';
import { nav } from '../ui';
import { EmptyLibrary } from '../library/EmptyLibrary';
import type { SourceKind } from '../api/generated/SourceKind';
import type { SourceStatus } from '../library/sourceStatus';
import { createGridFocus } from '../movies/gridFocus';
import { storedView } from '../viewState';

type Sort = 'title' | 'added' | 'next';
type Filter = 'all' | 'series' | 'films' | 'unwatched' | 'unmatched';
const SORTS: Sort[] = ['title', 'next', 'added'];
const SORT_LABELS: Record<Sort, string> = { title: 'A–Z', next: 'Next up', added: 'Recently added' };
const FILTER_LABELS: Record<Filter, string> = { all: 'All', series: 'Series', films: 'Films', unwatched: 'Unwatched', unmatched: 'Unmatched' };
/** Anime keeps its films here (AniList's MOVIE format), so they get a filter. */
const filtersFor = (kind: 'shows' | 'anime'): Filter[] =>
  kind === 'anime' ? ['all', 'series', 'films', 'unwatched', 'unmatched'] : ['all', 'unwatched', 'unmatched'];

export const isFilm = (s: SeriesCard) => s.format === 'MOVIE';

export function view(series: SeriesCard[], filter: Filter, sort: Sort): SeriesCard[] {
  const kept = series.filter((s) => {
    switch (filter) {
      case 'films':
        return isFilm(s);
      case 'series':
        return !isFilm(s);
      case 'unwatched':
        return s.unwatched > 0;
      case 'unmatched':
        return s.match_state === 'unmatched';
      default:
        return true;
    }
  });
  const byTitle = (a: SeriesCard, b: SeriesCard) => a.sort_title.localeCompare(b.sort_title);
  switch (sort) {
    case 'title':
      return kept.sort(byTitle);
    case 'added':
      return kept.sort((a, b) => b.added_at - a.added_at || byTitle(a, b));
    case 'next':
      // Shows in progress first, most recently watched first; then the rest.
      return kept.sort(
        (a, b) =>
          Number(b.last_played !== null && b.unwatched > 0) - Number(a.last_played !== null && a.unwatched > 0) ||
          (b.last_played ?? 0) - (a.last_played ?? 0) ||
          byTitle(a, b),
      );
  }
}

/** The TV Shows or Anime grid (U4.3, U4.5). */
export function SeriesPage(props: {
  kind: 'shows' | 'anime';
  host: string;
  hidden: boolean;
  sourceStatus: SourceStatus;
  onSetup: (kind: SourceKind) => void;
  onOpen: (id: number) => void;
  ref: (h: { focusCard: (id: number) => void }) => void;
}) {
  const [series, setSeries] = createSignal<SeriesCard[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [sort, setSort] = storedView<Sort>(`${props.kind}.sort`, 'title');
  const [filter, setFilter] = storedView<Filter>(`${props.kind}.filter`, 'all');
  let page!: HTMLElement;
  let refreshId = 0;
  let allFilter: HTMLDivElement | undefined;

  function clearFilters() {
    nav.focus(allFilter);
    setFilter('all');
  }

  const shown = createMemo(() => view(series(), filter(), sort()));
  const cards = createMemo((): GridCard[] =>
    shown().map((s) => ({
      id: s.id,
      title: s.title,
      meta: [
        s.year,
        isFilm(s) && s.episodes === 1 ? 'Film' : `${s.episodes} ${s.episodes === 1 ? 'episode' : 'episodes'}`,
        isFilm(s) ? null : `${s.unwatched} unwatched`,
      ]
        .filter(Boolean)
        .join(' · '),
      posterUrl: s.has_poster ? api.seriesPosterUrl(s.id) : null,
      badges: [],
      progress: s.unwatched > 0 && s.unwatched < s.episodes ? 1 - s.unwatched / s.episodes : null,
      watched: s.unwatched === 0,
    })),
  );
  const grid = createGridFocus(props.kind, cards, () => page, () => !props.hidden, loaded);

  async function refresh() {
    const request = ++refreshId;
    try {
      const items = await api.series(props.kind);
      if (request !== refreshId) return;
      setSeries(items);
      setLoaded(true);
    } catch {
      // Reconnecting: refreshed on the next event.
    }
  }

  onMount(() => {
    props.ref({ focusCard: grid.focusCard });
    void refresh();
    let timer = 0;
    const unsubscribe = subscribe(
      (e) => {
        if (e.type === 'library' || e.type === 'scanned') {
          clearTimeout(timer);
          timer = window.setTimeout(refresh, 400);
        }
      },
      refresh,
    );
    onCleanup(() => {
      unsubscribe();
      refreshId++;
      clearTimeout(timer);
    });
  });

  const title = props.kind === 'anime' ? 'Anime' : 'TV Shows';
  const count = () => `${shown().length} ${shown().length === 1 ? 'series' : 'series'}`;

  return (
    <main class="page" ref={page} style={{ display: props.hidden ? 'none' : undefined }}>
      <header class="page-head">
        <div>
          <h1>{title}</h1>
          <div class="sub">
            {count()} · {props.host}
          </div>
        </div>
      </header>

      <div class="chips" data-region="chips">
        <div
          class="chip sort"
          data-focusable
          on:activate={() => {
            setSort(SORTS[(SORTS.indexOf(sort()) + 1) % SORTS.length]);
          }}
        >
          Sort: {SORT_LABELS[sort()]}
        </div>
        <For each={filtersFor(props.kind)}>
          {(f) => (
            <div
              class="chip"
              classList={{ active: filter() === f }}
              ref={(el) => { if (f === 'all') allFilter = el; }}
              data-focusable
              on:activate={() => setFilter(f)}
            >
              {FILTER_LABELS[f]}
            </div>
          )}
        </For>
      </div>

      <Show
        when={shown().length > 0}
        fallback={
          <Show when={loaded()}>
            <Show when={series().length === 0} fallback={
              <div class="empty" data-region="grid">
                <p>Nothing matches this filter.</p>
                <button type="button" class="button" data-focusable onClick={clearFilters} on:activate={clearFilters}>Clear filters</button>
              </div>
            }>
              <EmptyLibrary kind={props.kind} status={props.sourceStatus} onSetup={props.onSetup} />
            </Show>
          </Show>
        }
      >
        <div
          class="grid-host"
          on:activate={(e: Event) => {
            const id = Number((e.target as HTMLElement).closest<HTMLElement>('.card')?.dataset.id);
            if (id > 0) props.onOpen(id);
          }}
        >
          <PosterGrid movies={cards()} focusId={grid.focusId()} ref={grid.setGrid} />
        </div>
      </Show>
    </main>
  );
}
