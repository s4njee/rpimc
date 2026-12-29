import { Show, createSignal } from 'solid-js';
import { api } from '../api/client';
import { cleanCode, deviceName } from './model';
import './pair.css';

/**
 * What a phone or another computer sees until it is paired: ask for a code,
 * read it off the TV, type it in. Uses the browser's own focus and layout,
 * not the TV's D-pad navigation and 1080p canvas.
 */
export function PairPage(props: { onPaired: () => void }) {
  const [asked, setAsked] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [code, setCode] = createSignal('');
  const [name, setName] = createSignal(deviceName(navigator.userAgent));
  const [error, setError] = createSignal<string | null>(null);

  async function run(step: () => Promise<unknown>, then: () => void) {
    setBusy(true);
    setError(null);
    try {
      await step();
      then();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  const ask = () =>
    run(api.startPairing, () => {
      setCode('');
      setAsked(true);
    });

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!asked()) void ask();
    else void run(() => api.pair({ code: code(), name: name() }), props.onPaired);
  }

  return (
    <main class="pair">
      <form onSubmit={submit}>
        <h1>Pair with the TV</h1>
        <Show
          when={asked()}
          fallback={
            <>
              <p>This device isn't paired yet. The TV will show a code to type in here.</p>
              <button type="submit" disabled={busy()}>Show the code</button>
            </>
          }
        >
          <p>Type the six digits on the TV. They last two minutes.</p>
          <label>
            Code
            <input
              class="pair-code"
              inputmode="numeric"
              autocomplete="one-time-code"
              autofocus
              ref={(el) => queueMicrotask(() => el.focus())}
              value={code()}
              onInput={(e) => (e.currentTarget.value = setCode(cleanCode(e.currentTarget.value)))}
            />
          </label>
          <label>
            Name this device
            <input value={name()} maxlength={60} onInput={(e) => setName(e.currentTarget.value)} />
          </label>
          <button type="submit" disabled={busy() || code().length < 6}>Pair</button>
          <button type="button" class="quiet" disabled={busy()} onClick={() => void ask()}>Show the code again</button>
        </Show>
        <Show when={error()}>{(e) => <p class="pair-error" role="alert">{e()}</p>}</Show>
      </form>
    </main>
  );
}
