import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Порт фиксирован для предпросмотра в браузере (`npm run dev`). Оболочка
// Tauri грузит встроенный `dist` и не зависит от dev-сервера: standalone-
// приложение должно работать без Node.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    target: "chrome110",
    sourcemap: false,
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    setupFiles: ["src/test/setup.ts"],
  },
});
