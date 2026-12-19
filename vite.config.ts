import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// Tauri expects a fixed port in dev and no network exposure.
export default defineConfig(({ mode }) => ({
  // Mounted jsdom tests use Svelte's client renderer and reactive collections.
  resolve: mode === "test" ? { conditions: ["browser"] } : undefined,
  plugins: [svelte()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, host: "127.0.0.1" },
  build: { target: "es2022", outDir: "dist", sourcemap: false },
}));
