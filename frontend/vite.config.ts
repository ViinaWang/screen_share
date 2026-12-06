import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';

// During `pnpm dev`, API and signaling requests are proxied to a running sharer.
const sharer = process.env.SHARER ?? 'http://127.0.0.1:7800';

export default defineConfig({
  base: './',
  build: {
    target: 'es2022',
    rollupOptions: {
      input: {
        index: fileURLToPath(new URL('index.html', import.meta.url)),
        host: fileURLToPath(new URL('host.html', import.meta.url)),
        clock: fileURLToPath(new URL('clock.html', import.meta.url)),
      },
    },
  },
  server: {
    host: true,
    proxy: {
      '/ws': { target: sharer.replace(/^http/, 'ws'), ws: true },
      '/api': { target: sharer },
    },
  },
});
