import { createEffect, createMemo, createSignal, onCleanup, onMount } from 'solid-js';
import { nav, onFocus, trap } from '../ui';
import { nearbyIndex, storedView } from '../viewState';
import type { GridCard, GridHandle } from './PosterGrid';

export function createGridFocus(
  section: string,
  cards: () => readonly GridCard[],
  page: () => HTMLElement,
  visible: () => boolean,
  ready: () => boolean,
  persist = true,
) {
  const [anchor, setAnchor] = storedView<{ id: number; index: number } | null>(`${section}.card`, null, persist);
  const [request, setRequest] = createSignal<{ id: number; initial?: boolean }>();
  const focusId = createMemo(() => {
    const saved = anchor();
    return saved ? cards()[nearbyIndex(cards(), (card) => card.id === saved.id, saved.index)]?.id ?? null : null;
  });
  let grid: GridHandle | undefined;
  let lastCard: HTMLElement | undefined;

  function remember(id: number, index: number) {
    setAnchor((previous) => previous?.id === id && previous.index === index ? previous : { id, index });
  }

  onMount(() => {
    const saved = anchor();
    if (saved && visible()) setRequest({ id: saved.id, initial: true });
    const stopFocus = onFocus((element) => {
      if (!page().contains(element) || !element.classList.contains('card')) return;
      lastCard = element;
      const id = Number(element.dataset.id);
      const index = cards().findIndex((card) => card.id === id);
      if (index >= 0) remember(id, index);
    });
    onCleanup(stopFocus);
  });

  createEffect(() => {
    const list = cards();
    const pending = request();
    if (!visible() || !ready() || trap()) return;
    const current = nav.current;
    const missing = current === lastCard && current !== null && !current.isConnected;
    if (!pending && !missing) {
      if (current && current === lastCard) {
        const id = Number(current.dataset.id);
        const index = list.findIndex((card) => card.id === id);
        if (index >= 0) remember(id, index);
      }
      return;
    }
    if (pending) setRequest(undefined);
    if (pending?.initial && nav.available(current) && !current.closest('.rail')) return;
    const index = nearbyIndex(list, (card) => card.id === (pending?.id ?? anchor()?.id), anchor()?.index ?? 0);
    const card = list[index];
    if (card) remember(card.id, index);
    queueMicrotask(() => {
      if (!visible() || !page().isConnected || trap()) return;
      if (nav.current !== current && nav.available(nav.current) && !nav.current.closest('.rail')) return;
      const element = card ? grid?.element(card.id) : undefined;
      nav.focus(element ?? page().querySelector<HTMLElement>('[data-focusable]'));
    });
  });

  return {
    focusId,
    focusCard: (id: number) => setRequest({ id }),
    setGrid: (handle: GridHandle) => { grid = handle; },
  };
}
