import { randomBytes } from "node:crypto";
import { createWriteStream } from "node:fs";
import { rename, rm } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { CliError, networkError, stripControl, usageError } from "./errors.js";
import type { ApiResponse } from "./http.js";
import type { Output } from "./output.js";

/** `--json` output of a file download (`--output <file>`). Public contract: add fields only. */
export interface DownloadOutput {
  /** Where the file went, as given to `--output`. */
  path: string;
  bytes: number;
}

type ByteSink = { write(chunk: Uint8Array | string): unknown };

/**
 * Write a successful response body for `--output`, shared by `nocal api`
 * and the generated download commands.
 *
 * - `-`: the bytes go to stdout as they arrive. Nothing else is printed.
 * - A path: the bytes go to a temp file in the same folder, which is renamed
 *   to the path once the whole body has arrived. A failed or cut-off
 *   download never leaves a half-written file at the path. Prints
 *   `{"path","bytes"}`.
 */
export async function writeDownload(stdout: ByteSink | { write(chunk: string): unknown }, out: Output, path: string, response: ApiResponse): Promise<void> {
  const origin = new URL(response.url).origin;
  const chunks = response.stream ?? single(response.bytes ?? new TextEncoder().encode(response.text));
  if (path === "-") {
    const sink = stdout as ByteSink;
    await eachChunk(chunks, origin, (chunk) => void sink.write(chunk));
    return;
  }

  const temp = join(dirname(path), `.${basename(path)}.${process.pid}.${randomBytes(4).toString("hex")}.part`);
  let file: ReturnType<typeof createWriteStream>;
  try {
    file = await openFile(temp);
  } catch (err) {
    throw usageError(`Could not write --output file ${path}: ${(err as Error).message}`);
  }
  let bytes = 0;
  try {
    await eachChunk(chunks, origin, async (chunk) => {
      bytes += chunk.byteLength;
      if (!file.write(chunk)) await new Promise<void>((resolve, reject) => {
        file.once("drain", resolve);
        file.once("error", reject);
      });
    });
    await new Promise<void>((resolve, reject) => {
      file.once("error", reject);
      file.end(resolve);
    });
    await rename(temp, path);
  } catch (err) {
    file.destroy();
    await rm(temp, { force: true }).catch(() => undefined);
    if (err instanceof CliError) throw err;
    throw usageError(`Could not write --output file ${path}: ${(err as Error).message}`);
  }
  const result: DownloadOutput = { path, bytes };
  out.result(result, (r) => `Wrote ${r.bytes} bytes to ${stripControl(r.path)}.`);
}

function openFile(path: string): Promise<ReturnType<typeof createWriteStream>> {
  return new Promise((resolve, reject) => {
    const file = createWriteStream(path, { flags: "wx" });
    file.once("open", () => resolve(file));
    file.once("error", reject);
  });
}

function single(bytes: Uint8Array): ReadableStream<Uint8Array> {
  return new ReadableStream({
    start(controller) {
      controller.enqueue(bytes);
      controller.close();
    },
  });
}

/** Read every chunk. A read error (the connection dropped, a timeout) is a network error. */
async function eachChunk(stream: ReadableStream<Uint8Array>, origin: string, handle: (chunk: Uint8Array) => unknown): Promise<void> {
  const reader = stream.getReader();
  for (;;) {
    let next: Awaited<ReturnType<typeof reader.read>>;
    try {
      next = await reader.read();
    } catch (err) {
      throw networkError(origin, err);
    }
    if (next.done) return;
    await handle(next.value);
  }
}
