#!/usr/bin/env node
// A small npm registry on 127.0.0.1 that serves only the packages that
// scripts/npm-packages.mjs packed, for scripts/npm-smoke.sh. npm installs
// from it as from the real registry: it reads each package's metadata,
// skips the platform packages that do not match this computer, and gets
// the tarballs. A package it does not have is a 404, as on the real
// registry, so npm skips an optional dependency that was not packed.
//
//   node scripts/npm-local-registry.mjs OUT [NEWEST]
//
// Prints its URL on the first line of stdout. It also serves /cli/version
// (NEWEST, default 99.0.0), so `nocal update` sees a newer nocal when
// NOCAL_UPDATE_SITE is this URL.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { basename, join } from "node:path";

const [out, newest = "99.0.0"] = process.argv.slice(2);
if (!out) {
  console.error("usage: node scripts/npm-local-registry.mjs OUT [NEWEST]");
  process.exit(2);
}

// name -> { manifest, tarball file }
const packages = new Map();
for (const line of readFileSync(join(out, "packages.txt"), "utf8").split("\n")) {
  if (!line.trim()) continue;
  const [name, file] = line.split(" ");
  const tgz = join(out, file);
  const dir = name === "@nocal/cli" ? "cli" : name.slice("@nocal/".length);
  const manifest = JSON.parse(readFileSync(join(out, dir, "package.json"), "utf8"));
  packages.set(name, { manifest, tgz });
}

const server = createServer((req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  const path = decodeURIComponent(url.pathname);
  const base = `http://127.0.0.1:${server.address().port}`;
  if (path === "/cli/version") {
    res.writeHead(200, { "content-type": "text/plain" });
    res.end(`${newest}\n`);
    return;
  }
  if (path.startsWith("/tarballs/")) {
    const file = [...packages.values()].find((p) => basename(p.tgz) === path.slice("/tarballs/".length));
    if (!file) return notFound(res);
    res.writeHead(200, { "content-type": "application/octet-stream" });
    res.end(readFileSync(file.tgz));
    return;
  }
  const pkg = packages.get(path.slice(1));
  if (!pkg) return notFound(res);
  const bytes = readFileSync(pkg.tgz);
  const { manifest } = pkg;
  const body = {
    name: manifest.name,
    "dist-tags": { latest: manifest.version },
    versions: {
      [manifest.version]: {
        ...manifest,
        _id: `${manifest.name}@${manifest.version}`,
        dist: {
          tarball: `${base}/tarballs/${basename(pkg.tgz)}`,
          shasum: createHash("sha1").update(bytes).digest("hex"),
          integrity: `sha512-${createHash("sha512").update(bytes).digest("base64")}`,
        },
      },
    },
  };
  res.writeHead(200, { "content-type": "application/json" });
  res.end(JSON.stringify(body));
});

function notFound(res) {
  res.writeHead(404, { "content-type": "application/json" });
  res.end('{"error":"Not found"}');
}

server.listen(0, "127.0.0.1", () => {
  console.log(`http://127.0.0.1:${server.address().port}`);
});
