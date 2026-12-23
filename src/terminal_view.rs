use crate::block_view::{line_count, state_badge};
use crate::html::{Keyboard, document, esc};
use crate::model::*;

pub const XTERM: &str = include_str!("static/xterm-6.0.0.js");
pub const XTERM_STYLE: &str = include_str!("static/xterm-6.0.0.css");
pub const XTERM_FIT: &str = include_str!("static/addon-fit-0.11.0.js");
pub const TERMINAL_SCRIPT: &str = include_str!("static/terminal.js");

const STYLE: &str = r#"
.terminal-page { display: flex; flex-direction: column; height: 100vh; height: 100dvh; height: var(--visible-height, 100dvh); }
.thead { display: flex; align-items: center; gap: 8px; padding: 8px 12px; border-bottom: 1px solid var(--line); background: var(--panel); }
.thead b { flex: 1; font-family: ui-monospace, monospace; font-size: 14px; }
.banner { display: flex; align-items: center; gap: 8px; background: var(--warn-bg); color: var(--warn); font-size: 13px; padding: 6px 12px; }
.banner span { flex: 1; }
.over .block { max-width: 560px; margin: 0 auto; box-shadow: 0 8px 32px rgba(0,0,0,.25); }
.over .panel { max-width: 560px; margin: 0 auto; box-shadow: 0 8px 32px rgba(0,0,0,.25); }
.over .panel .actions { padding: 4px 0 0; }
.stay { margin-left: auto; font-size: 13px; }
.screen { position: relative; flex: 1; min-height: 0; overflow: hidden; background: #111111; }
.screen .xterm { padding: 4px; }
.screen.ended { opacity: .35; }
.keys { display: flex; flex-wrap: wrap; gap: 4px; padding: 6px; border-top: 1px solid var(--line); background: var(--panel); }
.keys button { flex: 1 0 13%; padding: 8px 0; }
.keys button.on { background: var(--agent); border-color: var(--agent); color: #fff; }
.clipboard-asks { position: absolute; left: 0; right: 0; bottom: 0; z-index: 10; }
.clipboard-ask { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 8px 12px; background: var(--warn-bg); color: var(--warn); font-size: 13px; border-top: 1px solid var(--line); }
.clipboard-ask span { flex: 1 1 180px; }
.clipboard-ask span b { display: block; color: var(--ink); font-weight: 600; margin-top: 2px; overflow-wrap: anywhere; }
.clipboard-ask .picks { display: flex; gap: 8px; flex-wrap: wrap; flex-basis: 100%; }
.ended-note { display: grid; gap: 12px; justify-items: center; padding: 24px 12px; text-align: center; color: var(--muted); }
[hidden] { display: none !important; }
"#;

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
<div class=\"picks\" id=\"question-picks\"></div></div></div>";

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
        ("connecting", "connecting…", "dot")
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
<div class=\"terminal-page\" id=\"terminal\" data-session=\"{name}\" data-state=\"{state}\"{opened_for}>\
<div class=\"thead\"><span class=\"{dot}\" id=\"dot\"></span><b>{name}</b>\
<span class=\"policy\" id=\"connection\">{connection}</span><button type=\"button\" id=\"close\">Close</button></div>\
<div class=\"banner\" id=\"banner\" hidden><span id=\"running-line\"></span>\
<button type=\"button\" class=\"no\" id=\"interrupt\">Interrupt</button></div>\
<div class=\"screen\" id=\"screen\"{hidden_while_stopped}>{CLIPBOARD_ASKS}</div>\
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
