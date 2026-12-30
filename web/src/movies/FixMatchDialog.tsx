import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { nav, onBack, pushTrap, toast } from '../ui';

/** One entry to choose from, whatever the provider. */
export type Choice = { id: number; title: string; meta: string; posterUrl: string | null };

/**
 * Pick the right provider entry for a wrong or missing match (S2.8): a TMDB
 * film, an AniList anime, a TMDB series. Opens with results for the current
 * title and year; the search text can be edited with a keyboard. A choice
 * locks the match and refetches everything.
 */
export function FixMatchDialog(props: {
  heading: string;
  title: string;
  year: number | null;
  search: (q: string, year: number | undefined) => Promise<Choice[]>;
  /** Records the choice; resolves to the item's id afterwards (it may merge into another). */
  choose: (c: Choice) => Promise<number>;
  /** The item's id after the match, or null if cancelled. */
  onClose: (movedTo: number | null) => void;
}) {
  const [query, setQuery] = createSignal(props.title);
  const [year, setYear] = createSignal(props.year ? String(props.year) : '');
  const [results, setResults] = createSignal<Choice[] | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  let dialog!: HTMLDivElement;

  async function search() {
    setResults(null);
    setError(null);
    try {
      const y = Number(year());
      setResults(await props.search(query(), y > 1800 ? y : undefined));
      queueMicrotask(() => {
        if (dialog.isConnected) nav.focus(dialog.querySelector<HTMLElement>('.candidate'));
      });
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function choose(c: Choice) {
    try {
      const id = await props.choose(c);
      toast(`Matched to ${c.title}`, 3000);
      props.onClose(id);
    } catch (e) {
      toast(`Couldn't match: ${(e as Error).message}`, 6000);
    }
  }

  onMount(() => {
    const popTrap = pushTrap('dialog');
    const stopBack = onBack(() => {
      props.onClose(null);
      return true;
    });
    // Start in the search field: results take focus when they arrive.
    nav.focus(dialog.querySelector<HTMLElement>('.field'));
    void search();
    onCleanup(() => {
      popTrap();
      stopBack();
    });
  });

  return (
    <div class="dialog-backdrop">
      <div class="dialog fix-match" data-region="dialog" ref={dialog}>
        <h2>{props.heading}</h2>
        <div class="search-row">
          <input
            class="field"
            data-focusable
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
            on:activate={() => void search()}
            aria-label="Title"
          />
          <input
            class="field year"
            data-focusable
            inputmode="numeric"
            value={year()}
            onInput={(e) => setYear(e.currentTarget.value)}
            on:activate={() => void search()}
            aria-label="Year"
          />
          <button class="button" data-focusable on:activate={() => void search()}>
            Search
          </button>
        </div>
        <Show when={error()}>{(e) => <p class="dialog-note">{e()}</p>}</Show>
        <Show when={results()} fallback={<Show when={!error()}><p class="dialog-note">Searching…</p></Show>}>
          {(list) => (
            <Show when={list().length > 0} fallback={<p class="dialog-note">Nothing found. Try another title or year.</p>}>
              <div class="candidates">
                <For each={list()}>
                  {(c) => (
                    <div class="candidate" data-focusable on:activate={() => void choose(c)}>
                      <div class="candidate-poster">
                        <Show when={c.posterUrl}>{(url) => <img src={url()} alt="" />}</Show>
                      </div>
                      <div class="candidate-text">
                        <div class="candidate-title">{c.title}</div>
                        <div class="candidate-meta">{c.meta}</div>
                      </div>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          )}
        </Show>
      </div>
    </div>
  );
}
