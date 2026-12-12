import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const setupFile = fileURLToPath(new URL("./tests/setup.ts", import.meta.url));

export default defineConfig({
  test: {
    environment: "node",
    globals: false,
    setupFiles: existsSync(setupFile) ? [setupFile] : [],
    coverage: {
      provider: "v8",
      reporter: ["text", "html"],
      include: ["src/**/*.ts"],
      exclude: ["src/**/*.test.ts"],
    },
  },
});
