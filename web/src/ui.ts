import { createSignal } from 'solid-js';
import { createNav } from './nav/nav';

// App-wide UI plumbing shared by the shell and screens.

declare module 'solid-js' {
  namespace JSX {
    interface CustomEvents {
      /** A / Enter on the focused element; see `activate` below. */
      activate: CustomEvent;
      /** W on the focused element: mark it watched or unwatched. */
      togglewatched: CustomEvent;
    }
  }
}

const focusListeners = new Set<(el: HTMLElement) => void>();

/**
 * The one spatial navigator; screens listen for focus with `onFocus`. A
 * focused text field also takes the keyboard so typing goes into it.
 */
export const nav = createNav({
  region: () => trap() ?? undefined,
  onFocus: (el) => {
    if (el instanceof HTMLInputElement) el.focus();
    else if (document.activeElement instanceof HTMLInputElement) document.activeElement.blur();
    focusListeners.forEach((fn) => fn(el));
  },
});

export function onFocus(fn: (el: HTMLElement) => void): () => void {
  focusListeners.add(fn);
  return () => focusListeners.delete(fn);
}

/**
 * While set, D-pad moves stay inside this region: a screen or dialog on top.
 * A stack, so a dialog over the detail page hands focus back when it closes.
 */
const [traps, setTraps] = createSignal<string[]>([]);
export const trap = () => traps().at(-1) ?? null;
export function pushTrap(region: string): () => void {
  setTraps((t) => [...t, region]);
  return () => setTraps((t) => {
    const i = t.lastIndexOf(region);
    return i < 0 ? t : [...t.slice(0, i), ...t.slice(i + 1)];
  });
}

const [toastText, setToastText] = createSignal<string | null>(null);
export { toastText };
let toastTimer = 0;
export function toast(text: string, ms = 4000) {
  setToastText(text);
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => setToastText(null), ms);
}

/**
 * Activation (A / Enter) is a bubbling `activate` DOM event on the focused
 * element; screens handle it where it makes sense, by delegation.
 */
export function activate(el: HTMLElement) {
  if (!nav.available(el)) return;
  el.dispatchEvent(new CustomEvent('activate', { bubbles: true }));
}

/** Back (B / Esc) goes to whoever registered last: dialogs before screens. */
const backHandlers: (() => boolean)[] = [];
export function onBack(fn: () => boolean): () => void {
  backHandlers.push(fn);
  return () => {
    const index = backHandlers.indexOf(fn);
    if (index >= 0) backHandlers.splice(index, 1);
  };
}
export function back(): boolean {
  for (let i = backHandlers.length - 1; i >= 0; i--) if (backHandlers[i]()) return true;
  return false;
}
