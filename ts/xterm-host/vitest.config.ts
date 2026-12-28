import { defineConfig } from "vitest/config";

export default defineConfig({
  // Solid's Node entry is its server build; the hook tests need the browser one.
  resolve: { conditions: ["development", "browser"] },
  test: {
    environment: "happy-dom",
    include: ["test/**/*.test.ts"],
    server: { deps: { inline: [/solid-js/, /@solidjs/] } },
  },
});
