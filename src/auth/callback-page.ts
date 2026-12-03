import { createHash } from "node:crypto";

/** What the browser tab shows when the login callback lands. */
export interface CallbackPageView {
  /** `ok` shows a check mark, `error` shows an exclamation mark. */
  tone: "ok" | "error";
  headline: string;
  /** One plain line under the headline. */
  detail: string;
  /** Optional error text from the auth server. It comes from the URL, so it is escaped. */
  code?: string;
}

const STYLE = `
:root{color-scheme:light dark;--bg:#f5f6f8;--card:#fff;--line:#e4e7ec;--text:#0f172a;--muted:#5b6475;--code-bg:#f1f3f6;--blue:#0066ff;--pink:#e8008f}
@media (prefers-color-scheme:dark){:root{--bg:#0d0f14;--card:#161922;--line:#262b36;--text:#f1f4f9;--muted:#9aa3b2;--code-bg:#1e222d;--blue:#3d8bff;--pink:#ff2ea6}}
*{box-sizing:border-box}
html,body{height:100%;margin:0}
body{display:flex;align-items:center;justify-content:center;padding:24px;background:var(--bg);color:var(--text);font:15px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,sans-serif;-webkit-font-smoothing:antialiased}
main{width:100%;max-width:420px;padding:36px 32px 28px;background:var(--card);border:1px solid var(--line);border-radius:16px;box-shadow:0 1px 2px rgba(15,23,42,.04),0 8px 24px rgba(15,23,42,.06);text-align:center}
.brand{display:inline-flex;align-items:flex-start;gap:7px;margin-bottom:28px;color:var(--text)}
.brand svg{display:block}
.word{font-family:"Libre Caslon Text",Georgia,"Times New Roman",serif;font-size:27px;line-height:1;margin-top:-2px}
.status{display:block;margin:0 auto 14px}
h1{margin:0 0 8px;font-size:21px;line-height:1.3;font-weight:600;letter-spacing:-.01em}
p{margin:0;color:var(--muted)}
code{display:block;margin:16px 0 0;padding:8px 12px;background:var(--code-bg);border-radius:8px;color:var(--text);font:13px/1.5 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;overflow-wrap:anywhere}
footer{margin-top:28px;font-size:12px;color:var(--muted)}
.fb{fill:var(--blue)}.fp{fill:var(--pink)}.sb{stroke:var(--blue)}.sp{stroke:var(--pink)}.halo{opacity:.12}
`.trim();

/**
 * The page allows only its own inline `<style>` block, pinned by hash.
 * No scripts, images, fonts, frames or network requests.
 */
export const CALLBACK_PAGE_CSP = [
  "default-src 'none'",
  `style-src 'sha256-${createHash("sha256").update(STYLE).digest("base64")}'`,
  "base-uri 'none'",
  "form-action 'none'",
  "frame-ancestors 'none'",
].join("; ");

// The nocal mark: the website logo's stacked blocks in blue and pink, one fixed arrangement.
const MARK = (() => {
  const blocks: Array<[number, "blue" | "pink"]> = [
    [12, "blue"],
    [8, "pink"],
    [16, "blue"],
    [8, "blue"],
    [12, "pink"],
  ];
  let y = 0;
  const rects = blocks
    .map(([h, color]) => {
      const rect = `<rect x="0" y="${y}" width="14" height="${h}" rx="2" class="${color === "blue" ? "fb" : "fp"}"/>`;
      y += h + 2;
      return rect;
    })
    .join("");
  return `<svg width="14" height="${y - 2}" viewBox="0 0 14 ${y - 2}" aria-hidden="true">${rects}</svg>`;
})();

const ICONS = {
  ok: `<svg class="status" width="40" height="40" viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="20" class="fb halo"/><path d="M13 20.5l4.5 4.5L27 15.5" fill="none" class="sb" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  error: `<svg class="status" width="40" height="40" viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="20" class="fp halo"/><path d="M20 12.5v9" fill="none" class="sp" stroke-width="2.5" stroke-linecap="round"/><circle cx="20" cy="27" r="1.6" class="fp"/></svg>`,
};

/** Render the full callback page. Every piece of text is escaped. */
export function renderCallbackPage(view: CallbackPageView): string {
  const code = view.code ? `<code>${escapeHtml(view.code)}</code>` : "";
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>${escapeHtml(view.headline)} · nocal CLI</title>
<style>${STYLE}</style>
</head>
<body>
<main>
<div class="brand">${MARK}<span class="word">nocal</span></div>
${ICONS[view.tone]}
<h1>${escapeHtml(view.headline)}</h1>
<p>${escapeHtml(view.detail)}</p>
${code}
<footer>nocal CLI</footer>
</main>
</body>
</html>
`;
}

export function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}
