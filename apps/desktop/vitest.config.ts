import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  test: {
    environment: "happy-dom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
    // No test asserts speed; the default of 5 s only fails on a machine under load.
    testTimeout: 30_000,
  },
});
