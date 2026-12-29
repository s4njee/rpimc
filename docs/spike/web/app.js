import { createNav } from './nav.js';

const $ = (id) => document.getElementById(id);
const grid = $('grid');
const params = new URLSearchParams(location.search);
const THEMES = ['atrium', 'ember'];
const ROW_GAP = 40; // matches .grid row gap

const state = {
  items: [],
  profiles: [],
  profile: null,
  playing: false,
  benching: false,
};

// --- layout ---------------------------------------------------------------

// The page is authored at 1920×1080. Zoom it to the real viewport so the
// same CSS renders at 1080p or natively at 4K.
function fit() {
  document.documentElement.style.zoom = String(innerWidth / 1920);
}
addEventListener('resize', fit);
fit();

let gridOffset = 0;

// Keep the focused card on the second visible row, scrolling the grid with
// a compositor-only transform.
function scrollGridTo(card) {
  const viewport = grid.parentElement;
  const max = Math.max(0, grid.offsetHeight - viewport.clientHeight + 96);
  const target = Math.min(max, Math.max(0, card.offsetTop - (card.offsetHeight + ROW_GAP)));
  if (target !== gridOffset) {
    gridOffset = target;
    if (params.has('native')) viewport.scrollTo({ top: target, behavior: 'smooth' });
    else grid.style.transform = `translate3d(0, ${-target}px, 0)`;
  }
}

// --- server ---------------------------------------------------------------

const api = {
  get: (path) => fetch(path).then((r) => r.json()),
  post: (path, body = {}) => fetch(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  }).then((r) => r.json()),
};

let saveTimer = null;
function saveUiState(patch) {
  Object.assign(uiState, patch);
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => api.post('/api/ui-state', uiState), 300);
}
let uiState = {};

// --- rendering ------------------------------------------------------------

const escape = (s) => s.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

// Diagnostic switches: ?noimg drops poster images, ?cards=N caps the grid.
// ?flat, ?layers and ?native toggle the styles.css benchmark switches.
const NO_IMG = params.has('noimg');
for (const flag of ['flat', 'layers', 'native']) {
  if (params.has(flag)) document.documentElement.classList.add(flag);
}
const MAX_CARDS = Number(params.get('cards')) || Infinity;

function render(items) {
  grid.innerHTML = items.slice(0, MAX_CARDS).map((it) => `
    <div class="card${it.synthetic ? '' : ' clip'}" data-focusable data-action="play" data-id="${it.id}">
      <div class="poster">${NO_IMG ? '' : `<img src="/poster/${it.id}" decoding="async" alt="">`}</div>
      <div class="card-title">${escape(it.title)}</div>
      <div class="card-meta">${it.synthetic ? `${it.year} · ${it.minutes} min` : escape(it.clip)}</div>
    </div>`).join('');
  gridOffset = -1;
  const first = grid.firstElementChild;
  if (first) scrollGridTo(first);
}

const FILTERS = {
  'All': (items) => items,
  'Test clips': (items) => items.filter((it) => !it.synthetic),
  '4K': (items) => items.filter((it) => !it.synthetic && /2160|4k/i.test(it.clip)),
  'Recently added': (items) => [...items].reverse(),
};

function toast(text, ms = 4000) {
  const el = $('toast');
  el.textContent = text;
  el.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { el.hidden = true; }, ms);
}

function tickClock() {
  $('clock').textContent = new Date().toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
}

function setTheme(name) {
  document.documentElement.dataset.theme = name;
  saveUiState({ theme: name });
  // Column count is a theme token; re-pin the scroll for the new layout.
  if (nav.current?.classList.contains('card')) requestAnimationFrame(() => scrollGridTo(nav.current));
}

function setProfile(name) {
  state.profile = name;
  $('profile').textContent = name;
  saveUiState({ profile: name });
}

// --- navigation and actions -----------------------------------------------

const nav = createNav({
  onFocus(el) {
    if (el.classList.contains('card')) {
      scrollGridTo(el);
      saveUiState({ focusId: el.dataset.id });
    }
  },
});

