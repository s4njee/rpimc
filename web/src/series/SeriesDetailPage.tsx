import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { EpisodeEntry } from '../api/generated/EpisodeEntry';
import type { SeriesCandidate } from '../api/generated/SeriesCandidate';
import type { SeriesDetail } from '../api/generated/SeriesDetail';
import { FixMatchDialog } from '../movies/FixMatchDialog';
import { clock } from '../movies/model';
import { nav, onBack, onFocus, pushTrap, toast } from '../ui';

/** Resume points nearer the start than this are not offered (as the player). */
const MIN_RESUME_S = 30;
/** Row height plus gap, from the handoff (133px still + 2×20px padding, 16px gap). */
const ROW_STEP = 189;
/** Rows rendered beyond those in view. */
const OVERSCAN = 4;
const VISIBLE_ROWS = 3;

export function seasonLabel(season: number | null): string {
  return season === null ? 'Episodes' : season === 0 ? 'Specials' : `Season ${season}`;
}

export function episodeCode(e: EpisodeEntry): string {
  if (e.season !== null && e.episode !== null) {
    const s = `S${String(e.season).padStart(2, '0')}E${String(e.episode).padStart(2, '0')}`;
    return e.episode_end ? `${s}–${String(e.episode_end).padStart(2, '0')}` : s;
  }
  if (e.episode !== null) return e.episode_end ? `${e.episode}–${e.episode_end}` : String(e.episode);
  return e.air_date ?? '';
}

const FORMATS: Record<string, string> = {
  TV: 'TV',
  TV_SHORT: 'TV short',
  MOVIE: 'Film',
  OVA: 'OVA',
  ONA: 'ONA',
  SPECIAL: 'Special',
  MUSIC: 'Music video',
};

/** The line under a candidate's title in the fix-match dialog. */
export function candidateMeta(c: SeriesCandidate): string {
  return [
    c.year,
    c.format ? (FORMATS[c.format] ?? c.format) : null,
    c.episodes && c.format !== 'MOVIE' ? `${c.episodes} ${c.episodes === 1 ? 'episode' : 'episodes'}` : null,
    c.original_title !== c.title ? c.original_title : null,
  ]
    .filter(Boolean)
    .join(' · ');
}

const minutes = (s: number) => `${Math.max(1, Math.round(s / 60))}m`;

/** "Episode 13 · Sat 9 Nov" for the next episode to air, if any is due. */
export function airing(d: Pick<SeriesDetail, 'next_episode' | 'next_airing_at'>, now = Date.now()): string | null {
  if (d.next_airing_at === null || d.next_airing_at * 1000 < now) return null;
  const when = new Date(d.next_airing_at * 1000).toLocaleDateString(undefined, {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
  });
  return d.next_episode !== null ? `Episode ${d.next_episode} · ${when}` : when;
}

/**
 * One series (U4.4), after the handoff's show-detail screen: it opens on the
 * season holding the next episode to watch, with that episode focused.
 * Episode rows are windowed, so a 1,000-episode anime costs what a short
 * season does.
 */
