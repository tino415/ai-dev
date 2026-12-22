const STYLE: &str = r#"
:root {
  --bg: #f6f5f2; --panel: #ffffff; --ink: #1d1d1b; --muted: #6b6a66; --line: #e2e0da;
  --agent: #3b5bdb; --agent-bg: #eef1fd; --me: #2b8a3e; --me-bg: #ebf7ee;
  --warn: #b35c00; --warn-bg: #fff4e6; --bad: #c92a2a; --code: #f1f0ec;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #161615; --panel: #1f1f1d; --ink: #ecebe6; --muted: #9c9a94; --line: #34332f;
    --agent: #91a7ff; --agent-bg: #232a45; --me: #8ce99a; --me-bg: #1e3324;
    --warn: #ffa94d; --warn-bg: #3a2a17; --bad: #ff8787; --code: #262624;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--ink); font: 15px/1.45 system-ui, sans-serif; }
a { color: var(--agent); }
header { padding: 12px 16px; border-bottom: 1px solid var(--line); background: var(--panel); display: flex; gap: 12px; align-items: baseline; flex-wrap: wrap; }
header h1 { overflow-wrap: anywhere; font-size: 17px; margin: 0; }
header .sub { color: var(--muted); font-size: 13px; }
header nav { flex-wrap: wrap; margin-left: auto; display: flex; gap: 12px; align-items: baseline; font-size: 13px; }
header nav form { margin: 0; }
.layout { display: grid; gap: 16px; padding: 16px; max-width: 1200px; margin: 0 auto; }
.single { padding: 16px; max-width: 900px; margin: 0 auto; }
footer.meta { margin-top: 2rem; padding: 8px 16px; border-top: 1px solid var(--line); color: var(--muted); font-size: 12px; }
.panel { background: var(--panel); border: 1px solid var(--line); border-radius: 10px; padding: 12px; margin-bottom: 16px; }
.panel h2 { font-size: 13px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); margin: 0 0 8px; }
.session { display: flex; justify-content: space-between; align-items: center; padding: 6px 0; border-top: 1px solid var(--line); gap: 8px; }
.session:first-of-type { border-top: 0; }
.session b { font-family: ui-monospace, monospace; font-size: 14px; }
.session > div:first-child { flex: 1; min-width: 0; }
.commands { display: grid; gap: 6px; margin-top: 8px; }
.commands label { font-size: 11px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
.commands input, .commands textarea { width: 100%; font-family: ui-monospace, monospace; }
.kind { font-size: 11px; padding: 1px 6px; border-radius: 4px; background: var(--code); color: var(--muted); }
.dot { width: 8px; height: 8px; border-radius: 50%; background: var(--me); display: inline-block; margin-right: 6px; }
.dot.off { background: var(--muted); }
.policy { font-size: 12px; color: var(--muted); }
.policy code { font-size: 11px; word-break: break-all; }
table.vars { width: 100%; border-collapse: collapse; font-size: 13px; }
table.vars td { padding: 4px 0; border-top: 1px solid var(--line); vertical-align: top; }
table.vars td:first-child { font-family: ui-monospace, monospace; padding-right: 8px; white-space: nowrap; }
table.vars td:nth-child(2) { font-family: ui-monospace, monospace; color: var(--muted); word-break: break-all; }
table.vars td:nth-child(3) { text-align: right; }
.secret { color: var(--warn) !important; }
.block { background: var(--panel); border: 1px solid var(--line); border-radius: 10px; margin-bottom: 16px; overflow: hidden; }
.block.agent { border-left: 4px solid var(--agent); }
.block.me { border-left: 4px solid var(--me); }
.block.rejected { border-left: 4px solid var(--muted); background: var(--bg); }
.block.rejected .bhead, .block.rejected .what, .block.rejected .why, .block.rejected pre, .block.rejected summary { color: var(--muted); }
.block.rejected pre { text-decoration: line-through; }
.block.rejected .reason { color: var(--ink); font-weight: 600; }
.bhead { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; padding: 8px 12px; font-size: 13px; border-bottom: 1px solid var(--line); }
.who { font-weight: 600; }
.agent .who { color: var(--agent); }
.me .who { color: var(--me); }
.state { margin-left: auto; font-size: 12px; padding: 2px 8px; border-radius: 10px; }
.s-proposed { background: var(--agent-bg); color: var(--agent); }
.s-read { background: var(--warn-bg); color: var(--warn); }
.s-done { background: var(--me-bg); color: var(--me); }
.s-bad { background: var(--warn-bg); color: var(--bad); }
.s-draft { background: var(--code); color: var(--muted); }
.why { padding: 8px 12px 0; font-size: 13px; color: var(--muted); }
.bname { font: 600 14px ui-monospace, monospace; }
.bname::after { content: "·"; margin-left: 8px; color: var(--muted); font-weight: 400; }
.what { padding: 8px 12px 0; font-size: 14px; }
.bhead input[name=name] { flex: 1; min-width: 8rem; max-width: 16rem; font-family: ui-monospace, monospace; }
input.describe { display: block; width: calc(100% - 24px); margin: 8px 12px 0; }
pre { margin: 8px 12px; padding: 10px; background: var(--code); border-radius: 6px; overflow-x: auto; font: 13px/1.4 ui-monospace, monospace; white-space: pre-wrap; overflow-wrap: anywhere; }
pre .var { color: var(--agent); font-weight: 600; background: var(--agent-bg); border-radius: 3px; padding: 0 2px; }
pre .k { color: var(--agent); }
pre .s { color: var(--me); }
pre .c { color: var(--muted); font-style: italic; }
pre .n { color: var(--warn); }
.label .lang { text-transform: none; letter-spacing: 0; }
.label a.edit { float: right; text-transform: none; letter-spacing: 0; font-size: 12px; }
pre.out { background: transparent; border: 1px dashed var(--line); max-height: calc(20 * 1.4em + 22px); overflow-y: auto; }
pre.out.failed { color: var(--bad); }
pre.out.last-run { max-height: calc(14em + 22px); overflow-y: auto; }
textarea.code { display: block; width: calc(100% - 24px); margin: 8px 12px; padding: 10px; background: var(--code); color: var(--ink); border: 1px solid transparent; border-radius: 6px; font: 13px/1.4 ui-monospace, monospace; resize: vertical; }
textarea.code:focus { border-color: var(--agent); outline: none; }
textarea.code[hidden] { display: none; }
pre.script { max-height: calc(20 * 1.4em + 20px); overflow-y: auto; }
.label { font-size: 11px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); margin: 8px 12px 0; }
details.part > summary { display: block; list-style: none; cursor: pointer; }
details.part > summary::-webkit-details-marker { display: none; }
details.part > summary::before { content: "▾ "; }
details.part:not([open]) > summary { margin-bottom: 8px; }
details.part:not([open]) > summary::before { content: "▸ "; }
.label .count { text-transform: none; letter-spacing: 0; }
.rows { background: var(--panel); border: 1px solid var(--line); border-radius: 10px; margin-bottom: 16px; overflow: hidden; }
.rows .r { display: flex; gap: 8px; align-items: center; padding: 9px 12px; border-top: 1px solid var(--line); font-size: 14px; text-decoration: none; color: var(--ink); }
.rows .r:first-child { border-top: 0; }
.rows .r b { font: 600 14px ui-monospace, monospace; }
.rows .r .to { color: var(--muted); font-size: 13px; }
.rows .r .state { font-size: 11px; }
.rows .r.sel { background: var(--agent-bg); }
.find { display: flex; gap: 8px; margin-bottom: 12px; }
.chips { display: flex; gap: 6px; flex-wrap: wrap; margin-bottom: 12px; }
.chips a { font-size: 12px; padding: 2px 10px; border-radius: 10px; border: 1px solid var(--line); background: var(--panel); color: var(--muted); text-decoration: none; }
.chips a.on { background: var(--ink); color: var(--panel); border-color: var(--ink); }
.sline { padding: 0 0 12px; font-size: 12px; color: var(--muted); }
.rows .r { flex-wrap: wrap; }
.rows .r:hover { background: var(--agent-bg); }
.rows .r b, .rows .r .to { overflow-wrap: anywhere; min-width: 0; }
.find { align-items: baseline; flex-wrap: wrap; }
.find .chips { margin: 0; flex: 1; }
.find > a { white-space: nowrap; }
.layout > * { min-width: 0; }
.layout { grid-template-columns: minmax(320px, 38%) minmax(0, 1fr); }
@media (max-width: 800px) { .layout { display: block; } .layout aside { display: none; } }
.actions { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; padding: 4px 12px 12px; }
.actions input { flex: 1; min-width: 12rem; }
input, select, textarea { font: inherit; font-size: 13px; padding: 5px 8px; border-radius: 6px; border: 1px solid var(--line); background: var(--panel); color: var(--ink); }
button { font: inherit; font-size: 13px; padding: 6px 12px; border-radius: 6px; border: 1px solid var(--line); background: var(--panel); color: var(--ink); cursor: pointer; }
button:disabled { opacity: .6; cursor: progress; }
button.primary { background: var(--agent); border-color: var(--agent); color: #fff; }
button.ok { background: var(--me); border-color: var(--me); color: #fff; }
button.no { color: var(--bad); }
.agentview { font: 12px/1.4 ui-monospace, monospace; background: var(--code); border-radius: 6px; padding: 8px 10px; margin: 0 12px 12px; color: var(--muted); }
.note { color: var(--muted); font-size: 13px; margin: 0 0 16px; }
.mcp { font: 12px/1.5 ui-monospace, monospace; }
.mcp > div { padding: 2px 0; }
.mcp .agent-row { display: flex; justify-content: space-between; align-items: center; gap: 8px; border-top: 1px solid var(--line); padding: 6px 0; font-family: system-ui, sans-serif; font-size: 13px; }
.row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; margin-top: 8px; }
.row input[name=name], .row input[name=value] { flex: 1; min-width: 6rem; }
.stack { display: grid; gap: 8px; }
.flash { position: fixed; left: 16px; right: 16px; bottom: 16px; max-width: 760px; margin: 0 auto; background: var(--panel); border: 1px solid var(--bad); border-radius: 10px; padding: 8px 12px; display: flex; gap: 8px; align-items: flex-start; box-shadow: 0 4px 16px rgba(0,0,0,.15); }
.flash[hidden] { display: none; }
.flash pre { flex: 1; margin: 0; color: var(--bad); background: transparent; padding: 4px 0; }
.err { color: var(--bad); }
code { font: 12px ui-monospace, monospace; background: var(--code); padding: 1px 4px; border-radius: 4px; }
header nav a.finder { display: inline-flex; gap: 6px; align-items: baseline; }
kbd { font: 11px ui-monospace, monospace; border: 1px solid var(--line); border-radius: 4px; padding: 1px 5px; color: var(--muted); background: var(--panel); }
@media (max-width: 800px) { header nav a.finder kbd { display: none; } }
.over { position: fixed; inset: 0; z-index: 10; background: rgba(0,0,0,.35); padding: 56px 16px 16px; overflow-y: auto; }
@media (max-width: 800px) { .over { padding-top: 16px; } }
.palette { max-width: 560px; margin: 0 auto; background: var(--panel); border: 1px solid var(--agent); border-radius: 10px; box-shadow: 0 8px 32px rgba(0,0,0,.25); overflow: hidden; }
.palette input { display: block; width: 100%; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; padding: 12px; font-size: 15px; }
.palette input:focus { outline: none; }
.palette .rows { border: 0; border-radius: 0; margin: 0; max-height: 360px; overflow-y: auto; }
.palette .r mark { background: none; color: var(--agent); font-weight: 700; }
.palette .r .kindof { margin-left: auto; font-size: 11px; color: var(--muted); }
.palette .hint { padding: 6px 12px; font-size: 11px; color: var(--muted); border-top: 1px solid var(--line); }
.palette .none { padding: 12px; color: var(--muted); font-size: 13px; }
article.panel:target { border-color: var(--agent); }
.rows .r > a { color: inherit; text-decoration: none; }
.rows .r > a:hover b { text-decoration: underline; }
.rows .r > form, .rows .r > .busy { margin-left: auto; }
.rows .r > .busy { color: var(--muted); font-size: 13px; }
.rows .r > .err, .rows .r > .decide { flex-basis: 100%; margin: 0; padding: 0; }
article.r:target { background: var(--agent-bg); }
"#;

pub const HTMX: &str = include_str!("static/htmx-2.0.11.min.js");
pub const HTMX_SSE: &str = include_str!("static/htmx-ext-sse-2.2.4.js");
pub const PAGE_SCRIPT: &str = include_str!("static/ai-dev.js");

const SCRIPTS: &str = "<script src=\"/static/htmx-2.0.11.min.js\"></script>\
<script src=\"/static/htmx-ext-sse-2.2.4.js\"></script><script src=\"/static/ai-dev.js\"></script>";

const NAV: &str = "<nav><a class=\"finder\" href=\"#find\" role=\"button\">Find <kbd>Ctrl K</kbd></a><a href=\"/\">Blocks</a><a href=\"/buttons\">Buttons</a><a href=\"/sessions\">Sessions</a><a href=\"/profiles\">Profiles</a>\
<form method=\"post\" action=\"/logout\"><button>Sign out</button></form></nav>";

const FLASH: &str = "<div id=\"flash\" class=\"flash\" role=\"alert\" hidden><pre></pre><button type=\"button\">Close</button></div>";

pub fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn page(title: &str, body: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "<header><h1>{}</h1>{NAV}</header><main class=\"single\">{body}</main>{}{FLASH}{SCRIPTS}",
            esc(title),
            footer()
        ),
    )
}

