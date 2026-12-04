#!/usr/bin/env node
// Make the npm packages from the five nocal programs, and pack them.
//
//   node scripts/npm-packages.mjs PROGRAMS OUT [--allow-missing]
//
// PROGRAMS holds the programs with their release names (nocal-macos-arm64
// and the others, as scripts/release-package.sh lists them). OUT gets one
// folder per package and its .tgz from `npm pack`:
//
//   - @nocal/cli-<os>-<cpu> (five): package.json with "os" and "cpu", and
//     the program as bin/nocal (bin/nocal.exe on Windows). npm installs only
//     the one that matches the computer.
//   - @nocal/cli: npm/cli (the launcher in bin/nocal.cjs and package.json,
//     whose optionalDependencies name the five at the same version), plus
//     README.md and LICENSE.
//
// The version is npm/cli/package.json's. The release needs all five
// programs; --allow-missing packs only the ones in PROGRAMS (the CI smoke
// test builds one). Writes OUT/packages.txt and prints it: one
// "<name> <tgz file in OUT>" line per package, the platform packages first:
// publish them in that order.
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// npm's os and cpu names, the release program, and the words for the README.
export const PLATFORMS = [
  { os: "darwin", cpu: "arm64", program: "nocal-macos-arm64", what: "macOS on Apple silicon" },
  { os: "darwin", cpu: "x64", program: "nocal-macos-x64", what: "macOS on Intel" },
  { os: "linux", cpu: "arm64", program: "nocal-linux-arm64", what: "Linux on arm64 (static, any distribution)" },
  { os: "linux", cpu: "x64", program: "nocal-linux-x64", what: "Linux on x64 (static, any distribution)" },
  { os: "win32", cpu: "x64", program: "nocal-windows-x64.exe", what: "Windows on x64" },
];

const args = process.argv.slice(2);
const allowMissing = args.includes("--allow-missing");
const [programs, out] = args.filter((a) => !a.startsWith("--"));
if (!programs || !out) {
  console.error("usage: node scripts/npm-packages.mjs PROGRAMS OUT [--allow-missing]");
  process.exit(2);
}

const cli = JSON.parse(readFileSync(join(root, "npm/cli/package.json"), "utf8"));
const version = cli.version;

// The launcher's optionalDependencies must be exactly the five, at this version.
const want = Object.fromEntries(PLATFORMS.map((p) => [`@nocal/cli-${p.os}-${p.cpu}`, version]));
if (JSON.stringify(cli.optionalDependencies) !== JSON.stringify(want)) {
  console.error(`npm/cli/package.json optionalDependencies must be exactly ${JSON.stringify(want)}.`);
  process.exit(1);
}

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });

function pack(dir) {
  const json = execFileSync("npm", ["pack", "--json", "--pack-destination", resolve(out)], {
    cwd: dir,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  });
  return JSON.parse(json)[0].filename;
}

const lines = [];
for (const p of PLATFORMS) {
  const name = `@nocal/cli-${p.os}-${p.cpu}`;
  const from = join(programs, p.program);
  if (!existsSync(from)) {
    if (allowMissing) continue;
    console.error(`${from} is missing.`);
    process.exit(1);
  }
  const dir = join(out, `cli-${p.os}-${p.cpu}`);
  const exe = p.os === "win32" ? "nocal.exe" : "nocal";
  mkdirSync(join(dir, "bin"), { recursive: true });
  copyFileSync(from, join(dir, "bin", exe));
  chmodSync(join(dir, "bin", exe), 0o755);
  copyFileSync(join(root, "LICENSE"), join(dir, "LICENSE"));
  writeFileSync(
    join(dir, "README.md"),
    `# ${name}\n\nThe nocal program for ${p.what}.\n\nDo not install this package yourself. Install [@nocal/cli](https://www.npmjs.com/package/@nocal/cli), which picks the package for your computer.\n`,
  );
  const manifest = {
    name,
    version,
    description: `The nocal program for ${p.what}. Install @nocal/cli, not this package.`,
    license: cli.license,
    homepage: cli.homepage,
    repository: { ...cli.repository, directory: "npm/cli" },
    os: [p.os],
    cpu: [p.cpu],
    files: ["bin"],
    // Yarn Plug'n'Play: keep the program as a real file, so it can run.
    preferUnplugged: true,
    publishConfig: { access: "public" },
  };
  writeFileSync(join(dir, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  lines.push(`${name} ${pack(dir)}`);
}

const dir = join(out, "cli");
cpSync(join(root, "npm/cli"), dir, { recursive: true });
chmodSync(join(dir, "bin/nocal.cjs"), 0o755);
copyFileSync(join(root, "README.md"), join(dir, "README.md"));
copyFileSync(join(root, "LICENSE"), join(dir, "LICENSE"));
lines.push(`${cli.name} ${pack(dir)}`);

writeFileSync(join(out, "packages.txt"), `${lines.join("\n")}\n`);
console.log(lines.join("\n"));
