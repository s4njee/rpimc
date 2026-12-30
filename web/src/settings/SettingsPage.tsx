import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { api, subscribe } from '../api/client';
import type { SourceKind } from '../api/generated/SourceKind';
import type { PhonePairing } from '../api/generated/PhonePairing';
import type { Preferences } from '../api/generated/Preferences';
import type { ProviderStatus } from '../api/generated/ProviderStatus';
import type { SettingsView } from '../api/generated/SettingsView';
import type { Selection } from '../library/LibraryPage';
import type { SourceStatus } from '../library/sourceStatus';
import { nav, onFocus, toast } from '../ui';
import { PathKeyboard } from './PathKeyboard';

const KINDS: SourceKind[] = ['movies', 'shows', 'anime', 'games'];
const LABELS = { movies: 'Movies', shows: 'TV Shows', anime: 'Anime', games: 'Games' };
const TITLE_LANGUAGES = ['auto', 'english', 'romaji', 'native'];
const BITSTREAM = [['ac3', 'AC-3'], ['eac3', 'E-AC-3'], ['dts', 'DTS'], ['truehd', 'TrueHD']] as const;
const languageList = (input: string) => input.split(',').map((s) => s.trim()).filter(Boolean);

function providerStatus(configured: boolean, state: ProviderStatus) {
  if (state.changed) return 'Saved. Restart to apply.';
  if (state.problem) return state.problem;
  if (!configured) return 'No key configured';
  return state.queued ? `Configured · ${state.queued} queued` : 'Configured · queue clear';
}

