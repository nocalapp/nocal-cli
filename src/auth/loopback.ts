import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { CliError, ExitCode, authError, stripControl } from "../errors.js";
import { CALLBACK_PAGE_CSP, renderCallbackPage, type CallbackPageView } from "./callback-page.js";

/**
 * How the login callback server picks its port (RFC 8252 section 7.3).
 *
 * - `any`: the OS picks a free port. The auth server must accept any port on
 *   `http://127.0.0.1/callback`.
 * - `fixed`: try each listed port in order. The auth server registers each one.
 */
export type PortStrategy = { kind: "any" } | { kind: "fixed"; ports: readonly number[] };

export const FIXED_LOOPBACK_PORTS: readonly number[] = [53682, 53683, 53684];

/**
 * The one switch for the port strategy. The auth server matches
 * loopback redirect URIs on any port, so `any` is the default. Change it to
 * `{ kind: "fixed", ports: FIXED_LOOPBACK_PORTS }` if the API registers fixed ports.
 */
export const LOOPBACK_PORT_STRATEGY: PortStrategy = { kind: "any" };

export const LOOPBACK_HOST = "127.0.0.1";
export const CALLBACK_PATH = "/callback";

/** The ports to try, in order. Port 0 asks the OS for any free port. */
export function candidatePorts(strategy: PortStrategy = LOOPBACK_PORT_STRATEGY): number[] {
  return strategy.kind === "any" ? [0] : [...strategy.ports];
}

/** The auth server sent `error=...` back to the callback. */
export class OAuthCallbackError extends CliError {
  constructor(
    readonly oauthError: string,
    readonly description?: string,
  ) {
    super(
      oauthError === "access_denied"
        ? "Login was canceled in the browser."
        : `Login failed: ${oauthError}${description ? ` (${description})` : ""}`,
      { code: "auth_failed", exitCode: ExitCode.Auth },
    );
  }
}

export interface LoopbackServer {
  /** The exact `redirect_uri` to send in the authorize and token requests. */
  readonly redirectUri: string;
  readonly port: number;
  /** Resolves with the authorization code, or rejects on an OAuth error, a missing code or the timeout. A wrong state is ignored. */
  waitForCode(): Promise<string>;
  close(): Promise<void>;
}

export interface LoopbackOptions {
  expectedState: string;
  strategy?: PortStrategy;
  timeoutMs?: number;
}

/** How long `nocal login` waits for the browser. */
export const LOGIN_TIMEOUT_MS = 5 * 60 * 1000;

/** Start the one-shot HTTP server that receives the OAuth redirect. */
export async function startLoopbackServer(options: LoopbackOptions): Promise<LoopbackServer> {
  let settle: { resolve: (code: string) => void; reject: (err: Error) => void } | undefined;
  const result = new Promise<string>((resolve, reject) => {
    settle = { resolve, reject };
  });
  // Avoid an unhandled rejection if the caller closes before waiting.
  result.catch(() => undefined);
  let done = false;

  const finish = (outcome: { code: string } | { error: Error }) => {
    if (done) return;
    done = true;
    if ("code" in outcome) settle?.resolve(outcome.code);
    else settle?.reject(outcome.error);
  };

  const server = createServer((req, res) => {
    const outcome = handleCallback(req, res, options.expectedState, done);
    if (outcome) finish(outcome);
  });

  const port = await listenOnFirstFreePort(server, candidatePorts(options.strategy));

  const timer = setTimeout(
    () => finish({ error: authError("Login timed out. Run `nocal login` again.", "login_timeout") }),
    options.timeoutMs ?? LOGIN_TIMEOUT_MS,
  );
  timer.unref();

  return {
    redirectUri: `http://${LOOPBACK_HOST}:${port}${CALLBACK_PATH}`,
    port,
    waitForCode: () => result,
    close: () =>
      new Promise<void>((resolve) => {
        clearTimeout(timer);
        finish({ error: authError("Login was stopped.", "auth_failed") });
        server.close(() => resolve());
        server.closeAllConnections();
      }),
  };
}

function handleCallback(
  req: IncomingMessage,
  res: ServerResponse,
  expectedState: string,
  alreadyDone: boolean,
): { code: string } | { error: Error } | undefined {
  const url = new URL(req.url ?? "/", `http://${LOOPBACK_HOST}`);
  if (req.method !== "GET" || url.pathname !== CALLBACK_PATH) {
    respond(res, 404, { tone: "error", headline: "Not found", detail: "This address only takes the nocal CLI sign-in." });
    return undefined;
  }
  if (alreadyDone) {
    respond(res, 400, { tone: "ok", headline: "This sign-in is already finished", detail: BACK_TO_TERMINAL });
    return undefined;
  }

  const params = url.searchParams;
  if (params.get("state") !== expectedState) {
    // Not from this login: maybe a stale tab, maybe another page poking the
    // port. Turn it away and keep waiting. Only a valid callback or the
    // timeout ends the login.
    respond(res, 400, {
      tone: "error",
      headline: "This sign-in does not match",
      detail: "It is not the sign-in in progress. Finish signing in from the tab the nocal CLI opened.",
    });
    return undefined;
  }

  const oauthError = params.get("error");
  if (oauthError) {
    const description = stripControl(params.get("error_description") ?? undefined);
    respond(res, 400, { tone: "error", headline: "Sign-in failed", detail: BACK_TO_TERMINAL, code: oauthError.slice(0, 200) });
    return { error: new OAuthCallbackError(stripControl(oauthError), description) };
  }

  const code = params.get("code");
  if (!code) {
    respond(res, 400, {
      tone: "error",
      headline: "Sign-in failed",
      detail: "No authorization code came back. Run nocal login again.",
    });
    return { error: authError("Login failed: the callback had no authorization code.", "auth_failed") };
  }

  respond(res, 200, { tone: "ok", headline: "You're signed in", detail: BACK_TO_TERMINAL });
  return { code };
}

const BACK_TO_TERMINAL = "Go back to your terminal. You can close this tab.";

function respond(res: ServerResponse, status: number, view: CallbackPageView): void {
  res.writeHead(status, {
    "Content-Type": "text/html; charset=utf-8",
    "Content-Security-Policy": CALLBACK_PAGE_CSP,
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "Cache-Control": "no-store",
    Connection: "close",
  });
  res.end(renderCallbackPage(view));
}

async function listenOnFirstFreePort(server: Server, ports: number[]): Promise<number> {
  let lastError: unknown;
  for (const port of ports) {
    try {
      await new Promise<void>((resolve, reject) => {
        const onError = (err: Error) => {
          server.off("listening", onListening);
          reject(err);
        };
        const onListening = () => {
          server.off("error", onError);
          resolve();
        };
        server.once("error", onError);
        server.once("listening", onListening);
        server.listen(port, LOOPBACK_HOST);
      });
      return (server.address() as AddressInfo).port;
    } catch (err) {
      lastError = err;
      if ((err as NodeJS.ErrnoException).code !== "EADDRINUSE") break;
    }
  }
  const reason = lastError instanceof Error ? lastError.message : String(lastError);
  throw new CliError(`Could not start the login callback server on ${LOOPBACK_HOST} (ports ${ports.join(", ")}): ${reason}`, {
    code: "error",
    exitCode: ExitCode.Error,
    cause: lastError,
  });
}
