import type { Nav } from './nav/nav';

// Frame-time benchmark, ported from the spike. Drives focus through a region
// like a held D-pad and records every frame interval; tools/bench.sh runs it
// on the Pi through ?bench and checks the result against docs/plan.md's budgets.
//
// ?bench           run once the page is up
// ?mode=nav|h|v|idle   zig-zag, along rows, down columns, no input
// ?seconds, ?step  duration and ms between moves; ?label tags the result

export interface BenchResult {
  ua: string;
  viewport: string;
  theme: string | undefined;
  cards: number;
  mode: string;
  seconds: number;
  stepMs: number;
  frames: number;
  fps: number;
  p50_ms: number;
  p95_ms: number;
  p99_ms: number;
  max_ms: number;
  missed_1: number;
  over_50ms: number;
  label: string | null;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function runBench(
  nav: Nav,
  region: string,
  params: URLSearchParams,
  cancelled: () => boolean,
): Promise<BenchResult | null> {
  const first = document.querySelector<HTMLElement>(`[data-region="${region}"] [data-focusable]`);
  if (!first) return null;
  const seconds = Number(params.get('seconds') || 20);
  const stepMs = Number(params.get('step') || 120);
  const mode = params.get('mode') || 'nav';
  nav.focus(first);
  await sleep(800);

  const deltas: number[] = [];
  let running = true;
  let last = 0;
  const frame = (t: number) => {
    if (last) deltas.push(t - last);
    last = t;
    if (running) requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);

  let v: 'down' | 'up' = 'down';
  let h: 'right' | 'left' = 'right';
  let step = 0;
  const end = performance.now() + seconds * 1000;
  while (!cancelled() && performance.now() < end) {
    const vertical = mode === 'v' || (mode === 'nav' && step++ % 2 === 1);
    if (mode === 'idle') {
      // frames only
    } else if (vertical) {
      if (!nav.move(v, region)) {
        v = v === 'down' ? 'up' : 'down';
        nav.move(v, region);
      }
    } else if (!nav.move(h, region)) {
      h = h === 'right' ? 'left' : 'right';
      nav.move(h, region);
    }
    await sleep(stepMs);
  }
  running = false;
  if (cancelled() || deltas.length === 0) return null;

  const sorted = [...deltas].sort((a, b) => a - b);
  const pct = (p: number) => +sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))].toFixed(2);
  const total = deltas.reduce((a, b) => a + b, 0);
  const median = pct(0.5);
  return {
    ua: navigator.userAgent,
    viewport: `${innerWidth}x${innerHeight}`,
    theme: document.documentElement.dataset.theme,
    cards: document.querySelectorAll(`[data-region="${region}"] [data-focusable]`).length,
    mode,
    seconds,
    stepMs,
    frames: deltas.length,
    fps: +((deltas.length * 1000) / total).toFixed(1),
    p50_ms: median,
    p95_ms: pct(0.95),
    p99_ms: pct(0.99),
    max_ms: +sorted[sorted.length - 1].toFixed(2),
    // Relative to the measured refresh, so 30 Hz and 60 Hz outputs compare.
    missed_1: deltas.filter((d) => d > median * 1.5).length,
    over_50ms: deltas.filter((d) => d > 50).length,
    label: params.get('label'),
  };
}
