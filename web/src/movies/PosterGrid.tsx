import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';

/** What a poster card shows; films and series both map onto it. */
export interface GridCard {
  id: number;
  title: string;
  meta: string;
  posterUrl: string | null;
  badges: string[];
  /** Share watched, for a resume bar; null for none. */
  progress: number | null;
  watched: boolean;
}

// A poster grid that only renders the rows near focus. Cards sit at absolute
// positions computed from their index, so the DOM holds a few dozen cards
// whatever the library size, and the grid scrolls by transform. Cards are
// placed with left/top, not a transform: spatial nav reads offsetLeft/Top,
// which ignore transforms.

/** Rows kept rendered above and below the visible ones. */
const OVERSCAN_ROWS = 3;

interface Metrics {
  cols: number;
  cardW: number;
  colStep: number;
  rowH: number;
  viewportH: number;
}

export interface GridHandle {
  /** The card element for a movie, if rendered. */
  element(id: number): HTMLElement | null;
}

export function PosterGrid(props: {
  movies: GridCard[];
  focusId: number | null;
  /** What OK does, for the hint line. */
  action?: string;
  ref: (handle: GridHandle) => void;
}) {
  let viewport!: HTMLDivElement;
  let grid!: HTMLDivElement;
  const [metrics, setMetrics] = createSignal<Metrics | null>(null);
  const indexOf = createMemo(() => new Map(props.movies.map((m, i) => [m.id, i])));
  const focusIndex = () => Math.max(0, indexOf().get(props.focusId ?? -1) ?? 0);

  function measure() {
    const style = getComputedStyle(grid);
    const cols = Math.max(1, parseInt(style.getPropertyValue('--columns')) || 7);
    const gap = parseFloat(style.getPropertyValue('--gap')) || 28;
    const rowGap = parseFloat(style.getPropertyValue('--row-gap')) || 40;
    const width = grid.clientWidth;
    if (!width) return;
    const cardW = (width - gap * (cols - 1)) / cols;
    // Title and meta lines under the poster: measured from a rendered card
    // when there is one, estimated before the first render.
    const sample = grid.querySelector<HTMLElement>('.card');
    const cardH = sample ? sample.offsetHeight : cardW * 1.5 + 78;
    setMetrics({ cols, cardW, colStep: cardW + gap, rowH: cardH + rowGap, viewportH: viewport.clientHeight });
  }

  const rows = () => {
    const m = metrics();
    return m ? Math.ceil(props.movies.length / m.cols) : 0;
  };

  const span = createMemo(() => {
    const m = metrics();
    if (!m) return { start: 0, end: 0 };
    const focusRow = Math.floor(focusIndex() / m.cols);
    const visible = Math.ceil(m.viewportH / m.rowH) + 1;
    const start = Math.max(0, focusRow - OVERSCAN_ROWS);
    const end = Math.min(rows(), focusRow + visible + OVERSCAN_ROWS);
    return { start: start * m.cols, end: end * m.cols };
  });

  const rendered = createMemo(() => props.movies.slice(span().start, span().end).map((card) => card.id));

  // Keep the focused row second from the top, as the spike measured.
  const offset = createMemo(() => {
    const m = metrics();
    if (!m) return 0;
    const row = Math.floor(focusIndex() / m.cols);
    const max = Math.max(0, rows() * m.rowH - m.viewportH + 96);
    return Math.min(max, Math.max(0, (row - 1) * m.rowH));
  });

  const position = (id: number) => {
    const m = metrics();
    const i = indexOf().get(id) ?? 0;
    if (!m) return {};
    return {
      width: `${m.cardW}px`,
      left: `${(i % m.cols) * m.colStep}px`,
      top: `${Math.floor(i / m.cols) * m.rowH}px`,
    };
  };

  onMount(() => {
    measure();
    // Re-measure once real cards exist (the first pass estimated their height).
    requestAnimationFrame(measure);
    // Window size and theme changes (columns are a token) re-measure.
    const onResize = () => requestAnimationFrame(measure);
    addEventListener('resize', onResize);
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    onCleanup(() => {
      observer.disconnect();
      removeEventListener('resize', onResize);
    });
    props.ref({
      element(id) {
        if (!metrics()) measure();
        return grid.querySelector<HTMLElement>(`.card[data-id="${id}"]`);
      },
    });
  });

  return (
    <div class="viewport" ref={viewport}>
      <div
        class="grid"
        data-region="grid"
        ref={grid}
        style={{
          height: `${rows() * (metrics()?.rowH ?? 0)}px`,
          transform: `translate3d(0, ${-offset()}px, 0)`,
        }}
      >
        <For each={rendered()}>
          {(id) => {
            const initial = props.movies[indexOf().get(id)!];
            const movie = () => props.movies[indexOf().get(id) ?? -1] ?? initial;
            return (
              <div class="card" data-focusable data-action={props.action ?? 'View details'} data-id={id} style={position(id)}>
                <div class="poster">
                  <Show when={movie().posterUrl} fallback={<div class="poster-title">{movie().title}</div>}>
                    {(url) => <img src={url()} decoding="async" alt="" />}
                  </Show>
                  <Show when={movie().badges.length > 0}>
                    <div class="badges">
                      <For each={movie().badges}>{(b) => <span class="badge">{b}</span>}</For>
                    </div>
                  </Show>
                  <Show when={movie().watched}>
                    <div class="watched" aria-label="Watched">✓</div>
                  </Show>
                  <Show when={movie().progress}>
                    {(share) => (
                      <div class="progress">
                        <div style={{ width: `${share() * 100}%` }} />
                      </div>
                    )}
                  </Show>
                </div>
                <div class="card-title">{movie().title}</div>
                <div class="card-meta">{movie().meta}</div>
              </div>
            );
          }}
        </For>
      </div>
    </div>
  );
}
