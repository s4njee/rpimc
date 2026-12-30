import { For, Show, onCleanup } from 'solid-js';
import type { SourceKind } from '../api/generated/SourceKind';
import { nav } from '../ui';
import type { SourceStatus } from './sourceStatus';

export function EmptyLibrary(props: { kind?: SourceKind; status: SourceStatus; onSetup: (kind: SourceKind) => void }) {
  const relevant = () => props.status.sources().filter((source) => !props.kind || source.kind === props.kind);
  const attention = () => relevant().filter((source) => source.health !== 'ok');
  let action!: HTMLButtonElement;
  onCleanup(() => {
    if (nav.current === action) queueMicrotask(() => {
      if (nav.current === action && !action.isConnected) {
        nav.focus(document.querySelector<HTMLElement>('[data-focus-default]'));
      }
    });
  });

  const open = () => props.onSetup(props.kind ?? 'movies');
  return (
    <div class="empty" data-region="grid">
      <h2>{props.kind === 'movies' ? 'No films yet' : props.kind === 'shows' ? 'No shows yet' : props.kind === 'anime' ? 'No anime yet' : props.kind === 'games' ? 'No games yet' : 'No movies or shows yet'}</h2>
      <div class="empty-source-status" role="status">
        <Show when={props.status.loaded() && !props.status.error()}>
          <Show when={relevant().length === 0}>
            <p>Add a folder from this device or a mounted share.</p>
            <Show when={props.kind === 'games'}><p>Inside it, keep each console's games in a folder of its own, such as snes, gba or psx.</p></Show>
          </Show>
          <For each={attention()}>{(source) => <p><strong>{source.name}</strong> · {props.status.label(source)}</p>}</For>
        </Show>
      </div>
      <button type="button" ref={action} class="button primary" data-focusable onClick={open} on:activate={open}>
        {relevant().length ? 'Manage sources' : 'Add a folder'}
      </button>
    </div>
  );
}
