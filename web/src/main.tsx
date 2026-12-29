import { Show, createEffect } from 'solid-js';
import { render } from 'solid-js/web';
import { App } from './App';
import { unpaired } from './api/client';
import { PairPage } from './pair/PairPage';
import './theme/tokens.css';
import './theme/app.css';

// The layout is authored at 1920×1080; zoom it to the real viewport. On the
// Pi, Chromium renders at 1x on a scale-2 4K output, so this is 1.
function fit() {
  document.documentElement.style.zoom = unpaired() ? '1' : String(innerWidth / 1920);
}
addEventListener('resize', fit);
fit();

function Root() {
  createEffect(() => {
    if (unpaired()) document.documentElement.dataset.page = 'pair';
    fit();
  });
  // A paired page starts afresh: everything it fetched before was refused.
  return (
    <Show when={unpaired()} fallback={<App />}>
      <PairPage onPaired={() => location.reload()} />
    </Show>
  );
}

render(() => <Root />, document.getElementById('root')!);
