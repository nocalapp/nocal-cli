import { readFileSync } from "node:fs";
import { defineConfig } from "tsup";

const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as {
  version: string;
};

export default defineConfig({
  entry: ["src/index.ts"],
  format: ["esm"],
  target: "node22",
  platform: "node",
  clean: true,
  // Ship the map for stack traces (node --enable-source-maps), but not the
  // source text itself.
  sourcemap: true,
  esbuildOptions(options) {
    options.sourcesContent = false;
  },
  banner: { js: "#!/usr/bin/env node" },
  // The agent skill's Markdown is built in as text (src/skill-files.ts).
  loader: { ".md": "text" },
  define: { __NOCAL_CLI_VERSION__: JSON.stringify(pkg.version) },
});
