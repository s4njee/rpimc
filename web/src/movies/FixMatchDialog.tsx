import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { api } from '../api/client';
import type { MatchCandidate } from '../api/generated/MatchCandidate';
import { nav, onBack, pushTrap, toast } from '../ui';

/**
 * Pick the right TMDB film for a wrong or missing match (S2.8). Opens with
 * results for the film's current title and year; the search text can be
 * edited with a keyboard. A choice locks the match and refetches everything.
 */
export function FixMatchDialog(props: {
  id: number;
  title: string;
  year: number | null;
  /** The film's id after the match (it may merge into another), or null if cancelled. */
  onClose: (movedTo: number | null) => void;
}) {
  const [query, setQuery] = createSignal(props.title);
  const [year, setYear] = createSignal(props.year ? String(props.year) : '');
  const [results, setResults] = createSignal<MatchCandidate[] | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  let dialog!: HTMLDivElement;

  async function search() {
    setResults(null);
    setError(null);
    try {
      const y = Number(year());
      setResults(await api.candidates(props.id, query(), y > 1800 ? y : undefined));
      queueMicrotask(() => nav.focus(dialog.querySelector<HTMLElement>('.candidate') ?? undefined));
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function choose(c: MatchCandidate) {
    try {
      const { movie_id } = await api.match(props.id, c.tmdb_id);
      toast(`Matched to ${c.title}${c.year ? ` (${c.year})` : ''}`, 3000);
      props.onClose(movie_id);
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
        <h2>Which film is this?</h2>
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
                        <Show when={c.poster_url}>{(url) => <img src={url()} alt="" />}</Show>
                      </div>
                      <div class="candidate-text">
                        <div class="candidate-title">{c.title}</div>
                        <div class="candidate-meta">
                          {[c.year, c.original_title !== c.title ? c.original_title : null].filter(Boolean).join(' · ')}
                        </div>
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
