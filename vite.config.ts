import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react({ jsxRuntime: "automatic" })],

  clearScreen: false,
  server: {
    port: 1421,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  esbuild: {
    target: "es2020",
  },
  build: {
    target: "es2020",
    sourcemap: false,
    rollupOptions: {
      input: {
        main: "./index.html",
        overlay: "./overlay.html",
        float: "./float.html",
      },
    },
  },
  optimizeDeps: {
    esbuildOptions: { target: "es2020" },
  },
});