async function activate(el) {
  switch (el.dataset.action) {
    case 'play': {
      const res = await api.post('/api/play', { id: Number(el.dataset.id), profile: state.profile });
      if (res.error) toast(`Can't play: ${res.error}`);
      break;
    }
    case 'theme':
      setTheme(THEMES[(THEMES.indexOf(document.documentElement.dataset.theme) + 1) % THEMES.length]);
      break;
    case 'profile':
      cycleProfile();
      break;
    case 'chip':
      document.querySelectorAll('.chip[data-action="chip"]').forEach((c) => c.classList.toggle('active', c === el));
      render(FILTERS[el.textContent.trim()](state.items));
      break;
    case 'bench':
      runBench();
      break;
  }
}

function cycleProfile() {
  const i = state.profiles.indexOf(state.profile);
  setProfile(state.profiles[(i + 1) % state.profiles.length]);
  toast(`Player: ${state.profile}`, 1500);
}

function back() {
  if (state.benching) state.benching = false;
  else if (state.playing) api.post('/api/stop');
}

const KEY_DIRS = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right' };

addEventListener('keydown', (e) => {
  if (e.key === 'Escape' || e.key === 'Backspace') { back(); e.preventDefault(); return; }
  if (state.benching) return;
  const dir = KEY_DIRS[e.key];
  if (dir) { nav.move(dir); e.preventDefault(); return; }
  switch (e.key.toLowerCase()) {
    case 'enter': if (nav.current) activate(nav.current); break;
    case 'p': cycleProfile(); break;
    case 't': activate({ dataset: { action: 'theme' } }); break;
    case 'f': toggleHud(); break;
    case 'g': runBench(); break;
    default: return;
  }
  e.preventDefault();
});

// Gamepad: standard mapping, D-pad 12–15, A 0, B 1, with key-style repeat.
const PAD = { 12: 'up', 13: 'down', 14: 'left', 15: 'right', 0: 'a', 1: 'b' };
const held = new Map();
function pollPads(t) {
  for (const pad of navigator.getGamepads?.() ?? []) {
    if (!pad) continue;
    for (const [index, name] of Object.entries(PAD)) {
      const pressed = pad.buttons[index]?.pressed;
      const since = held.get(name);
      if (!pressed) { held.delete(name); continue; }
      const fire = since === undefined || (t - since.t0 > 400 && t - since.last > 110);
      if (since === undefined) held.set(name, { t0: t, last: t });
      else if (fire) since.last = t;
      if (!fire || state.benching) continue;
      if (name === 'a') nav.current && activate(nav.current);
      else if (name === 'b') back();
      else nav.move(name);
    }
  }
  requestAnimationFrame(pollPads);
}
addEventListener('gamepadconnected', () => {
  if (!held.size) toast('Controller connected', 1500);
  requestAnimationFrame(pollPads);
}, { once: true });

// --- frame timing ---------------------------------------------------------

