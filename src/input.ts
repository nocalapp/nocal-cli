import { readFile } from "node:fs/promises";
import { usageError } from "./errors.js";

/** Read a whole file as UTF-8, or stdin when `source` is "-". */
export async function readTextInput(source: string, stdin: NodeJS.ReadableStream, flag: string): Promise<string> {
  if (source === "-") {
    const chunks: Buffer[] = [];
    for await (const chunk of stdin) chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk as string));
    return Buffer.concat(chunks).toString("utf8");
  }
  try {
    return await readFile(source, "utf8");
  } catch (err) {
    throw usageError(`Could not read ${flag} file ${source}: ${(err as Error).message}`);
  }
}