pub fn blocks_page(title: &str, sub: &str, layout: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "<header><h1>{}</h1><span class=\"sub\">{}</span>{NAV}</header>{layout}{}{FLASH}{SCRIPTS}",
            esc(title),
            esc(sub),
            footer()
        ),
    )
}

pub fn sign_in_page(title: &str, body: &str, script: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "<header><h1>ai-dev</h1></header><main class=\"single\">{body}</main>{}<script>{script}</script>",
            footer()
        ),
    )
}

const COMMIT_URL: &str = "https://github.com/tino415/ai-dev/commit/";

fn footer() -> String {
    footer_for(option_env!("AI_DEV_REV"))
}

fn footer_for(rev: Option<&str>) -> String {
    let version = concat!("ai-dev ", env!("CARGO_PKG_VERSION"));
    match rev {
        Some(rev) => {
            let (commit, dirty) = rev
                .strip_suffix("-dirty")
                .map_or((rev, ""), |commit| (commit, "-dirty"));
            let short: String = commit.chars().take(7).collect();
            format!(
                "<footer class=\"meta\">{version} · <a href=\"{COMMIT_URL}{}\">{}{dirty}</a></footer>",
                esc(commit),
                esc(&short)
            )
        }
        None => format!("<footer class=\"meta\">{version}</footer>"),
    }
}

