import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { MovieDetail } from '../api/generated/MovieDetail';
import { nav, onBack, pushTrap, toast } from '../ui';
import { FixMatchDialog } from './FixMatchDialog';
import { badges, clock, ratingLabel, runtime, versionLabel } from './model';

/** Resume points nearer the start than this are not offered (as the player). */
const MIN_RESUME_S = 30;

/**
 * One film (U4.2): the backdrop with the handoff's full-frame scrim, logo or
 * title, metadata, ratings, plot, credits, and what can be done with it.
 * The whole page is one focus region so D-pad moves stay on it.
 */
export function MovieDetailPage(props: { id: number; onClose: () => void; onMoved: (id: number) => void }) {
  const [detail, setDetail] = createSignal<MovieDetail | null>(null);
  const [fileId, setFileId] = createSignal<number | null>(null);
  const [fixing, setFixing] = createSignal(false);
  let page!: HTMLDivElement;

  async function load(focus: boolean) {
    try {
      const d = await api.movie(props.id);
      setDetail(d);
      if (focus) queueMicrotask(() => nav.focus(page.querySelector<HTMLElement>('.button')));
    } catch {
      // Merged into another film or gone: back to the grid.
      props.onClose();
    }
  }

  // Distinct versions; a stack's parts are one version.
  const versions = createMemo(() => {
    const files = detail()?.files ?? [];
    return files.filter((f) => f.part <= 1);
  });

  const resumeAt = () => {
    const p = detail()?.playstate;
    return p && !p.watched && p.position_s >= MIN_RESUME_S ? p.position_s : null;
  };

  async function play(fromStart: boolean) {
    try {
      await api.play(props.id, fromStart, fileId());
    } catch (e) {
      toast(`Can't play: ${(e as Error).message}`, 6000);
    }
  }

  async function toggleWatched() {
    const d = detail();
    if (!d) return;
    await api.setWatched(props.id, !d.card.watched);
    await load(false);
  }

  async function refresh() {
    await api.refresh(props.id).catch((e) => toast((e as Error).message));
    toast('Fetching details again', 2000);
  }

  onMount(() => {
    const popTrap = pushTrap('detail');
    void load(true);
    let timer = 0;
    const unsubscribe = subscribe((e) => {
      if (e.type === 'library') {
        clearTimeout(timer);
        timer = window.setTimeout(() => load(false), 400);
      }
    });
    const stopBack = onBack(() => {
      if (fixing()) return false;
      props.onClose();
      return true;
    });
    onCleanup(() => {
      popTrap();
      unsubscribe();
      stopBack();
      clearTimeout(timer);
    });
  });

  return (
    <div class="detail" data-region="detail" ref={page}>
      <Show when={detail()}>
        {(d) => (
          <>
            <Show when={d().has_backdrop}>
              <img class="detail-backdrop" src={api.backdropUrl(props.id)} alt="" />
            </Show>
            <div class="detail-scrim" />
            <div class="detail-body">
              <Show when={d().has_logo} fallback={<h1 class="detail-title">{d().card.title}</h1>}>
                <img class="detail-logo" src={api.logoUrl(props.id)} alt={d().card.title} />
              </Show>

              <div class="detail-meta">
                <Show when={d().card.year}>{(y) => <span>{y()}</span>}</Show>
                <Show when={d().runtime_min ?? (d().card.duration_s ? d().card.duration_s! / 60 : null)}>
                  {(m) => <span>{runtime(m())}</span>}
                </Show>
                <Show when={d().certification}>{(c) => <span class="pill">{c()}</span>}</Show>
                <For each={badges(d().card)}>{(b) => <span class="pill">{b}</span>}</For>
                <Show when={d().card.match_state === 'unmatched'}>
                  <span class="pill warn">Not matched</span>
                </Show>
              </div>

              <Show when={d().ratings.length > 0}>
                <div class="detail-ratings">
                  <For each={d().ratings}>{(r) => <span>{ratingLabel(r.source, r.value)}</span>}</For>
                </div>
              </Show>

              <Show when={d().tagline}>{(t) => <p class="detail-tagline">{t()}</p>}</Show>
              <Show when={d().overview}>{(o) => <p class="detail-overview">{o()}</p>}</Show>

              <div class="detail-credits">
                <Show when={d().genres.length > 0}>
                  <div><span class="label">Genre</span>{d().genres.join(', ')}</div>
                </Show>
                <Show when={d().directors.length > 0}>
                  <div><span class="label">Director</span>{d().directors.join(', ')}</div>
                </Show>
                <Show when={d().cast.length > 0}>
                  <div>
                    <span class="label">Cast</span>
                    {d().cast.slice(0, 6).map((c) => c.name).join(', ')}
                  </div>
                </Show>
              </div>

              <div class="detail-actions">
                <Show
                  when={resumeAt()}
                  fallback={
                    <button class="button primary" data-focusable on:activate={() => void play(true)}>
                      Play
                    </button>
                  }
                >
                  {(at) => (
                    <>
                      <button class="button primary" data-focusable on:activate={() => void play(false)}>
                        Resume from {clock(at())}
                      </button>
                      <button class="button" data-focusable on:activate={() => void play(true)}>
                        Start over
                      </button>
                    </>
                  )}
                </Show>
                <button class="button" data-focusable on:activate={() => void toggleWatched()}>
                  {d().card.watched ? 'Mark unwatched' : 'Mark watched'}
                </button>
                <button class="button" data-focusable on:activate={() => setFixing(true)}>
                  Fix match
                </button>
                <button class="button" data-focusable on:activate={() => void refresh()}>
                  Refresh
                </button>
              </div>

              <Show when={versions().length > 1}>
                <div class="detail-versions">
                  <span class="label">Version</span>
                  <For each={versions()}>
                    {(f, i) => (
                      <div
                        class="chip"
                        classList={{ active: fileId() === f.id || (fileId() === null && i() === 0) }}
                        data-focusable
                        on:activate={() => setFileId(f.id)}
                      >
                        {versionLabel(f)}
                      </div>
                    )}
                  </For>
                </div>
              </Show>
            </div>

            <Show when={fixing()}>
              <FixMatchDialog
                heading="Which film is this?"
                title={d().card.title}
                year={d().card.year}
                search={async (q, year) =>
                  (await api.candidates(props.id, q, year)).map((c) => ({
                    id: c.tmdb_id,
                    title: c.title,
                    meta: [c.year, c.original_title !== c.title ? c.original_title : null].filter(Boolean).join(' · '),
                    posterUrl: c.poster_url,
                  }))
                }
                choose={async (c) => (await api.match(props.id, c.id)).movie_id}
                onClose={(movedTo) => {
                  setFixing(false);
                  if (movedTo !== null && movedTo !== props.id) props.onMoved(movedTo);
                  else void load(true);
                }}
              />
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
