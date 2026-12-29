import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { SeriesCard } from '../api/generated/SeriesCard';
import { type GridCard, type GridHandle, PosterGrid } from '../movies/PosterGrid';
import { nav, onFocus } from '../ui';

type Sort = 'title' | 'added' | 'next';
type Filter = 'all' | 'films' | 'unwatched' | 'unmatched';
const SORTS: Sort[] = ['title', 'next', 'added'];
const SORT_LABELS: Record<Sort, string> = { title: 'A–Z', next: 'Next up', added: 'Recently added' };
const FILTER_LABELS: Record<Filter, string> = { all: 'All', films: 'Films', unwatched: 'Unwatched', unmatched: 'Unmatched' };
/** Anime keeps its films here (AniList's MOVIE format), so they get a filter. */
const filtersFor = (kind: 'shows' | 'anime'): Filter[] =>
  kind === 'anime' ? ['all', 'films', 'unwatched', 'unmatched'] : ['all', 'unwatched', 'unmatched'];

export const isFilm = (s: SeriesCard) => s.format === 'MOVIE';

export function view(series: SeriesCard[], filter: Filter, sort: Sort): SeriesCard[] {
  const kept = series.filter((s) => {
    switch (filter) {
      case 'films':
        return isFilm(s);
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
  onOpen: (id: number) => void;
  ref: (h: { focusCard: (id: number) => void }) => void;
}) {
  const [series, setSeries] = createSignal<SeriesCard[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [sort, setSort] = createSignal<Sort>('title');
  const [filter, setFilter] = createSignal<Filter>('all');
  const [focusId, setFocusId] = createSignal<number | null>(null);
  let grid: GridHandle | undefined;

  const shown = createMemo(() => view(series(), filter(), sort()));
  const cards = createMemo((): GridCard[] =>
    shown().map((s) => ({
      id: s.id,
      title: s.title,
      meta: [
        s.year,
        isFilm(s) && s.episodes === 1 ? 'Film' : `${s.episodes} ${s.episodes === 1 ? 'episode' : 'episodes'}`,
        s.unwatched > 0 && s.unwatched < s.episodes ? `${s.unwatched} unwatched` : null,
      ]
        .filter(Boolean)
        .join(' · '),
      posterUrl: s.has_poster ? api.seriesPosterUrl(s.id) : null,
      badges: [],
      progress: s.unwatched > 0 && s.unwatched < s.episodes ? 1 - s.unwatched / s.episodes : null,
      watched: s.unwatched === 0,
    })),
  );

  async function refresh() {
    try {
      setSeries(await api.series(props.kind));
      setLoaded(true);
      // The cards were replaced, the focused one with them.
      restoreFocus();
    } catch {
      // Reconnecting: refreshed on the next event.
    }
  }

  function restoreFocus() {
    queueMicrotask(() => {
      const id = focusId();
      const el = (id !== null && grid?.element(id)) || document.querySelector<HTMLElement>('[data-region="grid"] .card');
      if (el && nav.current?.classList.contains('card')) nav.focus(el);
    });
  }

  onMount(() => {
    props.ref({
      focusCard: (id) =>
        queueMicrotask(() => nav.focus(grid?.element(id) ?? document.querySelector<HTMLElement>('[data-region="grid"] .card'))),
    });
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
    const stopFocus = onFocus((el) => {
      if (!el.classList.contains('card')) return;
      setFocusId(Number(el.dataset.id));
      grid?.focused(el);
    });
    onCleanup(() => {
      unsubscribe();
      stopFocus();
      clearTimeout(timer);
    });
  });

  const title = props.kind === 'anime' ? 'Anime' : 'TV Shows';
  const count = () => `${shown().length} ${shown().length === 1 ? 'series' : 'series'}`;

  return (
    <main class="page" style={{ display: props.hidden ? 'none' : undefined }}>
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
            restoreFocus();
          }}
        >
          Sort: {SORT_LABELS[sort()]}
        </div>
        <For each={filtersFor(props.kind)}>
          {(f) => (
            <div
              class="chip"
              classList={{ active: filter() === f }}
              data-focusable
              on:activate={() => {
                setFilter(f);
                restoreFocus();
              }}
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
            <div class="empty">
              <Show when={series().length === 0} fallback={<p>Nothing matches this filter.</p>}>
                <h2>No {props.kind === 'anime' ? 'anime' : 'shows'} yet</h2>
                <p>
                  Add a folder with <code>kind = "{props.kind}"</code> to <code>~/.config/rpimc/config.toml</code>, or turn
                  on <code>[shares] discover</code> to find a <code>{props.kind === 'anime' ? 'anime' : 'tv'}</code> share on the network.
                </p>
              </Show>
            </div>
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
          <PosterGrid movies={cards()} focusId={focusId()} ref={(h) => (grid = h)} />
        </div>
      </Show>
    </main>
  );
}
