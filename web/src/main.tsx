import { render } from 'solid-js/web';
import { App } from './App';
import './theme/tokens.css';
import './theme/app.css';

// The layout is authored at 1920×1080; zoom it to the real viewport. On the
// Pi, Chromium renders at 1x on a scale-2 4K output, so this is 1.
function fit() {
  document.documentElement.style.zoom = String(innerWidth / 1920);
}
addEventListener('resize', fit);
fit();

render(() => <App />, document.getElementById('root')!);