export function SeriesDetailPage(props: { id: number; onClose: () => void; onMoved: (id: number) => void }) {
  const [detail, setDetail] = createSignal<SeriesDetail | null>(null);
  const [fixing, setFixing] = createSignal(false);
  const [seasonIndex, setSeasonIndex] = createSignal(0);
  const [focusIndex, setFocusIndex] = createSignal(0);
  let list!: HTMLDivElement;
  let page!: HTMLDivElement;

  const season = createMemo(() => detail()?.seasons[seasonIndex()] ?? null);
  const episodes = createMemo(() => season()?.episodes ?? []);
  const span = createMemo(() => {
    const start = Math.max(0, focusIndex() - OVERSCAN);
    return { start, end: Math.min(episodes().length, focusIndex() + VISIBLE_ROWS + OVERSCAN) };
  });
  const offset = () => Math.max(0, Math.min(focusIndex() - 1, episodes().length - VISIBLE_ROWS)) * ROW_STEP;

  function focusRow(i: number) {
    queueMicrotask(() => nav.focus(list?.querySelector<HTMLElement>(`.episode[data-index="${i}"]`) ?? undefined));
  }

  async function load(first: boolean) {
    try {
      const d = await api.seriesDetail(props.id);
      setDetail(d);
      if (first) {
        // Open on the season and episode to watch next.
        const at = d.seasons.findIndex((s) => s.episodes.some((e) => e.id === d.next_up));
        const s = Math.max(0, at);
        const e = Math.max(0, d.seasons[s]?.episodes.findIndex((e) => e.id === d.next_up) ?? 0);
        setSeasonIndex(s);
        setFocusIndex(e);
        focusRow(e);
      } else if (!fixing() && !nav.current?.isConnected) {
        // The rows were replaced (an episode just played, say), the focused
        // one with them.
        focusRow(focusIndex());
      }
    } catch {
      props.onClose();
    }
  }

  async function play(e: EpisodeEntry) {
    const resume = !e.watched && e.position_s >= MIN_RESUME_S;
    try {
      await api.playEpisode(e.id, !resume);
    } catch (err) {
      toast(`Can't play: ${(err as Error).message}`, 6000);
    }
  }

  async function refresh() {
    try {
      await api.refreshSeries(props.id);
      toast('Refreshing details', 2500);
    } catch (e) {
      toast(`Can't refresh: ${(e as Error).message}`, 6000);
    }
  }

  function chooseSeason(i: number) {
    setSeasonIndex(i);
    setFocusIndex(0);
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
    const stopFocus = onFocus((el) => {
      if (el.classList.contains('episode')) setFocusIndex(Number(el.dataset.index));
    });
    const stopBack = onBack(() => {
      if (fixing()) return false;
      props.onClose();
      return true;
    });
    onCleanup(() => {
      popTrap();
      unsubscribe();
      stopFocus();
      stopBack();
      clearTimeout(timer);
    });
  });

  const meta = (d: SeriesDetail) => {
    const seasons = d.seasons.filter((s) => s.season !== null && s.season > 0).length;
    return [
      d.card.year,
      d.certification,
      seasons > 1 ? `${seasons} seasons` : null,
      `${d.card.episodes} ${d.card.episodes === 1 ? 'episode' : 'episodes'}`,
      d.score !== null ? `★ ${d.score.toFixed(1)}` : null,
      d.status,
    ].filter(Boolean);
  };

  return (
    <div class="detail series-detail" data-region="detail" ref={page}>
      <Show when={detail()}>
        {(d) => (
          <>
            <Show when={d().has_backdrop}>
              <img class="series-backdrop" src={api.seriesBackdropUrl(props.id)} alt="" />
            </Show>
            <div class="series-scrim" />
            <div class="series-body">
              <div class="breadcrumb">
                <span class="chevron">‹</span>
                <span>{d().kind === 'anime' ? 'Anime' : 'TV Shows'}</span>
                <span class="slash">/</span>
                <span class="here">{d().card.title}</span>
              </div>

              <div class="series-title-block">
                <h1 class="detail-title">{d().card.title}</h1>
                <div class="detail-meta">
                  <For each={meta(d())}>{(m) => <span>{m}</span>}</For>
                  <Show when={d().card.unwatched > 0}>
                    <span class="unwatched">{d().card.unwatched} unwatched</span>
                  </Show>
                  <Show when={d().card.match_state === 'unmatched'}>
                    <span class="pill warn">Not matched</span>
                  </Show>
                </div>
                <Show when={airing(d()) || d().genres.length > 0}>
                  <div class="series-extra">
                    <Show when={airing(d())}>{(a) => <span class="pill airing">Next: {a()}</span>}</Show>
                    <span>{d().genres.slice(0, 4).join(' · ')}</span>
                  </div>
                </Show>
                <Show when={d().overview}>{(o) => <p class="series-overview">{o()}</p>}</Show>
              </div>

              <div class="season-chips">
                <Show when={d().seasons.length > 1}>
                  <span class="season-label">Season</span>
                  <For each={d().seasons}>
                    {(s, i) => (
                      <div
                        class="chip season-chip"
                        classList={{ active: seasonIndex() === i() }}
                        data-focusable
                        on:activate={() => chooseSeason(i())}
                      >
                        {s.season === null ? 'All' : s.season === 0 ? 'Specials' : s.season}
                      </div>
                    )}
                  </For>
                </Show>
                <div class="series-actions">
                  <div class="chip" data-focusable on:activate={() => setFixing(true)}>
                    Fix match
                  </div>
                  <div class="chip" data-focusable on:activate={() => void refresh()}>
                    Refresh
                  </div>
                </div>
              </div>

              <div class="episode-viewport">
                <div
                  class="episode-list"
                  ref={list}
                  style={{ height: `${episodes().length * ROW_STEP}px`, transform: `translate3d(0, ${-offset()}px, 0)` }}
                  on:togglewatched={(ev: Event) => {
                    const row = (ev.target as HTMLElement).closest<HTMLElement>('.episode');
                    const e = episodes()[Number(row?.dataset.index)];
                    if (e) void api.setEpisodeWatched(e.id, !e.watched);
                  }}
                >
                  <For each={episodes().slice(span().start, span().end)}>
                    {(e) => {
                      const index = () => episodes().indexOf(e);
                      const resumeAt = () => (!e.watched && e.position_s >= MIN_RESUME_S ? e.position_s : null);
                      return (
                        <div
                          class="episode"
                          classList={{ watched: e.watched }}
                          data-focusable
                          data-index={index()}
                          style={{ top: `${index() * ROW_STEP}px` }}
                          on:activate={() => void play(e)}
                        >
                          <div class="still">
                            <Show when={e.has_still}>
                              <img src={api.episodeStillUrl(e.id)} alt="" decoding="async" />
                            </Show>
                            <Show when={resumeAt() && e.duration_s}>
                              <div class="progress">
                                <div style={{ width: `${(100 * e.position_s) / e.duration_s!}%` }} />
                              </div>
                            </Show>
                            <Show when={e.watched}>
                              <div class="watched-mark">✓</div>
                            </Show>
                          </div>
                          <div class="episode-text">
                            <div class="episode-head">
                              <span class="code">{episodeCode(e)}</span>
                              <span class="episode-title">{e.title ?? ''}</span>
                            </div>
                            <Show when={e.overview}>{(o) => <p class="episode-overview">{o()}</p>}</Show>
                          </div>
                          <div class="episode-right">
                            <span class="runtime">
                              {resumeAt() && e.duration_s
                                ? `${minutes(e.duration_s - resumeAt()!)} left`
                                : e.duration_s
                                  ? minutes(e.duration_s)
                                  : e.runtime_min
                                    ? `${e.runtime_min}m`
                                    : ''}
                            </span>
                            <span class="episode-action">{resumeAt() ? `▶ Resume ${clock(resumeAt()!)}` : '▶ Play'}</span>
                          </div>
                        </div>
                      );
                    }}
                  </For>
                </div>
              </div>
            </div>
            <Show when={fixing()}>
              <FixMatchDialog
                heading={d().kind === 'anime' ? 'Which anime is this?' : 'Which show is this?'}
                title={d().card.title}
                year={d().card.year}
                search={async (q, year) =>
                  (await api.seriesCandidates(props.id, q, year)).map((c) => ({
                    id: c.id,
                    title: c.title,
                    meta: candidateMeta(c),
                    posterUrl: c.poster_url,
                  }))
                }
                choose={async (c) => (await api.matchSeries(props.id, c.id)).series_id}
                onClose={(movedTo) => {
                  setFixing(false);
                  if (movedTo !== null && movedTo !== props.id) return props.onMoved(movedTo);
                  void load(false);
                  queueMicrotask(() => nav.focus(page.querySelector<HTMLElement>('.series-actions .chip') ?? undefined));
                }}
              />
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
