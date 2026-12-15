import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// Tauri dev server: the desktop host loads `devUrl` from `src-tauri/tauri.conf.json`.
// Keep the port fixed (strictPort) so the host and the dev server never drift apart.
export default defineConfig({
  plugins: [react()],
  // Reuse the shared README/in-app app icon from the repository root instead
  // of duplicating the PNG under apps/desktop.
  publicDir: '../../public',
  clearScreen: false,
  envPrefix: ['VITE_', 'TAURI_ENV_'],
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      // Rust sources are watched by the Tauri CLI, not by Vite.
      ignored: ['**/src-tauri/**'],
    },
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
    emptyOutDir: true,
  },
  test: {
    include: ['src/**/*.test.ts'],
    environment: 'node',
    restoreMocks: true,
  },
});
