import { Show, createSignal, onCleanup, onMount } from 'solid-js';
import { subscribe } from '../api/client';
import { spaced } from './model';

/** On the TV, over any screen: the code a new device is asking for. */
export function PairingCode() {
  const [code, setCode] = createSignal<string | null>(null);
  let timer = 0;

  onMount(() => {
    const stop = subscribe((e) => {
      if (e.type !== 'pairing') return;
      clearTimeout(timer);
      setCode(e.code);
      if (e.code) timer = window.setTimeout(() => setCode(null), e.expires_s * 1000);
    });
    onCleanup(() => {
      stop();
      clearTimeout(timer);
    });
  });

  return (
    <Show when={code()}>
      {(c) => (
        <div class="pairing" role="status">
          <div class="pairing-label">A device wants to pair. Type this code on it:</div>
          <div class="pairing-code">{spaced(c())}</div>
          <div class="pairing-note">Not you? Ignore it, and nothing is paired.</div>
        </div>
      )}
    </Show>
  );
}
