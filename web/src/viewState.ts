import { createEffect, createSignal } from 'solid-js';

/** Chromium uses the same kiosk profile and origin after an HDR handoff. */
export function storedView<T>(name: string, defaults: T, enabled = true) {
  const key = `rpimc.view.${name}`;
  let initial = defaults;
  if (enabled) {
    try {
      const text = localStorage.getItem(key);
      if (text !== null) initial = JSON.parse(text) as T;
    } catch { /* Storage may be disabled or damaged. */ }
  }
  const state = createSignal(initial);
  if (enabled) createEffect(() => {
    const value = state[0]();
    try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* Keep the in-memory state. */ }
  });
  return state;
}

/** Prefer identity after a reorder. If an item vanished, keep its position. */
export function nearbyIndex<T>(items: readonly T[], matches: (item: T) => boolean, previous: number): number {
  const index = items.findIndex(matches);
  return index >= 0 ? index : Math.min(Math.max(0, previous), items.length - 1);
}
