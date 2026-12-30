import { For, createSignal, onCleanup, onMount } from 'solid-js';
import { nav, onBack, pushTrap } from '../ui';

const LOWER = 'abcdefghijklmnopqrstuvwxyz0123456789/_-.';
const SYMBOLS = "/_-.`~!@#$%^&*()=+[]{}\\|;:'\",<>?";
const LAYOUTS = [LOWER, LOWER.toUpperCase(), SYMBOLS];
const NEXT_LAYOUT = ['ABC', 'Symbols', 'abc'];

export function PathKeyboard(props: { value: string; close: (value?: string) => void }) {
  const [value, setValue] = createSignal(props.value || '/');
  const [layout, setLayout] = createSignal(0);
  let keys!: HTMLDivElement;
  const cancel = () => props.close();
  const save = () => props.close(value());
  onMount(() => {
    const release = pushTrap('path-keyboard');
    const stopBack = onBack(() => { cancel(); return true; });
    nav.focus(keys.querySelector('button'));
    onCleanup(() => {
      stopBack();
      release();
    });
  });

  const append = (key: string) => setValue((before) => before + key);
  return (
    <div class="resume-shade path-keyboard-shade">
      <section class="path-keyboard" data-region="path-keyboard" role="dialog" aria-modal="true" aria-label="Folder path">
        <h2>Folder path</h2>
        <input class="search-input" data-focusable aria-label="Absolute folder path" spellcheck={false} autocomplete="off"
          value={value()} onInput={(e) => setValue(e.currentTarget.value)} on:activate={save} />
        <div class="search-keys" ref={keys}>
          <For each={[...LAYOUTS[layout()]]}>{(key) => <Key label={key} act={() => append(key)} />}</For>
        </div>
        <div class="search-actions">
          <Key label={NEXT_LAYOUT[layout()]} act={() => setLayout((index) => (index + 1) % LAYOUTS.length)} />
          <Key label="Space" act={() => append(' ')} />
          <Key label="Delete" act={() => setValue((before) => Array.from(before).slice(0, -1).join(''))} />
          <Key label="Clear" act={() => setValue('/')} />
          <Key label="Cancel" act={cancel} />
          <Key label="Use path" act={save} />
        </div>
      </section>
    </div>
  );
}

function Key(props: { label: string; act: () => void }) {
  return <button type="button" class="chip" data-focusable onClick={props.act} on:activate={props.act}>{props.label}</button>;
}