export function SettingsPage(props: {
  hidden: boolean;
  sourceStatus: SourceStatus;
  setupKind?: SourceKind;
  onOpenLibrary: (kind: SourceKind) => void;
  onOpen: (selection: Selection) => void;
  ref: (focus: (selection: Selection) => void) => void;
  theme: string;
  onTheme: () => void;
  accent: string;
  onAccent: (accent: string) => void;
}) {
  const status = props.sourceStatus;
  const [errors, setErrors] = createSignal<string[]>([]);
  const [name, setName] = createSignal('');
  const [path, setPath] = createSignal('');
  const [kind, setKind] = createSignal<SourceKind>(props.setupKind ?? 'movies');
  const [editingPath, setEditingPath] = createSignal(false);
  const [added, setAdded] = createSignal<{ kind: SourceKind; path: string }>();
  const [formMessage, setFormMessage] = createSignal('');
  const [library, setLibrary] = createStore<{ unmatched: { key: string; title: string; selection: Selection }[] }>({ unmatched: [] });
  const [pending, setPending] = createSignal(false);
  const [artBytes, setArtBytes] = createSignal<number>();
  const [prefs, setPrefs] = createSignal<Preferences>();
  const [settings, setSettings] = createSignal<SettingsView>();
  const [busy, setBusy] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [restarting, setRestarting] = createSignal(false);
  const [restartError, setRestartError] = createSignal('');
  const [tmdb, setTmdb] = createSignal<string>();
  const [omdb, setOmdb] = createSignal<string>();
  const [phone, setPhone] = createSignal<PhonePairing>();
  const [pairing, setPairing] = createSignal(false);
  const [accent, setAccent] = createSignal(props.accent);
  let phoneTimer = 0;
  let settingsTimer = 0;
  let settingsRequest = 0;
  let disposed = false;
  let page!: HTMLElement;
  let timer = 0;
  let libraryRequest = 0;
  let pathButton!: HTMLButtonElement;
  let addButton!: HTMLButtonElement;
  let viewButton: HTMLButtonElement | undefined;
  let restartButton: HTMLButtonElement | undefined;
  let phoneButton!: HTMLButtonElement;

  async function refreshLibrary() {
    const id = ++libraryRequest;
    const [movies, shows, anime] = await Promise.all([api.movies(), api.series('shows'), api.series('anime')]);
    if (id !== libraryRequest) return;
    const focused = nav.current;
    const index = focused && page.contains(focused)
      ? library.unmatched.findIndex((item) => item.key === focused.dataset.selection) : -1;
    setLibrary('unmatched', reconcile([
      ...movies.filter((item) => item.match_state === 'unmatched').map((item) => ({ title: item.title, selection: { id: item.id, section: 'movies' as const } })),
      ...shows.filter((item) => item.match_state === 'unmatched').map((item) => ({ title: item.title, selection: { id: item.id, section: 'shows' as const } })),
      ...anime.filter((item) => item.match_state === 'unmatched').map((item) => ({ title: item.title, selection: { id: item.id, section: 'anime' as const } })),
    ].map((item) => ({ ...item, key: `${item.selection.section}-${item.selection.id}` })), { key: 'key' }));
    if (index >= 0) queueMicrotask(() => {
      if (nav.current === focused && !nav.available(focused)) focusUnmatched(undefined, index);
    });
  }

  function focusUnmatched(selection?: Selection, index = 0) {
    const items = [...page.querySelectorAll<HTMLElement>('.settings-title-list [data-selection]')];
    const target = selection && items.find((el) => el.dataset.selection === `${selection.section}-${selection.id}`);
    nav.focus(target ?? items[Math.min(index, items.length - 1)]
      ?? page.querySelector<HTMLElement>('[data-region="maintenance"] [data-focusable]'));
  }

  function refresh() {
    void refreshLibrary().catch(() => {});
    void api.recentErrors().then(setErrors).catch(() => {});
  }

  async function loadSettings() {
    const id = ++settingsRequest;
    try {
      const view = await api.settings();
      if (id !== settingsRequest) return;
      setSettings(view);
      setBusy(view.playback_busy);
      // A phone save or a queue update should not discard edits on the TV.
      setPrefs((draft) => draft ?? view.preferences);
      if (phone() && !view.phone_pending) {
        clearTimeout(phoneTimer);
        setPhone(undefined);
        if (nav.current === phoneButton && restartButton?.isConnected) nav.focus(restartButton);
      }
      if (restarting() && !view.restart_required) {
        const restoreProviderFocus = nav.current === restartButton;
        setRestarting(false);
        if (restoreProviderFocus) nav.focus(phoneButton);
        toast('Saved settings applied');
      }
      return view;
    } catch (error) {
      if (id === settingsRequest && !settings() && !status.error()) toast((error as Error).message);
    }
  }

  function update<K extends keyof Preferences>(field: K, value: Preferences[K]) {
    setPrefs((before) => before && { ...before, [field]: value });
  }

  async function savePreferences() {
    const value = prefs();
    if (!value || saving() || restarting()) return;
    const trigger = nav.current;
    setSaving(true);
    try {
      await api.savePreferences(value);
      const view = await loadSettings();
      if (view?.restart_required && nav.current === trigger && restartButton?.isConnected) nav.focus(restartButton);
      toast('Preferences saved');
    } catch (error) { toast((error as Error).message); }
    finally { setSaving(false); }
  }

  async function saveKeys() {
    if (saving() || restarting()) return;
    if (tmdb() === undefined && omdb() === undefined) {
      toast('Enter a provider key first.');
      return;
    }
    const trigger = nav.current;
    const keys = { tmdb: tmdb(), omdb: omdb() };
    setSaving(true);
    try {
      await api.saveKeys(keys);
      if (tmdb() === keys.tmdb) setTmdb(undefined);
      if (omdb() === keys.omdb) setOmdb(undefined);
      const view = await loadSettings();
      if (view?.restart_required && nav.current === trigger && restartButton?.isConnected) nav.focus(restartButton);
      toast('Keys saved');
    } catch (error) { toast((error as Error).message); }
    finally { setSaving(false); }
  }

  async function pairPhone() {
    if (pairing() || restarting()) return;
    setPairing(true);
    try {
      const issued = await api.pairPhone();
      if (disposed) return;
      setPhone(issued);
      clearTimeout(phoneTimer);
      phoneTimer = window.setTimeout(() => setPhone(undefined), issued.expires_in * 1000);
      // Supersede any Settings read begun before this code was issued.
      void loadSettings();
    } catch (error) { toast((error as Error).message); }
    finally { setPairing(false); }
  }

  async function restart() {
    if (!settings()?.restart_available || busy() || restarting() || saving()) return;
    setRestartError('');
    setRestarting(true);
    try {
      await api.restart();
    } catch (error) {
      setRestartError((error as Error).message);
      setRestarting(false);
      void loadSettings();
    }
  }

  async function addSource() {
    if (pending()) return;
    const folder = path();
    if (!folder.startsWith('/')) {
      setFormMessage('Enter an absolute folder path beginning with /.');
      nav.focus(pathButton);
      return;
    }
    const enteredName = name();
    const newSource = { name: enteredName.trim() || folder.split('/').filter(Boolean).at(-1) || 'Root folder', path: folder, kind: kind() };
    const focusAtSubmit = nav.current;
    setFormMessage('');
    setPending(true);
    try {
      await api.addSource(newSource);
      setAdded(newSource);
      if (name() === enteredName) setName('');
      if (path() === folder) setPath('');
      void status.refresh();
      queueMicrotask(() => {
        if (nav.current === focusAtSubmit && viewButton?.isConnected) nav.focus(viewButton);
      });
    } catch (error) {
      setFormMessage((error as Error).message);
    } finally {
      setPending(false);
    }
  }

  async function disableSource(id: number) {
    try {
      await api.disableSource(id);
      if (added()?.path === status.sources().find((source) => source.id === id)?.path) setAdded(undefined);
      await status.refresh();
      if (pathButton?.isConnected) nav.focus(pathButton);
    } catch (error) {
      toast((error as Error).message);
    }
  }

  onMount(() => {
    if (props.setupKind) nav.focus(pathButton);
    props.ref((selection) => queueMicrotask(() => focusUnmatched(selection)));
    refresh();
    void loadSettings();
    void api.artSize().then(setArtBytes).catch(() => {});
    const unsubscribe = subscribe((event) => {
      if (event.type === 'player') setBusy(event.status.state !== 'idle');
      if (event.type === 'settings_changed') void loadSettings();
      if (event.type === 'provider_problem' || event.type === 'matching' && ['tmdb', 'series:tmdb', 'omdb'].includes(event.provider)) {
        if (!settingsTimer) settingsTimer = window.setTimeout(() => {
          settingsTimer = 0;
          void loadSettings();
        }, 250);
      }
      if (event.type === 'provider_problem') setErrors((old) => [event.message, ...old.filter((message) => message !== event.message)].slice(0, 12));
      if (event.type === 'library' || event.type === 'scanned') {
        clearTimeout(timer);
        timer = window.setTimeout(refresh, 400);
      }
    }, () => {
      refresh();
      void loadSettings();
    });
    const stopFocus = onFocus((el) => {
      if (page.contains(el)) el.scrollIntoView({ block: 'nearest' });
    });
    onCleanup(() => {
      disposed = true;
      unsubscribe();
      stopFocus();
      clearTimeout(timer);
      clearTimeout(phoneTimer);
      clearTimeout(settingsTimer);
      libraryRequest++;
      settingsRequest++;
    });
  });

  return (
    <main class="page library-page settings-page" ref={page} style={{ display: props.hidden ? 'none' : undefined }}>
      <h1>Settings</h1>
      <Show when={settings()?.restart_required || restarting()}>
        <section class="settings-group settings-restart" data-region="restart">
          <h2>Apply saved changes</h2>
          <p role="status">{restarting() ? 'Restarting rpimc…' : busy() ? 'Stop playback to apply your saved changes.' : 'Restart rpimc to apply your saved changes.'}</p>
          <Show when={settings()?.restart_available}>
            <button type="button" class="chip" data-focusable data-action="Restart rpimc" ref={restartButton}
              aria-disabled={busy() || saving() || restarting()} onClick={() => void restart()} on:activate={() => void restart()}>
              {restarting() ? 'Restarting…' : 'Restart rpimc'}
            </button>
          </Show>
          <Show when={restartError()}><p role="alert">{restartError()}</p></Show>
        </section>
      </Show>
      <section class="settings-group" data-region="grid">
        <h2>Sources</h2>
        <Show when={status.error()}><p class="sub">{status.error()}</p></Show>
        <For each={status.sources()}>
          {(source) => (
            <div class="settings-source">
              <div><strong>{source.name}</strong><small>{source.path}</small></div>
              <span>{LABELS[source.kind]}</span>
              <span class="source-health" role="status">{status.label(source)}</span>
              <Show when={source.managed}>
                <Action label="Remove" act={() => void disableSource(source.id)} />
              </Show>
            </div>
          )}
        </For>
        <p>Choose a folder on this device or a mounted share. Provider keys are optional.</p>
        <div class="source-form">
          <input class="search-input" data-focusable aria-label="Source name" placeholder="Name (optional)" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
          <button type="button" class="chip source-path" data-focusable ref={pathButton} aria-label="Edit folder path"
            onClick={() => setEditingPath(true)} on:activate={() => setEditingPath(true)}>{path() || 'Enter folder path'}</button>
          <Action label={LABELS[kind()]} act={() => setKind(KINDS[(KINDS.indexOf(kind()) + 1) % KINDS.length])} />
          <button type="button" class="chip" data-focusable ref={addButton} aria-disabled={pending()}
            onClick={() => void addSource()} on:activate={() => void addSource()}>{pending() ? 'Adding…' : 'Add folder'}</button>
        </div>
        <Show when={formMessage()}><p role="alert">{formMessage()}</p></Show>
        <Show when={added()}>{(source) => (
          <div class="source-added">
            <p role="status">Folder added. {status.sources().find((entry) => entry.path === source().path)?.name ?? source().path}</p>
            <button type="button" class="chip" data-focusable ref={viewButton}
              onClick={() => props.onOpenLibrary(source().kind)} on:activate={() => props.onOpenLibrary(source().kind)}>Open {LABELS[source().kind]}</button>
          </div>
        )}</Show>
        <Show when={status.sources().length > 0}>
          <Action label="Rescan sources" act={() => void api.rescan().then(() => toast('Rescan requested'), (error) => toast(error.message))} />
        </Show>
        <Show when={editingPath()}>
          <PathKeyboard value={path()} close={(value) => {
            if (value !== undefined) {
              setPath(value);
              setFormMessage('');
            }
            setEditingPath(false);
            nav.focus(value === undefined ? pathButton : addButton);
          }} />
        </Show>
      </section>
      <Show when={prefs()}>
        {(p) => (
          <>
            <section class="settings-group" data-region="providers">
              <h2>Metadata providers</h2>
              <div class="settings-form">
                <TextOption label="Metadata language" text={p().language} change={(s) => update('language', s)} />
                <TextOption label="Region" text={p().region} change={(s) => update('region', s.toUpperCase())} />
                <Action label={`Anime titles · ${p().anime_titles}`} act={() => update('anime_titles', TITLE_LANGUAGES[(TITLE_LANGUAGES.indexOf(p().anime_titles) + 1) % TITLE_LANGUAGES.length])} />
              </div>
              <div class="settings-form">
                <TextOption label="TMDB key or read token" secret text={tmdb() ?? ''} placeholder={settings()?.tmdb_configured ? 'Configured' : 'Enter key'} change={setTmdb} />
                <TextOption label="OMDb key" secret text={omdb() ?? ''} placeholder={settings()?.omdb_configured ? 'Configured' : 'Optional'} change={setOmdb} />
                <Action label="Save keys" act={() => void saveKeys()} />
                <button type="button" class="chip" data-focusable ref={phoneButton}
                  onClick={() => void pairPhone()} on:activate={() => void pairPhone()}>Enter keys from phone</button>
              </div>
              <Show when={settings()}>{(view) => (
                <div class="provider-status" role="status">
                  <p>TMDB · {providerStatus(view().tmdb_configured, view().tmdb)}</p>
                  <p>OMDb · {providerStatus(view().omdb_configured, view().omdb)}</p>
                </div>
              )}</Show>
              <Show when={phone()}>{(pairing) => (
                <div class="phone-pairing" role="status">
                  <img src={`data:image/svg+xml,${encodeURIComponent(pairing().qr_svg)}`} alt="Scan to open the provider keys page" />
                  <div><p>{pairing().url}</p><strong>{pairing().code}</strong><p>Code expires in five minutes.</p></div>
                </div>
              )}</Show>
              <Action label="Save metadata preferences" act={() => void savePreferences()} />
            </section>
            <section class="settings-group" data-region="playback">
              <h2>Playback</h2>
              <div class="settings-form">
                <Action label={`Refresh-rate matching · ${p().match_refresh_rate ? 'On' : 'Off'}`} act={() => update('match_refresh_rate', !p().match_refresh_rate)} />
                <Action label={`HDR · ${p().hdr_enabled ? 'Auto' : 'Tone map to SDR'}`} act={() => update('hdr_enabled', !p().hdr_enabled)} />
              </div>
              <div class="settings-form">
                <label>Audio languages<input class="search-input" data-focusable placeholder="eng, jpn" onChange={(e) => update('audio_languages', languageList(e.currentTarget.value))} value={p().audio_languages.join(', ')} /></label>
                <label>Subtitle languages<input class="search-input" data-focusable placeholder="eng, jpn" onChange={(e) => update('subtitle_languages', languageList(e.currentTarget.value))} value={p().subtitle_languages.join(', ')} /></label>
              </div>
              <p>Audio passthrough</p>
              <div class="settings-form">
                <For each={BITSTREAM}>
                  {([format, label]) => <Action label={`${label} · ${p().bitstream.includes(format) ? 'On' : 'Off'}`} act={() => update('bitstream', p().bitstream.includes(format) ? p().bitstream.filter((f) => f !== format) : [...p().bitstream, format])} />}
                </For>
              </div>
              <Action label="Save playback preferences" act={() => void savePreferences()} />
            </section>
          </>
        )}
      </Show>
      <section class="settings-group" data-region="appearance">
        <h2>Appearance</h2>
        <div class="settings-form">
          <Action label={`Theme · ${props.theme}`} act={props.onTheme} />
          <TextOption label="Focus accent" text={accent()} placeholder="#RRGGBB" change={setAccent} />
          <Action label="Apply accent" act={() => {
            if (accent() && !/^#[0-9a-f]{6}$/i.test(accent())) { toast('Use a color such as #3D60C4.'); return; }
            props.onAccent(accent());
          }} />
        </div>
      </section>
      <section class="settings-group" data-region="maintenance">
        <h2>Library</h2>
        <Action label="Rescan library" act={() => void api.rescan().then(() => toast('Rescan requested'), (error) => toast(error.message))} />
        <Show when={artBytes() !== undefined}>
          <p>Artwork cache · {((artBytes() ?? 0) / (1024 * 1024)).toFixed(1)} MiB</p>
        </Show>
        <h3>Unmatched titles</h3>
        <Show when={library.unmatched.length} fallback={<p class="sub">No unmatched titles.</p>}>
          <div class="settings-title-list">
            <For each={library.unmatched}>{(item) => (
              <Action label={item.title} selection={item.selection} act={() => props.onOpen(item.selection)} />
            )}</For>
          </div>
        </Show>
      </section>
      <section class="settings-group" data-region="diagnostics">
        <h2>Recent errors</h2>
        <Show when={errors().length} fallback={<p class="sub">No recent provider errors.</p>}>
          <ul><For each={errors()}>{(error) => <li>{error}</li>}</For></ul>
        </Show>
      </section>
      <section class="settings-group" data-region="about">
        <h2>About</h2>
        <img class="tmdb-credit" src="/tmdb.svg" alt="The Movie Database" />
        <p>This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
        <p>Anime metadata by AniList. Additional movie ratings by OMDb.</p>
      </section>
    </main>
  );
}

function TextOption(props: { label: string; text: string; change: (value: string) => void; secret?: boolean; placeholder?: string }) {
  return <label>{props.label}<input class="search-input" data-focusable type={props.secret ? 'password' : 'text'} placeholder={props.placeholder} value={props.text} autocomplete="off" onInput={(e) => props.change(e.currentTarget.value)} /></label>;
}

function Action(props: { label: string; act: () => void; selection?: Selection }) {
  return (
    <button type="button" class="chip" data-focusable
      data-selection={props.selection ? `${props.selection.section}-${props.selection.id}` : undefined}
      onClick={props.act} on:activate={props.act}>{props.label}</button>
  );
}
