import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Tauri embeds the two pages (main window, overlay) as separate entries.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  build: {
    target: "es2022",
    rollupOptions: {
      input: {
        main: "index.html",
        overlay: "overlay.html",
      },
    },
  },
});
