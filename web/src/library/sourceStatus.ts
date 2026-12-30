import { createSignal, onCleanup, onMount } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { api, subscribe } from '../api/client';
import type { Source } from '../api/generated/Source';

export function createSourceStatus(enabled: boolean) {
  const [state, setState] = createStore<{ sources: Source[] }>({ sources: [] });
  const [loaded, setLoaded] = createSignal(false);
  const [error, setError] = createSignal('');
  const [progress, setProgress] = createSignal<Record<number, number>>({});
  let request = 0;
  let timer = 0;

  async function refresh() {
    const id = ++request;
    try {
      const result = await api.sources();
      if (id !== request) return;
      setState('sources', reconcile(result));
      setLoaded(true);
      setError('');
    } catch (err) {
      if (id === request) setError((err as Error).message);
    }
  }

  onMount(() => {
    if (!enabled) return;
    void refresh();
    const unsubscribe = subscribe((event) => {
      if (event.type === 'scanning') {
        setProgress((previous) => ({ ...previous, [event.source_id]: event.visited }));
      }
      if ((event.type === 'library' || event.type === 'scanned') && !timer) {
        timer = window.setTimeout(() => {
          timer = 0;
          void refresh();
        }, 200);
      }
    }, () => {
      setProgress({});
      void refresh();
    });
    onCleanup(() => {
      unsubscribe();
      clearTimeout(timer);
      request++;
    });
  });

  function label(source: Source) {
    switch (source.health) {
      case 'scanning': {
        const count = progress()[source.id] ?? 0;
        return count ? `Scanning… ${count.toLocaleString()} entries checked` : 'Scanning…';
      }
      case 'checking': return 'Waiting to scan';
      case 'empty': return 'No playable files';
      case 'unreachable': return 'Unreachable';
      case 'ok': return 'Ready';
      default: return source.health;
    }
  }

  return { sources: () => state.sources, loaded, error, refresh, label };
}

export type SourceStatus = ReturnType<typeof createSourceStatus>;
