import { createSignal } from 'solid-js';
import { createNav } from './nav/nav';

// App-wide UI plumbing shared by the shell and screens.

declare module 'solid-js' {
  namespace JSX {
    interface CustomEvents {
      /** A / Enter on the focused element; see `activate` below. */
      activate: CustomEvent;
    }
  }
}

const focusListeners = new Set<(el: HTMLElement) => void>();

/** The one spatial navigator; screens listen for focus with `onFocus`. */
export const nav = createNav({ onFocus: (el) => focusListeners.forEach((fn) => fn(el)) });

export function onFocus(fn: (el: HTMLElement) => void): () => void {
  focusListeners.add(fn);
  return () => focusListeners.delete(fn);
}

/** While set, D-pad moves stay inside this region (an open dialog). */
export const [trap, setTrap] = createSignal<string | null>(null);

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
  el.dispatchEvent(new CustomEvent('activate', { bubbles: true }));
}

/** Back (B / Esc) goes to whoever registered last: dialogs before screens. */
const backHandlers: (() => boolean)[] = [];
export function onBack(fn: () => boolean): () => void {
  backHandlers.push(fn);
  return () => backHandlers.splice(backHandlers.indexOf(fn), 1);
}
export function back(): boolean {
  for (let i = backHandlers.length - 1; i >= 0; i--) if (backHandlers[i]()) return true;
  return false;
}
