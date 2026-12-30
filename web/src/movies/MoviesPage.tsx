import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { MovieCard } from '../api/generated/MovieCard';
import { nav, onBack, pushTrap, toast } from '../ui';
import { type GridCard, PosterGrid } from './PosterGrid';
import { FILTER_LABELS, type Filter, SORT_LABELS, type Sort, badges, fakeMovies, progress, titleInitial, view } from './model';
import { EmptyLibrary } from '../library/EmptyLibrary';
import type { SourceStatus } from '../library/sourceStatus';
import { createGridFocus } from './gridFocus';
import { storedView } from '../viewState';

const SORTS: Sort[] = ['title', 'year', 'added', 'rating'];
const FILTERS: Filter[] = ['all', 'unwatched', '4k', 'hdr', 'unmatched'];

/**
 * The Movies grid. It stays mounted (hidden) while a film's page is open,
 * so Back returns to the same card and scroll position.
 */
export function MoviesPage(props: {
  host: string;
  hidden: boolean;
  sourceStatus: SourceStatus;
  onSetup: () => void;
  onOpen: (id: number) => void;
  ref: (h: { focusCard: (id: number) => void }) => void;
}) {
  const params = new URLSearchParams(location.search);
  const fake = Number(params.get('fake') || 0);
  const persist = !params.has('fake') && !params.has('bench');
  const [movies, setMovies] = createSignal<MovieCard[]>(fake ? fakeMovies(fake) : []);
  const [loaded, setLoaded] = createSignal(fake > 0);
  const [sort, setSort] = storedView<Sort>('movies.sort', 'title', persist);
  const [filter, setFilter] = storedView<Filter>('movies.filter', 'all', persist);
  const [genre, setGenre] = storedView<string | null>('movies.genre', null, persist);
  const [chooser, setChooser] = createSignal<'genre' | 'jump' | null>(null);
  const [matching, setMatching] = createSignal(0);
  let page!: HTMLElement;
  let refreshId = 0;
  let allFilter: HTMLDivElement | undefined;

  function clearFilters() {
    nav.focus(allFilter);
    setFilter('all');
    setGenre(null);
  }

  const shown = createMemo(() => view(movies(), filter(), sort(), genre() ?? undefined));
  const genres = createMemo(() => [...new Set(movies().flatMap((m) => m.genres))].sort((a, b) => a.localeCompare(b)));
  const initials = createMemo(() => [...new Set(shown().map((m) => titleInitial(m.sort_title)))].sort());
  const cards = createMemo((): GridCard[] =>
    shown().map((m) => ({
      id: m.id,
      title: m.title,
      meta: [m.year, m.duration_s ? `${Math.round(m.duration_s / 60)} min` : null, sort() === 'rating' && m.rating !== null ? `★ ${m.rating.toFixed(1)}` : null].filter(Boolean).join(' · '),
      posterUrl: m.has_poster ? api.posterUrl(m.id) : null,
      badges: badges(m),
      progress: progress(m),
      watched: m.watched,
    })),
  );
  const grid = createGridFocus('movies', cards, () => page, () => !props.hidden, loaded, persist);

  let chooserTrigger: HTMLElement | null = null;
  let releaseChooser: (() => void) | undefined;
  function openChooser(kind: 'genre' | 'jump') {
    chooserTrigger = nav.current;
    releaseChooser = pushTrap('movie-chooser');
    setChooser(kind);
    queueMicrotask(() => nav.focus(document.querySelector<HTMLElement>('[data-region="movie-chooser"] button')));
  }

  function closeChooser() {
    setChooser(null);
    releaseChooser?.();
    nav.focus(chooserTrigger);
  }

  function jump(initial: string) {
    const first = view(movies(), filter(), 'title', genre() ?? undefined).find((m) => titleInitial(m.sort_title) === initial);
    closeChooser();
    if (!first) return;
    setSort('title');
    grid.focusCard(first.id);
  }

  async function refresh() {
    if (fake) return;
    const request = ++refreshId;
    try {
      const items = await api.movies();
      if (request !== refreshId) return;
      setMovies(items);
      setLoaded(true);
    } catch {
      // The backend restarting: the event socket reconnects and refreshes.
    }
  }

  // Coalesce bursts (the scraper and probe passes send one event per film).
  let refreshTimer = 0;
  const refreshSoon = () => {
    clearTimeout(refreshTimer);
    refreshTimer = window.setTimeout(refresh, 400);
  };

  onMount(() => {
    props.ref({ focusCard: grid.focusCard });
    void refresh();
    const unsubscribe = subscribe(
      (event) => {
        switch (event.type) {
          case 'library':
            refreshSoon();
            break;
          case 'matching':
            if (event.provider === 'tmdb') setMatching(event.pending);
            break;
          case 'provider_problem':
            toast(`${event.message}. Open Settings → Metadata providers.`, 10000);
            break;
        }
      },
      refresh,
    );
    const stopBack = onBack(() => {
      if (chooser()) {
        closeChooser();
        return true;
      }
      return false;
    });
    onCleanup(() => {
      unsubscribe();
      refreshId++;
      stopBack();
      releaseChooser?.();
      clearTimeout(refreshTimer);
    });
  });

  const status = () => {
    const scanning = props.sourceStatus.sources().find((source) => source.kind === 'movies' && source.health === 'scanning');
    if (scanning && movies().length) return `${scanning.name} · ${props.sourceStatus.label(scanning)}`;
    const n = shown().length;
    const films = `${n} ${n === 1 ? 'film' : 'films'}`;
    return matching() > 0 ? `${films} · matching ${matching()}…` : films;
  };

  return (
    <main class="page" ref={page} style={{ display: props.hidden ? 'none' : undefined }}>
      <header class="page-head">
        <div>
          <h1>Movies</h1>
          <div class="sub">
            {status()} · {props.host}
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
        <For each={FILTERS}>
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
        <Show when={genres().length > 0}>
          <button class="chip" data-focusable onClick={() => openChooser('genre')} on:activate={() => openChooser('genre')}>
            {genre() ?? 'Genre'}
          </button>
        </Show>
        <Show when={initials().length > 0}>
          <button class="chip" data-focusable onClick={() => openChooser('jump')} on:activate={() => openChooser('jump')}>Jump A–Z</button>
        </Show>
      </div>

      <Show when={chooser()}>
        {(kind) => (
          <div class="movie-chooser" data-region="movie-chooser" role="dialog" aria-label={kind() === 'jump' ? 'Jump by title' : 'Filter by genre'}>
            <For each={kind() === 'jump' ? initials() : ['', ...genres()]}>
              {(value) => {
                const choose = () => {
                  if (kind() === 'jump') jump(value);
                  else {
                    setGenre(value || null);
                    closeChooser();
                  }
                };
                return <button class="chip" data-focusable onClick={choose} on:activate={choose}>{value || 'All genres'}</button>;
              }}
            </For>
          </div>
        )}
      </Show>

      <Show
        when={shown().length > 0}
        fallback={
          <Show when={loaded()}>
            <Show when={movies().length === 0} fallback={
              <div class="empty" data-region="grid">
                <p>No films match this filter.</p>
                <button type="button" class="button" data-focusable onClick={clearFilters} on:activate={clearFilters}>Clear filters</button>
              </div>
            }>
              <EmptyLibrary kind="movies" status={props.sourceStatus} onSetup={props.onSetup} />
            </Show>
          </Show>
        }
      >
        <div
          class="grid-host"
          on:activate={(e: Event) => {
            const card = (e.target as HTMLElement).closest<HTMLElement>('.card');
            const id = Number(card?.dataset.id);
            if (id > 0) props.onOpen(id);
          }}
          on:togglewatched={(e: Event) => {
            const id = Number((e.target as HTMLElement).closest<HTMLElement>('.card')?.dataset.id);
            const movie = movies().find((m) => m.id === id);
            if (movie && id > 0) void api.setWatched(id, !movie.watched);
          }}
        >
          <PosterGrid movies={cards()} focusId={grid.focusId()} ref={grid.setGrid} />
        </div>
      </Show>

    </main>
  );
}
