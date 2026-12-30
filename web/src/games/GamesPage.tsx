import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { GameCard } from '../api/generated/GameCard';
import { EmptyLibrary } from '../library/EmptyLibrary';
import type { SourceStatus } from '../library/sourceStatus';
import { type GridCard, PosterGrid } from '../movies/PosterGrid';
import { createGridFocus } from '../movies/gridFocus';
import { storedView } from '../viewState';
import { consoles, view } from './model';

/** Games by console. OK starts one in retroZ; the menus return when it ends. */
export function GamesPage(props: {
  host: string;
  sourceStatus: SourceStatus;
  onSetup: () => void;
  onPlay: (id: number) => void;
}) {
  const [games, setGames] = createSignal<GameCard[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [chosen, setShelf] = storedView('games.shelf', 'all');
  let page!: HTMLElement;
  let request = 0;
  let timer = 0;

  const shelves = createMemo(() => [
    { key: 'all', name: 'All' },
    ...(games().some((g) => g.last_played !== null) ? [{ key: 'recent', name: 'Recently played' }] : []),
    ...consoles(games()),
  ]);
  // The stored console can lose its last game.
  const shelf = () => (shelves().some((s) => s.key === chosen()) ? chosen() : 'all');
  const cards = createMemo((): GridCard[] =>
    view(games(), shelf()).map((game) => ({
      id: game.id,
      title: game.title,
      meta: [shelf() === 'all' || shelf() === 'recent' ? game.console_name : null, game.detail].filter(Boolean).join(' · '),
      posterUrl: null,
      badges: [],
      progress: null,
      watched: false,
    })),
  );
  const grid = createGridFocus('games', cards, () => page, () => true, loaded);

  async function refresh() {
    const id = ++request;
    try {
      const found = await api.games();
      if (id !== request) return;
      setGames(found);
      setLoaded(true);
    } catch {
      // The backend restarting: the event socket reconnects and refreshes.
    }
  }

  onMount(() => {
    void refresh();
    const unsubscribe = subscribe((event) => {
      if (event.type !== 'library' && event.type !== 'scanned') return;
      clearTimeout(timer);
      timer = window.setTimeout(refresh, 400);
    }, refresh);
    onCleanup(() => {
      unsubscribe();
      clearTimeout(timer);
      request++;
    });
  });

  const status = () => {
    const scanning = props.sourceStatus.sources().find((s) => s.kind === 'games' && s.health === 'scanning');
    if (scanning) return `${scanning.name} · ${props.sourceStatus.label(scanning)}`;
    const n = cards().length;
    return `${n} ${n === 1 ? 'game' : 'games'}`;
  };

  return (
    <main class="page games" ref={page}>
      <header class="page-head">
        <div>
          <h1>Games</h1>
          <div class="sub">{status()} · {props.host}</div>
        </div>
      </header>

      <Show
        when={games().length > 0}
        fallback={<Show when={loaded()}><EmptyLibrary kind="games" status={props.sourceStatus} onSetup={props.onSetup} /></Show>}
      >
        <div class="chips games-shelves" data-region="chips">
          <For each={shelves()}>
            {(s) => (
              <div
                class="chip"
                classList={{ active: shelf() === s.key }}
                data-focusable
                on:activate={() => setShelf(s.key)}
                onClick={() => setShelf(s.key)}
              >
                {s.name}
              </div>
            )}
          </For>
        </div>
        <p class="games-leave">To leave a game, hold Select and Start for two seconds, or press Back on the TV remote.</p>
        <div
          class="grid-host"
          on:activate={(e: Event) => {
            const id = Number((e.target as HTMLElement).closest<HTMLElement>('.card')?.dataset.id);
            if (id > 0) props.onPlay(id);
          }}
        >
          <PosterGrid movies={cards()} action="Play" focusId={grid.focusId()} ref={grid.setGrid} />
        </div>
      </Show>
    </main>
  );
}
