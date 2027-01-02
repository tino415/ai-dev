use crate::block_view::{line_count, state_badge};
use crate::html::{Keyboard, document, esc};
use crate::model::*;

pub const XTERM: &str = include_str!("static/xterm-6.0.0.js");
pub const XTERM_STYLE: &str = include_str!("static/xterm-6.0.0.css");
pub const XTERM_FIT: &str = include_str!("static/addon-fit-0.11.0.js");
pub const TERMINAL_SCRIPT: &str = include_str!("static/terminal.js");

const STYLE: &str = r#"
.terminal-page{display:flex;flex-direction:column;height:100vh;height:100dvh;height:var(--visible-height,100dvh);background:var(--bg)}
.thead{display:flex;align-items:center;gap:var(--s2);padding:0 var(--s3);min-height:44px;border-bottom:1px solid var(--line2);background:var(--panel)}
.thead b{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font:600 14px var(--mono)}
.terminal-page.full .thead{display:none}
.dot.conn{background:var(--warn);animation:blink 1s steps(1) infinite}
.banner{display:flex;align-items:center;gap:var(--s2);background:var(--warn-bg);color:var(--warn);font:12px var(--mono);padding:var(--s1) var(--s3);min-height:var(--row);border-bottom:1px solid var(--warn)}
.banner span{flex:1;padding:var(--s1) 0}
.screen{position:relative;flex:1;min-height:0;overflow:hidden;background:var(--screen);color:#d8d8d2;font:13px/1.35 var(--mono)}
.screen .xterm{padding:var(--s1);touch-action:none}
.screen.ended{opacity:.35}
.conn-center{position:absolute;inset:0;z-index:5;display:grid;place-content:center;background:var(--screen);font:13px var(--mono);color:#d8d8d2;gap:var(--s2);text-align:left}
.terminal-page:not([data-state="connecting"]) .conn-center{display:none}
.view-layer{position:absolute;top:0;left:0;right:0;z-index:7;display:flex;flex-direction:column;align-items:flex-end;pointer-events:none}
.view-layer>*{pointer-events:auto;touch-action:none}
.view-layer button{height:44px;min-width:44px}
.view-bar{align-self:stretch;display:flex;flex-wrap:wrap;align-items:center;gap:var(--s2);padding:var(--s1) var(--s3);background:var(--panel);color:var(--ink);border-bottom:1px solid var(--line2)}
.view-bar span{min-width:2ch;text-align:center}
.view-bar #keys-setting{margin-left:auto}
.view-layer .dots{display:none;margin:var(--s1);padding:0;background:var(--screen);border-color:currentColor;color:#d8d8d2;opacity:.5}
.terminal-page.full .dots{display:inline-flex}
.view-bar[hidden]~.dots{margin-top:calc(var(--s1) + var(--row-height,18px))}
.copy,.handle{position:absolute;z-index:8;touch-action:none}
.copy{width:max-content;height:auto;min-height:44px;min-width:72px;max-width:100%;white-space:normal;background:var(--agent);border-color:var(--agent);color:var(--onfill);font-weight:600}
.handle{width:44px;height:44px;cursor:grab}
.handle::before{content:"";position:absolute;top:0;width:20px;height:20px;background:var(--agent);border-radius:50%}
#selection-start::before{right:0;border-top-right-radius:0}
#selection-end::before{left:0;border-top-left-radius:0}
.selecting .copy{visibility:hidden}
@media (any-pointer:fine) and (not (any-pointer:coarse)){.handle{display:none}}
.keys{display:flex;flex-wrap:wrap;gap:var(--s1);padding:var(--s1);border-top:1px solid var(--line2);background:var(--panel)}
.terminal-page[data-keys="off"] .keys,
.terminal-page[data-keys="auto"]:not([data-keyboard]) .keys{display:none}
.keys button{flex:1 0 12%;padding:0}
.keys button.on{background:var(--agent);border-color:var(--agent);color:var(--onfill)}
.terminal-page[data-state="connecting"] .keys button{opacity:.45;pointer-events:none}
.ended-note{display:grid;gap:var(--s3);justify-items:center;padding:var(--s4) var(--s3);text-align:center;color:var(--muted);font:13px var(--mono);border-top:1px solid var(--line2);background:var(--panel)}
.over .block,.over .panel{max-width:560px;margin:0 auto}
.over .panel .actions{padding:var(--s1) 0 0}
.stay{margin-left:auto;font:12px var(--mono);display:inline-flex;align-items:center;min-height:var(--h)}
.clipboard-asks{position:absolute;left:0;right:0;bottom:0;z-index:10;max-height:100%;overflow-y:auto}
.clipboard-ask{display:flex;align-items:center;gap:var(--s2);flex-wrap:wrap;padding:var(--s2) var(--s3);background:var(--warn-bg);color:var(--warn);font:12px var(--mono);border-top:1px solid var(--warn)}
.clipboard-ask span{flex:1 1 180px}
.clipboard-ask span b{display:block;color:var(--ink);font-weight:600;margin-top:var(--s1);overflow-wrap:anywhere}
.clipboard-ask .picks{display:flex;gap:var(--s2);flex-wrap:wrap;flex-basis:100%}
.clipboard-ask.gpg span{flex-basis:100%}
.clipboard-ask.gpg span b{white-space:pre-wrap;max-height:calc(var(--visible-height,100dvh)*.25);overflow-y:auto}
.clipboard-ask.gpg span em{display:block;font-style:normal;color:var(--bad);margin-top:var(--s1);max-height:calc(var(--visible-height,100dvh)*.1);overflow-y:auto}
.clipboard-ask.gpg input{flex:1 1 140px}
"#;

const VIEW_BAR: &str = "<div class=\"view-layer\" id=\"view-layer\"><div class=\"view-bar\" id=\"view-bar\" hidden>\
<button type=\"button\" id=\"smaller-text\" aria-label=\"Smaller text\">A−</button>\
<span id=\"text-size\"></span>\
<button type=\"button\" id=\"larger-text\" aria-label=\"Larger text\">A+</button>\
<button type=\"button\" id=\"keys-setting\">Keys auto</button>\
<button type=\"button\" id=\"full-screen\">Full screen</button></div>\
<button type=\"button\" class=\"dots\" id=\"dots\" aria-label=\"View\" aria-expanded=\"false\">⋯</button></div>";

const SELECTION: &str = "<div id=\"selection\" hidden>\
<div class=\"handle\" id=\"selection-start\"></div><div class=\"handle\" id=\"selection-end\"></div>\
<button type=\"button\" class=\"copy\" id=\"copy-selection\">Copy</button></div>";

const CLIPBOARD_ASKS: &str = "<div class=\"clipboard-asks\">\
<div class=\"clipboard-ask\" id=\"clipboard-copy\" hidden>\
<span>A program in this session copied text. Tap Copy to put it on this device's clipboard.</span>\
<button type=\"button\" class=\"no\" id=\"clipboard-dismiss\">Dismiss</button>\
<button type=\"button\" class=\"ok\" id=\"clipboard-copy-now\">Copy</button></div>\
<div class=\"clipboard-ask\" id=\"clipboard-ask\" hidden>\
<span>A program in this session asks to read this device's clipboard.</span>\
<button type=\"button\" class=\"no\" id=\"clipboard-deny\">Deny</button>\
<button type=\"button\" class=\"ok\" id=\"clipboard-allow\">Allow once</button></div>\
<div class=\"clipboard-ask\" id=\"question\" hidden>\
<span>A program in this session asks:<b id=\"question-text\"></b></span>\
<button type=\"button\" class=\"no\" id=\"question-no\">No</button>\
<button type=\"button\" class=\"no\" id=\"question-dismiss\">Dismiss</button>\
<button type=\"button\" class=\"ok\" id=\"question-yes\">Yes</button>\
<button type=\"button\" class=\"ok\" id=\"question-passkey\">Confirm with passkey</button>\
<div class=\"picks\" id=\"question-picks\"></div></div>\
<div class=\"clipboard-ask gpg\" id=\"passphrase\" hidden>\
<span>A program in this session asks for a passphrase:<b id=\"passphrase-text\"></b><em id=\"passphrase-error\" hidden></em></span>\
<input type=\"password\" id=\"passphrase-field\" aria-label=\"Passphrase\" placeholder=\"Passphrase\" autocomplete=\"off\" autocapitalize=\"off\" spellcheck=\"false\">\
<button type=\"button\" class=\"no\" id=\"passphrase-cancel\">Cancel</button>\
<button type=\"button\" class=\"ok\" id=\"passphrase-ok\">OK</button></div></div>";

const KEYS: [(&str, &str); 14] = [
    ("esc", "Esc"),
    ("tab", "Tab"),
    ("ctrl", "Ctrl"),
    ("up", "↑"),
    ("down", "↓"),
    ("left", "←"),
    ("right", "→"),
    ("ctrl-c", "^C"),
    ("ctrl-d", "^D"),
    ("|", "|"),
    ("~", "~"),
    ("/", "/"),
    ("-", "-"),
    ("pgup", "PgUp"),
];

const CONNECTING: &str = "connecting…";

pub fn page(session: &str, running: bool, opened_for: Option<(String, String)>) -> String {
    let name = esc(session);
    let opened_for = opened_for
        .map(|(block, back)| {
            format!(
                " data-block=\"{}\" data-back=\"{}\"",
                esc(&block),
                esc(&back)
            )
        })
        .unwrap_or_default();
    let (state, connection, dot) = if running {
        ("connecting", CONNECTING, "dot conn")
    } else {
        ("stopped", "session stopped", "dot off")
    };
    let hidden_while_stopped = if running { "" } else { " hidden" };
    let hidden_while_running = if running { " hidden" } else { "" };
    let keys: String = KEYS
        .iter()
        .map(|(key, label)| {
            format!(
                "<button type=\"button\" data-key=\"{}\">{label}</button>",
                esc(key)
            )
        })
        .collect();
    document(
        session,
        Keyboard::ShrinksThePage,
        &format!(
            "<link rel=\"stylesheet\" href=\"/static/xterm-6.0.0.css\"><style>{STYLE}</style>\
<div class=\"terminal-page\" id=\"terminal\" data-session=\"{name}\" data-state=\"{state}\" data-keys=\"auto\"{opened_for}>\
<div class=\"thead\"><span class=\"{dot}\" id=\"dot\"></span><b>{name}</b>\
<span class=\"policy\" id=\"connection\">{connection}</span>\
<button type=\"button\" id=\"view\" aria-expanded=\"false\"{hidden_while_stopped}>View</button>\
<button type=\"button\" id=\"close\">Close</button></div>\
<div class=\"banner\" id=\"banner\" hidden><span id=\"running-line\"></span>\
<button type=\"button\" class=\"no\" id=\"interrupt\">Interrupt</button></div>\
<div class=\"screen\" id=\"screen\"{hidden_while_stopped}>\
<div class=\"conn-center\"><span>{CONNECTING} <span class=\"cursor\"></span></span></div>{VIEW_BAR}{SELECTION}{CLIPBOARD_ASKS}</div>\
<div class=\"keys\" id=\"keys\"{hidden_while_stopped}>{keys}</div>\
<div class=\"ended-note\" id=\"stopped\"{hidden_while_running}>The session is not running.\
<form method=\"post\" action=\"/sessions/{name}/start\" id=\"start\"><button class=\"primary\">Start session</button></form>\
<span class=\"err\" id=\"start-error\"></span></div>\
<div class=\"ended-note\" id=\"disconnected\" hidden>The connection dropped.\
<button type=\"button\" class=\"primary\" id=\"reconnect\">Reconnect</button></div></div><div class=\"over\" id=\"ended\" hidden></div>\
<script src=\"/static/xterm-6.0.0.js\"></script><script src=\"/static/addon-fit-0.11.0.js\"></script>\
<script src=\"/static/passkey.js\"></script><script src=\"/static/terminal.js\"></script>"
        ),
    )
}

pub fn running_line(block: &Block) -> String {
    let what = match (&block.home, &block.name) {
        (Home::Button, Some(name)) => format!("Button {name}"),
        (_, Some(name)) => format!("Block {name}"),
        (_, None) => format!("Block {}", block.id),
    };
    format!("{what} is running here: what you type goes into its output.")
}

const STAY: &str = "<a class=\"stay\" href=\"#\" data-stay>Stay in the terminal</a>";
pub const TYPED_INTO: &str =
    "You typed into this block, so the agent reads it only after you allow it.";

pub fn ended_popup(block: &Block, back: &str) -> String {
    let back = esc(back);
    let output = block.output.as_deref().unwrap_or_default();
    if block.home == Home::Button {
        return format!(
            "<article class=\"panel\"><div class=\"row\"><strong>{name}</strong>{state:?}</div>\
<pre class=\"out last-run\">{output}</pre><div class=\"actions decide\">\
<button class=\"primary\" type=\"button\" data-back=\"{back}\">Back to {name}</button>{STAY}</div></article>",
            name = esc(block.name.as_deref().unwrap_or_default()),
            state = block.state,
            output = esc(output),
        );
    }
    let undecided = block.proposed_by_agent() && block.read == ReadDecision::Undecided;
    let (badge, state) = state_badge(block);
    let name = block
        .name
        .as_ref()
        .map(|name| format!("<b class=\"bname\">{}</b>", esc(name)))
        .unwrap_or_default();
    let who = match block.proposed_by_agent() {
        true => esc(&block.author),
        false => "me".to_string(),
    };
    let label = match undecided {
        true => "output (only you see it so far)",
        false => "output",
    };
    let columns = block
        .columns
        .map(|columns| format!(" · {columns} columns"))
        .unwrap_or_default();
    let typed_into = match block.typed_into && undecided {
        true => format!("<div class=\"why\">{TYPED_INTO}</div>"),
        false => String::new(),
    };
    let actions = match undecided {
        true => format!(
            "<button class=\"ok\" type=\"button\" data-post=\"/b/{id}/release\" data-back=\"{back}\">Let agent read</button>\
<button class=\"no\" type=\"button\" data-post=\"/b/{id}/hide\" data-back=\"{back}\">Keep hidden</button>",
            id = block.id
        ),
        false => format!(
            "<button class=\"primary\" type=\"button\" data-back=\"{back}\">Back to the block</button>"
        ),
    };
    format!(
        "<div class=\"block {side}\"><div class=\"bhead\">{name}<span class=\"who\">{who}</span> → <b>{session}</b>\
<span class=\"state {badge}\">{state}</span></div>\
<div class=\"label\">{label} <span class=\"count\">· {lines}{columns}</span></div>\
<pre class=\"out{failed}\">{output}</pre>{typed_into}<div class=\"actions decide\">{actions}{STAY}</div>\
<p class=\"err\" data-error></p></div>",
        side = if block.proposed_by_agent() {
            "agent"
        } else {
            "me"
        },
        session = esc(&block.session),
        lines = line_count(output),
        failed = if block.state == BlockState::Failed {
            " failed"
        } else {
            ""
        },
        output = esc(output),
    )
}

#[cfg(test)]
mod tests {
    use super::page;

    #[test]
    fn the_terminal_page_has_no_menu() {
        let html = page("sh", true, None);

        assert!(!html.contains("<nav"));
        assert!(!html.contains("class=\"tabbar\""));
    }

    #[test]
    fn before_the_socket_opens_the_terminal_says_connecting() {
        let html = page("sh", true, None);

        assert!(html.contains("<span class=\"policy\" id=\"connection\">connecting…</span>"));
        assert!(html.contains(
            "<div class=\"conn-center\"><span>connecting… <span class=\"cursor\"></span></span></div>"
        ));
    }
}
