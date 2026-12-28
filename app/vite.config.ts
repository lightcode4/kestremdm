import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  // Two pages: the app's window and the macOS menu bar drop-down.
  build: { rollupOptions: { input: { main: 'index.html', panel: 'panel.html' } } },
  server: {
    port: 1420,
    strictPort: true,
  },
});