// rAF loops cost power and GPU time, so the meter only runs while shown.
let hudOn = false;
function toggleHud() {
  hudOn = !hudOn;
  $('hud').hidden = !hudOn;
  if (!hudOn) return;
  let last = performance.now(), frames = 0, worst = 0, windowStart = last;
  const tick = (t) => {
    if (!hudOn) return;
    const d = t - last;
    last = t;
    frames++;
    worst = Math.max(worst, d);
    if (t - windowStart >= 500) {
      const fps = (frames * 1000) / (t - windowStart);
      $('hud').textContent = `${fps.toFixed(0)} fps  worst ${worst.toFixed(1)} ms\n${innerWidth}×${innerHeight} @${devicePixelRatio}x`;
      frames = 0; worst = 0; windowStart = t;
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Drives focus through the grid like a held D-pad (zig-zag right/down,
// reversing at the edges) and records every frame interval.
async function runBench({ seconds = Number(params.get('seconds') || 20), stepMs = Number(params.get('step') || 120) } = {}) {
  if (state.benching) return;
  const first = grid.querySelector('.card');
  if (!first) return;
  state.benching = true;
  toast(`Benchmark: ${seconds} s, a move every ${stepMs} ms (B to cancel)`, 2500);
  nav.focus(first);
  await sleep(800);

  const deltas = [];
  let running = true, last = 0;
  const frame = (t) => {
    if (last) deltas.push(t - last);
    last = t;
    if (running) requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);

  // mode=idle measures frame delivery with nothing changing; h moves focus
  // along a row only (repaint, no scroll); v moves down columns only (scroll).
  const mode = params.get('mode') || 'nav';
  let v = 'down', h = 'right', step = 0;
  const end = performance.now() + seconds * 1000;
  while (state.benching && performance.now() < end) {
    const vertical = mode === 'v' || (mode === 'nav' && step++ % 2);
    if (mode === 'idle') {
      // nothing: frames only
    } else if (vertical) {
      if (!nav.move(v, 'grid')) { v = v === 'down' ? 'up' : 'down'; nav.move(v, 'grid'); }
    } else if (!nav.move(h, 'grid')) {
      h = h === 'right' ? 'left' : 'right';
      nav.move(h, 'grid');
    }
    await sleep(stepMs);
  }
  running = false;
  const cancelled = !state.benching;
  state.benching = false;
  if (cancelled) { toast('Benchmark cancelled', 1500); return; }

  const sorted = [...deltas].sort((a, b) => a - b);
  const pct = (p) => +sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))].toFixed(2);
  const total = deltas.reduce((a, b) => a + b, 0);
  const result = {
    ua: navigator.userAgent,
    viewport: `${innerWidth}x${innerHeight}`,
    dpr: devicePixelRatio,
    theme: document.documentElement.dataset.theme,
    cards: grid.children.length,
    mode,
    seconds,
    stepMs,
    frames: deltas.length,
    fps: +((deltas.length * 1000) / total).toFixed(1),
    p50_ms: pct(0.5),
    p95_ms: pct(0.95),
    p99_ms: pct(0.99),
    max_ms: +sorted[sorted.length - 1].toFixed(2),
    // Relative to the measured refresh interval, so 30 Hz and 60 Hz modes compare.
    missed_1: deltas.filter((d) => d > pct(0.5) * 1.5).length,
    over_50ms: deltas.filter((d) => d > 50).length,
    label: params.get('label') || null,
  };
  api.post('/api/bench', result);
  toast(`${result.fps} fps · p95 ${result.p95_ms} ms · p99 ${result.p99_ms} ms · max ${result.max_ms} ms\n` +
        `${result.missed_1} of ${result.frames} frames missed a refresh`, 10000);
}

// --- playback events ------------------------------------------------------

function fmtStats(s) {
  const lines = [];
  if (s.pos != null) lines.push(`position   ${s.pos.toFixed(1)} s`);
  if (s['hwdec-current'] !== undefined) lines.push(`hwdec      ${s['hwdec-current'] || 'none'}`);
  if (s.width) lines.push(`video      ${s.width}×${s.height} ${s['video-codec'] ?? ''}`);
  if (s['frame-drop-count'] != null) lines.push(`dropped    ${s['frame-drop-count']} (decoder ${s['decoder-frame-drop-count'] ?? 0})`);
  if (s['vo-delayed-frame-count'] != null) lines.push(`delayed    ${s['vo-delayed-frame-count']}`);
  return lines.join('\n');
}

function listen() {
  const es = new EventSource('/api/events');
  es.onmessage = (msg) => {
    const ev = JSON.parse(msg.data);
    if (ev.type === 'player') {
      state.playing = ev.state !== 'idle';
      $('now-playing').hidden = !state.playing;
      if (ev.state === 'starting') {
        $('np-title').textContent = ev.title;
        $('np-stats').textContent = `starting ${ev.profile}…`;
      }
    } else if (ev.type === 'stats') {
      $('np-stats').textContent = fmtStats(ev);
    }
  };
}

// --- boot -----------------------------------------------------------------

async function boot() {
  const [config, items, saved] = await Promise.all([
    api.get('/api/config'), api.get('/api/library'), api.get('/api/ui-state'),
  ]);
  uiState = saved;
  state.items = items;
  state.profiles = config.profiles;
  $('host').textContent = config.host;
  $('count').textContent = `${items.length} films`;
  setProfile(saved.profile && config.profiles.includes(saved.profile) ? saved.profile : config.profile);
  if (saved.theme) setTheme(saved.theme);
  tickClock();
  setInterval(tickClock, 30000);
  render(items);

  // After a handoff the webview is a fresh process: put focus back.
  const restored = saved.focusId && grid.querySelector(`[data-id="${saved.focusId}"]`);
  nav.focus(restored || document.querySelector('[data-focus-default]'));
  listen();
  api.post('/api/ready', { loadMs: Math.round(performance.now()) });

  if (params.has('hud')) toggleHud();
  if (params.has('bench')) setTimeout(() => runBench(), 2000);
}

boot();
