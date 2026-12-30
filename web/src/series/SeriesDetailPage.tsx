import { For, Show, batch, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { ApiError, api, subscribe } from '../api/client';
import type { EpisodeEntry } from '../api/generated/EpisodeEntry';
import type { SeriesCandidate } from '../api/generated/SeriesCandidate';
import type { SeriesDetail } from '../api/generated/SeriesDetail';
import { FixMatchDialog } from '../movies/FixMatchDialog';
import { clock } from '../movies/model';
import { nav, onBack, onFocus, pushTrap, toast } from '../ui';
import { nearbyIndex, storedView } from '../viewState';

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
type EpisodePlace = { season: number | null; episodeId?: number; index: number };

export function SeriesDetailPage(props: { id: number; onPlay: (episodeId: number, fromStart: boolean) => void; episodeId?: number; restorePlace?: boolean; fixMatch?: boolean; onClose: () => void; onMoved: (id: number) => void }) {
  const [detail, setDetail] = createSignal<SeriesDetail | null>(null);
  const [fixing, setFixing] = createSignal(!!props.fixMatch);
  const [actionsId, setActionsId] = createSignal<number>();
  const [seasonIndex, setSeasonIndex] = createSignal(0);
  const [focusIndex, setFocusIndex] = createSignal(0);
  const [place, setPlace] = storedView<EpisodePlace | null>(`series.${props.id}`, null);
  const [loadError, setLoadError] = createSignal(false);
  let list!: HTMLDivElement;
  let page!: HTMLDivElement;
  let request = 0;

  const season = createMemo(() => detail()?.seasons[seasonIndex()] ?? null);
  const episodes = createMemo(() => season()?.episodes ?? []);
  const episodeIndexes = createMemo(() => new Map(episodes().map((episode, index) => [episode.id, index])));
  const actionsEpisode = createMemo(() => episodes().find((episode) => episode.id === actionsId()));
  const span = createMemo(() => {
    const start = Math.max(0, focusIndex() - OVERSCAN);
    return { start, end: Math.min(episodes().length, focusIndex() + VISIBLE_ROWS + OVERSCAN) };
  });
  const offset = () => Math.max(0, Math.min(focusIndex() - 1, episodes().length - VISIBLE_ROWS)) * ROW_STEP;

  function focusRow(i: number) {
    queueMicrotask(() => {
      if (!page.isConnected) return;
      nav.focus(list?.querySelector<HTMLElement>(`.episode[data-index="${i}"]`)
        ?? page.querySelector<HTMLElement>('.season-chip.active, .series-actions .chip'));
    });
  }

  function remember() {
    const selected = season();
    if (selected) setPlace({
      season: selected.season,
      episodeId: selected.episodes[focusIndex()]?.id,
      index: focusIndex(),
    });
  }

  async function load() {
    const id = ++request;
    try {
      const d = await api.seriesDetail(props.id);
      if (id !== request) return;
      const focused = nav.current;
      const first = detail() === null;
      const saved = place();
      const openingEpisode = first && (!props.restorePlace || !saved) ? props.episodeId : undefined;
      const seasonFor = (episodeId: number | null | undefined) =>
        d.seasons.findIndex((entry) => entry.episodes.some((episode) => episode.id === episodeId));
      const explicit = seasonFor(openingEpisode);
      const wanted = explicit >= 0 ? openingEpisode : saved ? saved.episodeId : d.next_up;
      const withEpisode = seasonFor(wanted);
      const savedSeason = saved ? d.seasons.findIndex((entry) => entry.season === saved.season) : -1;
      const at = withEpisode >= 0 ? withEpisode : savedSeason >= 0 ? savedSeason : Math.max(0, Math.min(seasonIndex(), d.seasons.length - 1));
      const index = nearbyIndex(d.seasons[at]?.episodes ?? [], (episode) => episode.id === wanted, saved?.index ?? 0);
      const row = focused?.classList.contains('episode');
      batch(() => {
        setDetail(d);
        setSeasonIndex(at);
        setFocusIndex(Math.max(index, 0));
        setLoadError(false);
        if (actionsId() !== undefined && !actionsEpisode()) setActionsId(undefined);
        remember();
      });
      const lostRow = row && nav.current === focused && !nav.available(focused);
      const lostMenu = focused?.closest('[data-region="episode-actions"]') && actionsId() === undefined;
      if (!fixing() && (first || lostRow || lostMenu)) focusRow(index);

    } catch (error) {
      if (id !== request) return;
      if (error instanceof ApiError && error.status === 404) props.onClose();
      else setLoadError(true);
    }
  }

  async function toggleWatched(e: EpisodeEntry) {
    try {
      await api.setEpisodeWatched(e.id, !e.watched);
    } catch (error) {
      toast((error as Error).message);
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
    remember();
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
    const stopFocus = onFocus((el) => {
      if (list?.contains(el) && el.classList.contains('episode')) {
        setFocusIndex(Number(el.dataset.index));
        remember();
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
      stopFocus();
      stopBack();
      clearTimeout(timer);
      request++;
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
      <Show when={detail()} fallback={
        <Show when={loadError()}>
          <div class="detail-body">
            <p>Couldn’t load the show.</p>
            <button type="button" class="button" data-focusable onClick={() => void load()} on:activate={() => void load()}>Retry</button>
          </div>
        </Show>
      }>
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
                <Show when={d().has_logo} fallback={<h1 class="detail-title">{d().card.title}</h1>}>
                  <img class="detail-logo" src={api.seriesLogoUrl(props.id)} alt={d().card.title} />
                </Show>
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
                <Show when={d().cast.length > 0}>
                  <p class="series-overview">Cast · {d().cast.slice(0, 5).map((member) => member.name).join(', ')}</p>
                </Show>
              </div>

              <div class="season-chips">
                  <Show when={d().seasons.length > 0}>
                  <span class="season-label">Season</span>
                  <For each={d().seasons.map((entry) => entry.season)}>
                    {(number, i) => (
                      <div
                        class="chip season-chip"
                        classList={{ active: seasonIndex() === i() }}
                        data-focusable
                        onClick={(event) => {
                          nav.focus(event.currentTarget);
                          chooseSeason(i());
                        }}
                        on:activate={() => chooseSeason(i())}
                      >
                        {d().seasons[i()]?.title ?? (number === null ? 'All' : number === 0 ? 'Specials' : number)}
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

              <Show when={season()?.overview}>{(overview) => <p class="season-overview">{overview()}</p>}</Show>

              <div class="episode-viewport">
                <div
                  class="episode-list"
                  ref={list}
                  style={{ height: `${episodes().length * ROW_STEP}px`, transform: `translate3d(0, ${-offset()}px, 0)` }}
                  on:togglewatched={(ev: Event) => {
                    const row = (ev.target as HTMLElement).closest<HTMLElement>('.episode');
                    const e = episodes().find((episode) => episode.id === Number(row?.dataset.id));
                    if (e) void toggleWatched(e);
                  }}
                >
                  <For each={episodes().slice(span().start, span().end).map((episode) => episode.id)}>
                    {(id) => {
                      const initial = episodes().find((episode) => episode.id === id)!;
                      const index = () => episodeIndexes().get(id) ?? -1;
                      const e = () => episodes()[index()] ?? initial;
                      const resumeAt = () => (!e().watched && e().position_s >= MIN_RESUME_S ? e().position_s : null);
                      const runtime = () => {
                        const duration = e().duration_s;
                        const resume = resumeAt();
                        if (duration && resume) return `${minutes(duration - resume)} left`;
                        if (duration) return minutes(duration);
                        return e().runtime_min ? `${e().runtime_min}m` : '';
                      };
                      return (
                        <div
                          class="episode"
                          classList={{ watched: e().watched }}
                          data-focusable
                          data-action="Episode actions"
                          data-id={id}
                          data-index={index()}
                          style={{ top: `${index() * ROW_STEP}px` }}
                          on:activate={() => setActionsId(id)}
                        >
                          <div class="still">
                            <Show when={e().has_still}>
                              <img src={api.episodeStillUrl(e().id)} alt="" decoding="async" />
                            </Show>
                            <Show when={resumeAt() && e().duration_s}>
                              <div class="progress">
                                <div style={{ width: `${(100 * e().position_s) / e().duration_s!}%` }} />
                              </div>
                            </Show>
                            <Show when={e().watched}>
                              <div class="watched-mark">✓</div>
                            </Show>
                          </div>
                          <div class="episode-text">
                            <div class="episode-head">
                              <span class="code">{episodeCode(e())}</span>
                              <span class="episode-title">{e().title ?? ''}</span>
                            </div>
                            <Show when={e().overview} fallback={<Show when={d().kind === 'anime' && e().runtime_min === null && !e().has_still}><p class="episode-overview">Episode details unavailable</p></Show>}>
                              {(o) => <p class="episode-overview">{o()}</p>}
                            </Show>
                          </div>
                          <div class="episode-right">
                            <Show when={e().hdr === 'hlg' || e().hdr === 'dv8.4'}><span class="runtime">HLG · tone mapped to SDR</span></Show>
                            <span class="runtime">{runtime()}</span>
                            <span class="episode-action">Actions</span>
                          </div>
                        </div>
                      );
                    }}
                  </For>
                </div>
              </div>
            </div>
            <Show when={actionsEpisode()}>
              {(e) => <EpisodeActions episode={e()} close={(choice) => {
                const episode = e();
                setActionsId(undefined);
                focusRow(focusIndex());
                if (choice === 'watched') void toggleWatched(episode);
                else if (choice !== 'cancel') props.onPlay(episode.id, choice === 'start');
              }} />}
            </Show>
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
                  void load();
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

function EpisodeActions(props: { episode: EpisodeEntry; close: (choice: 'resume' | 'start' | 'watched' | 'cancel') => void }) {
  const canResume = () => !props.episode.watched && props.episode.position_s >= MIN_RESUME_S;
  const play = () => props.close(canResume() ? 'resume' : 'start');
  const restart = () => props.close('start');
  const watched = () => props.close('watched');
  let defaultButton!: HTMLButtonElement;
  onMount(() => {
    const untrap = pushTrap('episode-actions');
    const back = onBack(() => { props.close('cancel'); return true; });
    nav.focus(defaultButton);
    onCleanup(() => { back(); untrap(); });
  });
  return (
    <div class="resume-shade">
      <div class="resume-dialog" role="dialog" aria-modal="true" aria-label="Episode actions" data-region="episode-actions">
        <h2>{props.episode.title || episodeCode(props.episode) || 'Episode'}</h2>
        <button type="button" class="button primary" data-focusable ref={defaultButton} onClick={play} on:activate={play}>
          {canResume() ? `Resume at ${clock(props.episode.position_s)}` : 'Play'}
        </button>
        <Show when={canResume()}>
          <button type="button" class="button" data-focusable onClick={restart} on:activate={restart}>Start over</button>
        </Show>
        <button type="button" class="button" data-focusable onClick={watched} on:activate={watched}>{props.episode.watched ? 'Mark unwatched' : 'Mark watched'}</button>
      </div>
    </div>
  );
}
