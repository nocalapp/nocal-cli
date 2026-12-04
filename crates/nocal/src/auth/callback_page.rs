//! The page the browser shows when the login callback lands (port of
//! `src/auth/callback-page.ts`). Every piece of text on it is escaped.

use crate::js::base64url_encode;

/// `ok` shows a check mark, `error` an exclamation mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Error,
}

pub struct CallbackPageView<'a> {
    pub tone: Tone,
    pub headline: &'a str,
    /// One plain line under the headline.
    pub detail: &'a str,
    /// Error text from the auth server. It comes from the URL, so it is escaped.
    pub code: Option<&'a str>,
}

const STYLE: &str = r#":root{color-scheme:light dark;--bg:#f5f6f8;--card:#fff;--line:#e4e7ec;--text:#0f172a;--muted:#5b6475;--code-bg:#f1f3f6;--blue:#0066ff;--pink:#e8008f}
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
.fb{fill:var(--blue)}.fp{fill:var(--pink)}.sb{stroke:var(--blue)}.sp{stroke:var(--pink)}.halo{opacity:.12}"#;

const ICON_OK: &str = r#"<svg class="status" width="40" height="40" viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="20" class="fb halo"/><path d="M13 20.5l4.5 4.5L27 15.5" fill="none" class="sb" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const ICON_ERROR: &str = r#"<svg class="status" width="40" height="40" viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="20" class="fp halo"/><path d="M20 12.5v9" fill="none" class="sp" stroke-width="2.5" stroke-linecap="round"/><circle cx="20" cy="27" r="1.6" class="fp"/></svg>"#;

/// Standard base64 with padding, as `digest("base64")`.
fn base64(bytes: &[u8]) -> String {
    let mut out: String = base64url_encode(bytes)
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

/// The page allows only its own inline `<style>` block, pinned by hash.
/// No scripts, images, fonts, frames or network requests.
pub fn callback_page_csp() -> String {
    let hash = base64(&super::pkce::sha256(STYLE.as_bytes()));
    [
        "default-src 'none'".to_string(),
        format!("style-src 'sha256-{hash}'"),
        "base-uri 'none'".to_string(),
        "form-action 'none'".to_string(),
        "frame-ancestors 'none'".to_string(),
    ]
    .join("; ")
}

/// The nocal mark: the website logo's stacked blocks in blue and pink.
fn mark() -> String {
    let blocks: [(u32, &str); 5] = [(12, "fb"), (8, "fp"), (16, "fb"), (8, "fb"), (12, "fp")];
    let mut y = 0;
    let mut rects = String::new();
    for (h, class) in blocks {
        rects.push_str(&format!(
            r#"<rect x="0" y="{y}" width="14" height="{h}" rx="2" class="{class}"/>"#
        ));
        y += h + 2;
    }
    let height = y - 2;
    format!(
        r#"<svg width="14" height="{height}" viewBox="0 0 14 {height}" aria-hidden="true">{rects}</svg>"#
    )
}

/// `&`, `<`, `>`, `"` and `'` as numeric character references.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Render the full callback page.
pub fn render_callback_page(view: &CallbackPageView) -> String {
    let code = view
        .code
        .filter(|c| !c.is_empty())
        .map(|c| format!("<code>{}</code>", escape_html(c)))
        .unwrap_or_default();
    let icon = match view.tone {
        Tone::Ok => ICON_OK,
        Tone::Error => ICON_ERROR,
    };
    let headline = escape_html(view.headline);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\">\n<title>{headline} · nocal CLI</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n<div class=\"brand\">{}<span class=\"word\">nocal</span></div>\n{icon}\n<h1>{headline}</h1>\n<p>{}</p>\n{code}\n<footer>nocal CLI</footer>\n</main>\n</body>\n</html>\n",
        mark(),
        escape_html(view.detail)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The TS CLI renders the same page, byte for byte, and the same CSP.
    #[test]
    fn matches_the_ts_page() {
        let page = render_callback_page(&CallbackPageView {
            tone: Tone::Error,
            headline: "Sign-in <x>",
            detail: "a & b",
            code: Some("c'\""),
        });
        assert_eq!(page, include_str!("testdata/callback_page.html"));
        assert_eq!(
            callback_page_csp(),
            "default-src 'none'; style-src 'sha256-hhWaj9sgm/qwzhUzWuKZ+W/3sdcVVwcZVi7r40azNwE='; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        );
    }

    #[test]
    fn escapes_and_pins_the_style() {
        let page = render_callback_page(&CallbackPageView {
            tone: Tone::Error,
            headline: "Sign-in <failed>",
            detail: "a & b",
            code: Some("x\"'"),
        });
        assert!(page.contains("<h1>Sign-in &#60;failed&#62;</h1>"));
        assert!(page.contains("<p>a &#38; b</p>"));
        assert!(page.contains("<code>x&#34;&#39;</code>"));
        assert!(page.contains(r#"<svg width="14" height="64" viewBox="0 0 14 64""#));
        let csp = callback_page_csp();
        assert!(csp.starts_with("default-src 'none'; style-src 'sha256-"));
        assert!(csp.ends_with("'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));
    }
}
