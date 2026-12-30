import { defineConfig } from 'vitest/config';
import { loadEnv } from 'vite';
import solid from 'vite-plugin-solid';

// `npm run dev` serves the UI with hot reload and forwards the API to the
// backend (`cargo run`); `npm run build` writes web/dist for the backend to serve.
export default defineConfig(({ mode }) => ({
  plugins: [solid()],
  server: {
    port: 5173,
    proxy: { '/api': { target: loadEnv(mode, '.', 'RPIMC_').RPIMC_BACKEND ?? 'http://127.0.0.1:8787', ws: true } },
  },
  build: { target: 'es2022' },
  // vite-plugin-solid defaults tests to jsdom; happy-dom is lighter and enough.
  test: { environment: 'happy-dom' },
}));
