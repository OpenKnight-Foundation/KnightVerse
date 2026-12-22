import path from "path";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./vitest.setup.ts"],
    // Exclude Playwright e2e specs — those run via `npx playwright test`
    exclude: ["e2e/**", "node_modules/**"],
    server: {
      deps: {
        inline: ["@stellar/stellar-sdk", "@stellar/js-xdr"],
      },
    },
    // FE-204 / #1862 — V8 coverage with thresholds set just below today's
    // baseline so coverage can only go up over time.
    coverage: {
      provider: "v8",
      reporter: ["text", "lcov"],
      reportOnFailure: true,
      thresholds: {
        statements: 60,
        branches: 53,
        functions: 55,
        lines: 62,
      },
    },
  },
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "."),
    },
  },
});
