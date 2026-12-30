import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { ApiError, api, subscribe } from '../api/client';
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
export function MovieDetailPage(props: { id: number; onPlay: (fromStart: boolean, fileId: number | null) => void; fixMatch?: boolean; onClose: () => void; onMoved: (id: number) => void }) {
  const [detail, setDetail] = createSignal<MovieDetail | null>(null);
  const [fileId, setFileId] = createSignal<number | null>(null);
  const [fixing, setFixing] = createSignal(!!props.fixMatch);
  const [loadError, setLoadError] = createSignal(false);
  let page!: HTMLDivElement;
  let fixMatchButton!: HTMLButtonElement;
  let request = 0;

  async function load() {
    const id = ++request;
    try {
      const d = await api.movie(props.id);
      if (id !== request) return;
      const first = detail() === null;
      const previous = nav.current;
      const onPage = previous && page.contains(previous);
      const version = previous?.dataset.version;
      setDetail(d);
      if (fileId() !== null && !d.files.some((file) => file.id === fileId())) setFileId(null);
      setLoadError(false);
      if (!fixing() && (first || onPage && !nav.available(previous))) queueMicrotask(() => {
        if (!page.isConnected || nav.current !== previous && nav.available(nav.current)) return;
        const versions = Array.from(page.querySelectorAll<HTMLElement>('[data-version]'));
        nav.focus(versions.find((el) => el.dataset.version === version) ?? page.querySelector<HTMLElement>('.button.primary'));
      });
    } catch (error) {
      if (id !== request) return;
      if (error instanceof ApiError && error.status === 404) props.onClose();
      else setLoadError(true);
    }
  }

  // Distinct versions; a stack's parts are one version.
  const versions = createMemo(() => {
    const files = detail()?.files ?? [];
    return files.filter((f) => f.part <= 1);
  });
  const playbackNote = () => {
    const video = (versions().find((file) => file.id === fileId()) ?? versions()[0])?.probe?.video;
    if (!video) return null;
    if (video.hdr === 'hlg' || video.hdr === 'dv8.4') return 'HLG plays with SDR tone mapping.';
    if (video.hdr === 'dv5') return 'Dolby Vision Profile 5 requires a Dolby Vision playback path.';
    if ((video.height > 1080 && video.codec === 'h264') || (video.height >= 2000 && ['vp9', 'av1'].includes(video.codec))) {
      return 'Software decoding on Pi 5 may drop frames at this resolution.';
    }
    return null;
  };

  const resumeAt = () => {
    const p = detail()?.playstate;
    return p && !p.watched && p.position_s >= MIN_RESUME_S ? p.position_s : null;
  };

  async function toggleWatched() {
    const d = detail();
    if (!d) return;
    await api.setWatched(props.id, !d.card.watched);
    await load();
  }

  async function refresh() {
    await api.refresh(props.id).catch((e) => toast((e as Error).message));
    toast('Fetching details again', 2000);
  }

  onMount(() => {
    const popTrap = pushTrap('detail');
    void load();
    let timer = 0;
    const unsubscribe = subscribe((e) => {
      if (e.type === 'library') {
        clearTimeout(timer);
        timer = window.setTimeout(load, 400);
      }
    }, load);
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
      request++;
    });
  });

  return (
    <div class="detail" data-region="detail" ref={page}>
      <Show when={detail()} fallback={
        <Show when={loadError()}>
          <div class="detail-body">
            <p>Couldn’t load the film.</p>
            <button type="button" class="button" data-focusable onClick={() => void load()} on:activate={() => void load()}>Retry</button>
          </div>
        </Show>
      }>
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

              <Show when={playbackNote()}>{(note) => <p class="playback-note">{note()}</p>}</Show>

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
                    <button class="button primary" data-focusable data-action="Play" on:activate={() => props.onPlay(true, fileId())}>
                      Play
                    </button>
                  }
                >
                  {(at) => (
                    <>
                      <button class="button primary" data-focusable data-action="Resume" on:activate={() => props.onPlay(false, fileId())}>
                        Resume from {clock(at())}
                      </button>
                      <button class="button" data-focusable data-action="Start over" on:activate={() => props.onPlay(true, fileId())}>
                        Start over
                      </button>
                    </>
                  )}
                </Show>
                <button class="button" data-focusable on:activate={() => void toggleWatched()}>
                  {d().card.watched ? 'Mark unwatched' : 'Mark watched'}
                </button>
                <button class="button" data-focusable ref={fixMatchButton} on:activate={() => setFixing(true)}>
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
                        data-version={f.id}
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
                  else {
                    nav.focus(fixMatchButton);
                    if (movedTo !== null) void load();
                  }
                }}
              />
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
