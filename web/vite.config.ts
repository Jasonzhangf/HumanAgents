import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

// The React UI is mounted at /v3/ next to the legacy WASM /v2/ bundle during the
// coexistence window; `scripts/build.mjs` writes docs/ui/v3/ui-version.json afterwards.
export default defineConfig({
  base: '/v3/',
  plugins: [react(), tailwindcss()],
  build: {
    outDir: '../docs/ui/v3',
    emptyOutDir: true,
    target: 'es2022',
    sourcemap: false,
    assetsInlineLimit: 4096,
    cssCodeSplit: true,
  },
  server: {
    port: 5173,
    strictPort: false,
    proxy: {
      '/api': { target: 'http://127.0.0.1:10086', changeOrigin: false },
      '/acp': { target: 'http://127.0.0.1:10086', changeOrigin: false },
    },
  },
});