pub enum Keyboard {
    CoversThePage,
    ShrinksThePage,
}

impl Keyboard {
    fn viewport(&self) -> &'static str {
        match self {
            Keyboard::CoversThePage => "width=device-width,initial-scale=1",
            Keyboard::ShrinksThePage => {
                "width=device-width,initial-scale=1,interactive-widget=resizes-content"
            }
        }
    }
}

pub fn document(title: &str, keyboard: Keyboard, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"{}\">\
<meta name=\"theme-color\" content=\"#3b5bdb\" media=\"(prefers-color-scheme: light)\">\
<meta name=\"theme-color\" content=\"#161615\" media=\"(prefers-color-scheme: dark)\">\
<link rel=\"manifest\" href=\"/static/manifest.webmanifest\">\
<link rel=\"icon\" href=\"/static/icon-192.png\">\
<link rel=\"apple-touch-icon\" href=\"/static/icon-192.png\">\
<title>{} · ai-dev</title><style>{STYLE}</style></head><body>{body}</body></html>",
        keyboard.viewport(),
        esc(title)
    )
}

#[cfg(test)]
mod tests {
    use super::footer_for;

    #[test]
    fn a_clean_rev_shows_seven_characters_linking_to_its_commit() {
        assert_eq!(
            footer_for(Some("89356b3c0ffee0000000000000000000000000ab")),
            "<footer class=\"meta\">ai-dev 0.1.0 · <a href=\"https://github.com/tino415/ai-dev/commit/89356b3c0ffee0000000000000000000000000ab\">89356b3</a></footer>"
        );
    }

    #[test]
    fn a_dirty_rev_says_dirty_and_links_to_the_commit_it_started_from() {
        assert_eq!(
            footer_for(Some("89356b3c0ffee0000000000000000000000000ab-dirty")),
            "<footer class=\"meta\">ai-dev 0.1.0 · <a href=\"https://github.com/tino415/ai-dev/commit/89356b3c0ffee0000000000000000000000000ab\">89356b3-dirty</a></footer>"
        );
    }

    #[test]
    fn no_rev_shows_the_version_alone() {
        assert_eq!(
            footer_for(None),
            "<footer class=\"meta\">ai-dev 0.1.0</footer>"
        );
    }
}
