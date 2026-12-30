import { For, Show, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { api, subscribe } from '../api/client';
import type { Folder } from '../api/generated/Folder';
import type { ShareList } from '../api/generated/ShareList';
import { nav, onBack, onFocus, toast } from '../ui';
import { type Place, type Row, childPath, fileRow, parentOf, resumeAt, shareRow } from './model';

/** Row height plus gap (app.css .file-row). */
const ROW_STEP = 88;
const VISIBLE_ROWS = 9;
/** Rows rendered beyond those in view. */
const OVERSCAN = 5;

/**
 * Files: the shares found on the network, then their folders. Any video
 * plays from here, whether or not a library holds it. Rows are windowed, so
 * a folder of thousands costs what a short one does.
 */
export function FilesPage(props: { onPlay: (request: () => Promise<unknown>) => void }) {
  const [shares, setShares] = createSignal<ShareList | null>(null);
  const [place, setPlace] = createSignal<Place | null>(null);
  const [folder, setFolder] = createSignal<Folder | null>(null);
  const [opening, setOpening] = createSignal(false);
  const [focusIndex, setFocusIndex] = createSignal(0);
  let list!: HTMLDivElement;
  /** Numbers the loads: a slow answer never replaces a newer one. */
  let latest = 0;

  const rows = createMemo((): Row[] =>
    place() ? (folder()?.entries ?? []).map(fileRow) : (shares()?.shares ?? []).map(shareRow),
  );
  // By index, so a refresh updates the focused row instead of replacing it.
  const visible = createMemo(() => {
    const start = Math.max(0, focusIndex() - VISIBLE_ROWS - OVERSCAN);
    const end = Math.min(rows().length, focusIndex() + VISIBLE_ROWS + OVERSCAN);
    return Array.from({ length: Math.max(0, end - start) }, (_, i) => start + i);
  });
  const offset = () => Math.max(0, Math.min(focusIndex() - 3, rows().length - VISIBLE_ROWS)) * ROW_STEP;

  const inPage = () => !nav.current?.isConnected || nav.current.closest('.files') !== null;

  /** Puts focus on a row, unless the viewer has moved to the rail. */
  function focusRow(i: number) {
    const at = Math.max(0, Math.min(i, rows().length - 1));
    setFocusIndex(at);
    queueMicrotask(() => {
      if (!inPage()) return;
      nav.focus(
        list?.querySelector<HTMLElement>(`[data-index="${at}"]`) ??
          document.querySelector<HTMLElement>('.files [data-focusable]'),
      );
    });
  }

  async function loadShares(land?: string) {
    const load = ++latest;
    try {
      const found = await api.shares();
      if (load !== latest) return;
      const key = land ?? (place() ? undefined : rows()[focusIndex()]?.key);
      setShares(found);
      setFolder(null);
      setPlace(null);
      focusRow(rows().findIndex((r) => r.key === key));
    } catch {
      // Reconnecting: loaded again then.
    }
  }

  /** Shows a folder, landing on the entry named `land` (else the first). */
  async function open(to: Place, land?: string) {
    const load = ++latest;
    setOpening(true);
    try {
      const found = await api.folder(to.share.id, to.path);
      if (load !== latest) return;
      setFolder(found);
      setPlace(to);
      focusRow(found.entries.findIndex((e) => e.name === land));
    } catch (e) {
      if (load === latest) toast(`${(e as Error).message}`, 6000);
    } finally {
      if (load === latest) setOpening(false);
    }
  }

  function up(): boolean {
    const here = place();
    if (!here) return false;
    const to = parentOf(here);
    setOpening(false);
    if (to.place) void open(to.place, to.name);
    else void loadShares(to.name);
    return true;
  }

  async function activate(i: number) {
    const here = place();
    if (!here) {
      const share = shares()?.shares[i];
      if (share) await open({ share, path: '' });
      return;
    }
    const entry = folder()?.entries[i];
    if (!entry) return;
    const path = childPath(here.path, entry.name);
    if (entry.kind === 'folder') return open({ share: here.share, path });
    props.onPlay(() => api.playFile(here.share.id, path, resumeAt(entry) === null));
  }

  function toggleWatched(i: number) {
    const here = place();
    const entry = folder()?.entries[i];
    if (!here || entry?.kind !== 'video') return;
    api
      .setFileWatched(here.share.id, childPath(here.path, entry.name), !entry.watched)
      .catch((e: Error) => toast(e.message, 6000));
  }

  /** Reads the current list again, staying on the same row. */
  function reload() {
    const here = place();
    if (opening()) return;
    if (here) void open(here, folder()?.entries[focusIndex()]?.name);
    else void loadShares();
  }

  async function search() {
    await api.searchShares().catch(() => {});
    toast('Looking for file servers', 2500);
  }

  onMount(() => {
    void loadShares();
    // A server switched on since the last search shows up without waiting.
    void api.searchShares().catch(() => {});
    let timer = 0;
    const unsubscribe = subscribe(
      (e) => {
        if (e.type === 'shares' && !place() && !opening()) void loadShares();
        // Play state changed.
        if (e.type === 'library' && place()) {
          clearTimeout(timer);
          timer = window.setTimeout(reload, 400);
        }
      },
      reload,
    );
    const stopFocus = onFocus((el) => {
      if (el.classList.contains('file-row')) setFocusIndex(Number(el.dataset.index));
    });
    const stopBack = onBack(up);
    onCleanup(() => {
      latest++;
      unsubscribe();
      stopFocus();
      stopBack();
      clearTimeout(timer);
    });
  });

  const heading = () => {
    const here = place();
    if (!here) return 'Files';
    return here.path.split('/').at(-1) || here.share.name;
  };
  const sub = () => {
    const here = place();
    if (opening()) return 'Opening…';
    if (here) {
      const top = here.share.protocol === 'smb' ? here.share.name : here.share.remote;
      const n = rows().length;
      return `${here.share.server} · ${childPath(top, here.path).replace(/\/$/, '')} · ${n} ${n === 1 ? 'item' : 'items'}`;
    }
    if (!shares() || shares()!.searching) return 'Looking for file servers…';
    const servers = [...new Set(shares()!.shares.map((s) => s.server))];
    return servers.length > 0 ? `On the network: ${servers.join(', ')}` : 'No file servers found';
  };
  const indexOf = (e: Event) => Number((e.target as HTMLElement).closest<HTMLElement>('.file-row')?.dataset.index);

  return (
    <main class="page files">
      <header class="page-head">
        <div class="files-head">
          <h1>{heading()}</h1>
          <div class="sub">{sub()}</div>
        </div>
      </header>

      <Show
        when={rows().length > 0}
        fallback={
          <div class="empty" data-region="grid">
            <Show
              when={place()}
              fallback={
                <Show when={shares() && !shares()!.searching}>
                  <Show
                    when={shares()!.enabled}
                    fallback={
                      <p>
                        Finding file servers is off. Set <code>discover = true</code> under <code>[shares]</code> in{' '}
                        <code>~/.config/rpimc/config.toml</code> and restart rpimc.
                      </p>
                    }
                  >
                    <h2>No file servers yet</h2>
                    <p>
                      Turn on the computer that holds your media. It needs to share its folders over NFS or SMB and
                      announce itself with Avahi; <code>packaging/server/advertise-nfs.sh</code> sets that up.
                    </p>
                    <div class="files-actions">
                      <div class="chip" data-focusable on:activate={() => void search()}>
                        Search again
                      </div>
                    </div>
                  </Show>
                </Show>
              }
            >
              <p>
                {folder()?.empty_videos ? 'Only empty (0 byte) videos here: nothing in them plays.' : 'No videos or folders here.'}
              </p>
              <div class="files-actions">
                <div class="chip" data-focusable on:activate={() => void up()}>
                  Back
                </div>
              </div>
            </Show>
          </div>
        }
      >
        <div class="files-viewport">
          <div
            class="files-list"
            data-region="grid"
            ref={list}
            style={{ height: `${rows().length * ROW_STEP}px`, transform: `translate3d(0, ${-offset()}px, 0)` }}
            on:activate={(e: Event) => void activate(indexOf(e))}
            onClick={(e) => { const i = indexOf(e); if (!Number.isNaN(i)) { focusRow(i); void activate(i); } }}
            on:togglewatched={(e: Event) => toggleWatched(indexOf(e))}
          >
            <For each={visible()}>
              {(i) => (
                <div
                  class="file-row"
                  classList={{ seen: rows()[i]?.watched }}
                  data-focusable
                  data-index={i}
                  style={{ top: `${i * ROW_STEP}px` }}
                >
                  <span class="file-icon">
                    <Show when={rows()[i]?.icon !== 'video'} fallback="▶">
                      <span class="folder-glyph" />
                    </Show>
                  </span>
                  <span class="file-name">{rows()[i]?.title}</span>
                  <Show when={rows()[i]?.watched}>
                    <span class="file-seen">✓</span>
                  </Show>
                  <span class="file-meta">{rows()[i]?.meta}</span>
                  <span class="file-action">{rows()[i]?.action}</span>
                  <Show when={rows()[i]?.progress}>
                    {(share) => (
                      <div class="progress">
                        <div style={{ width: `${share() * 100}%` }} />
                      </div>
                    )}
                  </Show>
                </div>
              )}
            </For>
          </div>
        </div>
      </Show>
    </main>
  );
}
