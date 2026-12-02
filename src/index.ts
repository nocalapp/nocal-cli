import { main } from "./cli.js";
import { exitQuietlyOnBrokenPipe, nodeRuntime } from "./context.js";

exitQuietlyOnBrokenPipe([process.stdout, process.stderr], (code) => process.exit(code));
const code = await main(process.argv.slice(2), nodeRuntime());
process.exitCode = code;
