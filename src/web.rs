use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Form, Json, Router};
use futures::stream::SplitSink;
use futures::{SinkExt, Stream, StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::broadcast::error::RecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use crate::auth::{Auth, PASSKEY_CEREMONY, PASSKEY_SCRIPT};
use crate::block_view::{block_view, policy_text, toggle_label};
use crate::blocks;
use crate::buttons::{self, View};
use crate::core::{
    Change, ClipboardAnswer, Core, ListedSession, PageRequest, Starts, VariableScope,
};
use crate::html::{HTMX, HTMX_SSE, PAGE_SCRIPT, Section, esc, page, sign_in_page};
use crate::model::*;
use crate::question::{Asks, PageReply, Passphrase, Question};
use crate::sessions::{Contents, Folder, setup_lines, whole_seconds_above_zero};
use crate::terminal_view::{self, TERMINAL_SCRIPT, XTERM, XTERM_FIT, XTERM_STYLE};
use crate::tmux::{TerminalSize, pty_size};

#[derive(Clone)]
pub struct App {
    pub core: Arc<Core>,
    pub auth: Arc<Auth>,
}

type Fail = (StatusCode, String);
type Done = Result<Redirect, Fail>;
type Answer = Result<Response, Fail>;

fn bad(error: String) -> Fail {
    (StatusCode::BAD_REQUEST, error)
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/find", get(finder_rows))
        .route("/buttons", get(buttons_page))
        .merge(button_routes("/buttons/{session}/{name}"))
        .merge(button_routes("/buttons/{session}/{group}/{name}"))
        .route("/one-off", get(|| async { Redirect::to("/") }))
        .route(
            "/n/{*notebook_path}",
            any(|| async { Redirect::to("/buttons") }),
        )
        .route("/events", get(events))
        .route("/b/{id}", get(detail))
        .route("/b/{id}/run", post(run_block))
        .route("/b/{id}/run-and-release", post(run_and_release_block))
        .route("/b/{id}/hold-read", post(hold_read))
        .route("/b/{id}/rerun", post(rerun_block))
        .route("/b/{id}/interrupt", post(interrupt_block))
        .route("/b/{id}/start-and-run", post(start_and_run_block))
        .route("/b/{id}/cancel-start", post(cancel_start))
        .route("/b/{id}/reject", post(reject_block))
        .route("/b/{id}/delete", post(delete_block))
        .route("/b/{id}/release", post(release_block))
        .route("/b/{id}/hide", post(hide_block))
        .route("/sessions", get(sessions_page).post(create_session))
        .route("/sessions/{name}", get(session_page))
        .route("/new-session", get(new_session_page))
        .route("/sessions/{name}/start", post(start_session))
        .route("/sessions/{name}/stop", post(stop_session))
        .route("/sessions/{name}/delete", post(delete_session))
        .route("/sessions/{name}/settings", post(update_session))
        .route("/sessions/{name}/terminal", get(terminal_page))
        .route("/sessions/{name}/terminal/socket", get(terminal_socket))
        .route("/sessions/{name}/terminal/ended", get(ended_popup))
        .route(
            "/sessions/{name}/questions/{id}/passkey/start",
            post(start_the_passkey_check),
        )
        .route(
            "/sessions/{name}/questions/{id}/passkey/finish",
            post(finish_the_passkey_check),
        )
        .route(
            "/sessions/{name}/terminal/interrupt",
            post(interrupt_in_the_terminal),
        )
        .route("/profiles", get(profiles_page).post(create_profile))
        .route("/profiles/{name}/var", post(set_profile_var))
        .route("/profiles/{name}/var/delete", post(delete_profile_var))
        .route(
            "/static/htmx-2.0.11.min.js",
            get(|| asset(SCRIPT, VERSIONED, HTMX.as_bytes())),
        )
        .route(
            "/static/htmx-ext-sse-2.2.4.js",
            get(|| asset(SCRIPT, VERSIONED, HTMX_SSE.as_bytes())),
        )
        .route(
            "/static/ai-dev.js",
            get(|| asset(SCRIPT, REVALIDATE, PAGE_SCRIPT.as_bytes())),
        )
        .route(
            "/static/xterm-6.0.0.js",
            get(|| asset(SCRIPT, VERSIONED, XTERM.as_bytes())),
        )
        .route(
            "/static/xterm-6.0.0.css",
            get(|| asset(STYLESHEET, VERSIONED, XTERM_STYLE.as_bytes())),
        )
        .route(
            "/static/addon-fit-0.11.0.js",
            get(|| asset(SCRIPT, VERSIONED, XTERM_FIT.as_bytes())),
        )
        .route(
            "/static/terminal.js",
            get(|| asset(SCRIPT, REVALIDATE, TERMINAL_SCRIPT.as_bytes())),
        )
        .route(
            "/static/passkey.js",
            get(|| asset(SCRIPT, REVALIDATE, PASSKEY_CEREMONY.as_bytes())),
        )
        .route(
            "/static/sign-in.js",
            get(|| asset(SCRIPT, REVALIDATE, PASSKEY_SCRIPT.as_bytes())),
        )
        .route(
            "/static/manifest.webmanifest",
            get(|| asset("application/manifest+json", REVALIDATE, MANIFEST)),
        )
        .route(
            "/static/icon-192.png",
            get(|| asset("image/png", REVALIDATE, ICON_192)),
        )
        .route(
            "/static/icon-512.png",
            get(|| asset("image/png", REVALIDATE, ICON_512)),
        )
        .route(
            "/static/icon-maskable-512.png",
            get(|| asset("image/png", REVALIDATE, ICON_MASKABLE_512)),
        )
        .route("/login", get(login_page))
        .route("/enroll", get(enroll_page))
        .route("/logout", post(logout))
        .route("/auth/register/start", post(register_start))
        .route("/auth/register/finish", post(register_finish))
        .route("/auth/login/start", post(login_start))
        .route("/auth/login/finish", post(login_finish))
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(app.clone(), require_login))
        .layer(middleware::from_fn_with_state(
            app.clone(),
            refuse_writes_from_other_sites,
        ))
        .layer(middleware::from_fn_with_state(
            app.clone(),
            with_security_headers,
        ))
        .with_state(app)
}

fn button_routes(button: &str) -> Router<App> {
    Router::new()
        .route(button, get(button_page))
        .route(&format!("{button}/run"), post(run_button))
        .route(&format!("{button}/start-and-run"), post(start_button))
        .route(&format!("{button}/cancel-start"), post(cancel_button))
        .route(&format!("{button}/status"), get(button_status))
        .route(
            &format!("{button}/{{id}}/interrupt"),
            post(button_interrupt),
        )
}

const PUBLIC_PATHS: [&str; 6] = [
    "/login",
    "/enroll",
    "/auth/register/start",
    "/auth/register/finish",
    "/auth/login/start",
    "/auth/login/finish",
];

async fn require_login(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let public = PUBLIC_PATHS.contains(&path) || path.starts_with("/static/");
    if public || app.auth.is_logged_in(request.headers()) {
        return next.run(request).await;
    }
    if request.method() == Method::GET {
        let uri = request
            .uri()
            .path_and_query()
            .map_or("/", |value| value.as_str());
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("next", uri)
            .finish();
        Redirect::to(&format!("/login?{query}")).into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "sign in with your passkey").into_response()
    }
}

const FROM_ANOTHER_SITE: &str = "this request came from another site";

async fn refuse_writes_from_other_sites(
    State(app): State<App>,
    request: Request,
    next: Next,
) -> Response {
    if reads_only(request.method()) || sent_by_this_origin(request.headers(), app.core.origin()) {
        return next.run(request).await;
    }
    (StatusCode::FORBIDDEN, FROM_ANOTHER_SITE).into_response()
}

fn reads_only(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn sent_by_this_origin(headers: &HeaderMap, origin: &str) -> bool {
    let sent = |name: &str| headers.get(name).map(HeaderValue::as_bytes);
    match (sent("sec-fetch-site"), sent("origin")) {
        (Some(site), _) => site == b"same-origin" || site == b"none",
        (None, Some(from)) => from == origin.as_bytes(),
        (None, None) => true,
    }
}

async fn with_security_headers(State(app): State<App>, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let policy = content_security_policy(app.core.origin());
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&policy).expect("the origin is header text"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    response
}

fn content_security_policy(origin: &str) -> String {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; \
connect-src 'self' {}; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        socket_origin(origin)
    )
}

fn socket_origin(origin: &str) -> String {
    origin.replacen("http", "ws", 1)
}

const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLESHEET: &str = "text/css; charset=utf-8";
const VERSIONED: &str = "public, max-age=86400";
const REVALIDATE: &str = "no-cache";

const MANIFEST: &[u8] = include_bytes!("static/manifest.webmanifest");
const ICON_192: &[u8] = include_bytes!("static/icon-192.png");
const ICON_512: &[u8] = include_bytes!("static/icon-512.png");
const ICON_MASKABLE_512: &[u8] = include_bytes!("static/icon-maskable-512.png");

async fn asset(
    content_type: &'static str,
    cache_control: &'static str,
    body: &'static [u8],
) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache_control),
        ],
        body,
    )
}

fn from_htmx(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request")
}

async fn even_if_the_browser_leaves<T: Send + 'static>(
    work: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    tokio::spawn(work)
        .await
        .map_err(|error| error.to_string())?
}

#[derive(Deserialize)]
struct NameForm {
    name: String,
}

#[derive(Deserialize, Clone)]
struct RenderedAt {
    session: Option<String>,
    id: Option<String>,
    #[serde(default)]
    since: u64,
}

#[derive(Deserialize)]
struct VarForm {
    name: String,
    value: Option<String>,
    secret: Option<String>,
}

impl RenderedAt {
    fn filter(&self) -> Option<&str> {
        self.session
            .as_deref()
            .filter(|s| crate::core::valid_name(s))
    }
}

async fn home(State(app): State<App>, Query(q): Query<RenderedAt>) -> Html<String> {
    Html(blocks::home(&app.core, q.filter()))
}

async fn detail(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(q): Query<RenderedAt>,
) -> Response {
    let version = app.core.changes_so_far();
    match app.core.block(&id).filter(Block::is_one_off) {
        Some(block) => {
            Html(blocks::detail(&app.core, &block, q.filter(), version).await).into_response()
        }
        None => (
            StatusCode::GONE,
            Html(page("Queue", Section::Queue, blocks::GONE)),
        )
            .into_response(),
    }
}

async fn events(
    State(app): State<App>,
    Query(rendered): Query<RenderedAt>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let core = Arc::clone(&app.core);
    let changes = BroadcastStream::new(core.subscribe());
    let missed_before_listening = if core.changes_so_far() > rendered.since {
        vec![Ok(Event::default()
            .event("stale")
            .data("changed while loading"))]
    } else {
        Vec::new()
    };
    let events = changes
        .then(move |change| {
            let core = Arc::clone(&core);
            let q = rendered.clone();
            async move { updates(&core, &q, change).await }
        })
        .flat_map(stream::iter);
    Sse::new(stream::iter(missed_before_listening).chain(events)).keep_alive(KeepAlive::default())
}

async fn updates(
    core: &Core,
    q: &RenderedAt,
    change: Result<Change, BroadcastStreamRecvError>,
) -> Vec<Result<Event, Infallible>> {
    let changed = match change {
        Err(_) => return vec![Ok(Event::default().event("stale").data("missed changes"))],
        Ok(
            Change::Block {
                home: Home::OneOff,
                id,
            }
            | Change::BlockAdded {
                home: Home::OneOff,
                id,
            }
            | Change::BlockMoved {
                home: Home::OneOff,
                id,
            },
        ) => Some(id),
        Ok(Change::Sessions) => None,
        _ => return Vec::new(),
    };
    let mut events = vec![Ok(Event::default().event("blocks").data(blocks::list(
        core,
        q.filter(),
        q.id.as_deref(),
    )))];
    if let Some(id) = q.id.as_deref().filter(|id| crate::core::valid_name(id)) {
        let version = core.changes_so_far();
        let block = core.block(id).filter(Block::is_one_off);
        if changed.as_deref() == Some(id) {
            let html = block
                .as_ref()
                .map(|b| block_view(version, core, b))
                .unwrap_or_else(|| format!(r#"<p data-v="{version}">{}</p>"#, blocks::GONE));
            events.push(Ok(Event::default().event(format!("b-{id}")).data(html)));
        } else if changed.is_none()
            && let Some(block) = block
        {
            events.push(Ok(Event::default()
                .event("session-line")
                .data(blocks::session_line(core, &block.session).await)));
        }
    }
    events
}

// blocks

#[derive(Deserialize)]
struct RunForm {
    code: Option<String>,
    note: Option<String>,
}

#[derive(Deserialize)]
struct RejectForm {
    note: Option<String>,
}

fn require_block(app: &App, id: &str) -> Result<(), Fail> {
    app.core
        .block(id)
        .filter(Block::is_one_off)
        .map(|_| ())
        .ok_or((StatusCode::GONE, blocks::GONE.into()))
}

fn navigate(headers: &HeaderMap, url: &str) -> Response {
    if from_htmx(headers) {
        [("hx-redirect", url)].into_response()
    } else {
        Redirect::to(url).into_response()
    }
}

fn answer_for_block(app: &App, headers: &HeaderMap, id: &str) -> Response {
    if !from_htmx(headers) {
        return navigate(headers, &format!("/b/{id}"));
    }
    let version = app.core.changes_so_far();
    match app.core.block(id) {
        Some(block) => Html(block_view(version, &app.core, &block)).into_response(),
        None => navigate(headers, "/"),
    }
}
async fn run_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RunForm>,
) -> Answer {
    require_block(&app, &id)?;
    run_in_the_terminal(&app, &headers, &id, || {
        app.core.approve_run(&id, form.code, form.note)
    })
    .await
}

async fn run_and_release_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RunForm>,
) -> Answer {
    require_block(&app, &id)?;
    run_in_the_terminal(&app, &headers, &id, || {
        app.core.approve_run_and_release(&id, form.code, form.note)
    })
    .await
}

async fn run_in_the_terminal(
    app: &App,
    headers: &HeaderMap,
    id: &str,
    run: impl FnOnce() -> Result<(), String>,
) -> Answer {
    let session = app
        .core
        .block(id)
        .map(|block| block.session)
        .ok_or((StatusCode::GONE, blocks::GONE.to_string()))?;
    if !app.core.is_running(&session).await {
        run().map_err(bad)?;
        return Ok(answer_for_block(app, headers, id));
    }
    app.core.start_when_a_terminal_page_is_sized(id);
    if let Err(error) = run() {
        app.core.start_at_once(id);
        return Err(bad(error));
    }
    let back = page_the_run_was_asked_on(headers).unwrap_or_else(|| format!("/b/{id}"));
    Ok(navigate(headers, &terminal_link(&session, id, &back)))
}

fn page_the_run_was_asked_on(headers: &HeaderMap) -> Option<String> {
    ["hx-current-url", "referer"]
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok())
        .filter_map(path_of_url)
        .find(|path| is_a_local_path(path))
        .map(str::to_string)
}

fn path_of_url(url: &str) -> Option<&str> {
    let (_, after_scheme) = url.split_once("://")?;
    after_scheme.find('/').map(|at| &after_scheme[at..])
}

fn is_a_local_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path
            .chars()
            .any(|c| c == '\\' || c.is_ascii_control() || c.is_whitespace())
}

fn terminal_link(session: &str, block: &str, back: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("block", block)
        .append_pair("back", back)
        .finish();
    format!("/sessions/{}/terminal?{query}", path_segment(session))
}

async fn hold_read(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    require_block(&app, &id)?;
    app.core.hold_read(&id).map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &id))
}

async fn rerun_block(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    require_block(&app, &id)?;
    run_in_the_terminal(&app, &headers, &id, || app.core.rerun_block(&id)).await
}

async fn interrupt_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    require_block(&app, &id)?;
    app.core.interrupt_block(&id).await.map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &id))
}

async fn start_and_run_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    require_block(&app, &id)?;
    let core = Arc::clone(&app.core);
    let block_id = id.clone();
    app.core.start_when_a_terminal_page_is_sized(&id);
    let started =
        even_if_the_browser_leaves(async move { core.start_and_run(&block_id).await }).await;
    if let Err(error) = started {
        app.core.start_at_once(&id);
        return Err(bad(error));
    }
    let session = app
        .core
        .block(&id)
        .map(|block| block.session)
        .ok_or((StatusCode::GONE, blocks::GONE.to_string()))?;
    let back = page_the_run_was_asked_on(&headers).unwrap_or_else(|| format!("/b/{id}"));
    Ok(navigate(&headers, &terminal_link(&session, &id, &back)))
}

async fn cancel_start(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    require_block(&app, &id)?;
    app.core.cancel_start(&id).map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &id))
}

async fn reject_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RejectForm>,
) -> Answer {
    require_block(&app, &id)?;
    app.core.reject_block(&id, form.note).map_err(bad)?;
    Ok(navigate(&headers, "/"))
}

async fn delete_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    require_block(&app, &id)?;
    app.core.delete_block(&id).map_err(bad)?;
    Ok(navigate(&headers, "/"))
}

async fn release_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    require_block(&app, &id)?;
    app.core
        .decide_read(&id, ReadDecision::Released)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &id))
}

async fn hide_block(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    require_block(&app, &id)?;
    app.core
        .decide_read(&id, ReadDecision::Hidden)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &id))
}

// sessions

const SESSION_COLUMNS: &str = "<div class=\"thr\"><span>state</span><span>name</span><span>type</span><span>policy</span><span>actions</span></div>";

const NO_SESSIONS: &str = "<div class=\"empty\"><span class=\"big\">No sessions yet.</span> \
<span class=\"mono\">Create one to run blocks in it.</span>\
<a class=\"btn\" href=\"/new-session\">+ New session</a></div>";

const BLOCK_SECONDS_RULE: &str = "block seconds is a whole number above 0, or empty for no limit";

async fn sessions_page(State(app): State<App>) -> Html<String> {
    Html(page(
        "Sessions",
        Section::Sessions,
        &session_list(&app.core.sessions().await),
    ))
}

fn session_list(listed: &[ListedSession]) -> String {
    let count_and_new = format!(
        "<div class=\"find\"><span class=\"sline\">{}</span><a href=\"/new-session\">+ New session</a></div>",
        counted(listed.len(), "session")
    );
    if listed.is_empty() {
        return format!("{count_and_new}{NO_SESSIONS}");
    }
    let rows: String = listed.iter().map(session_row).collect();
    format!("{count_and_new}<div class=\"sessions\">{SESSION_COLUMNS}{rows}</div>")
}

fn session_row(listed: &ListedSession) -> String {
    match &listed.folder {
        None => gone_session_row(listed),
        Some(folder) => match &folder.contents {
            Contents::Session(def) => startable_session_row(listed, def),
            Contents::CannotStart(reason) => session_that_cannot_start_row(folder, reason),
        },
    }
}

fn startable_session_row(listed: &ListedSession, def: &SessionDef) -> String {
    let toggle = toggle_form(&def.name, listed.running);
    let actions = if listed.running {
        format!("{toggle}{}", terminal_button(&def.name))
    } else {
        toggle
    };
    short_row(
        rail(listed.running),
        running_state(listed.running),
        &def.name,
        def.preset.name(),
        &format!(
            "<span class=\"info\">{}</span>",
            esc(&policy_text(&listed.settings))
        ),
        &format!("<span class=\"acts\">{actions}</span>"),
    )
}

fn session_that_cannot_start_row(folder: &Folder, reason: &str) -> String {
    short_row(
        " bad",
        CANNOT_START_STATE,
        &folder.name,
        "cannot start",
        &format!("<span class=\"info err\">{}</span>", esc(reason)),
        "",
    )
}

fn gone_session_row(listed: &ListedSession) -> String {
    short_row(
        rail(true),
        running_state(true),
        &listed.name,
        "folder gone",
        &format!("<span class=\"info\">{}</span>", folder_gone(&listed.name)),
        &format!(
            "<span class=\"acts\">{}{}</span>",
            toggle_form(&listed.name, true),
            terminal_button(&listed.name)
        ),
    )
}

fn short_row(rail: &str, state: &str, name: &str, kind: &str, info: &str, actions: &str) -> String {
    format!(
        "<div class=\"sess{rail}\"><div class=\"srow short\">{state}\
<span class=\"nm\"><a href=\"{href}\">{n}</a></span><span class=\"kind\">{kind}</span>{info}{actions}</div></div>",
        href = session_href(name),
        n = esc(name),
        kind = esc(kind),
    )
}

const CANNOT_START_STATE: &str = "<span class=\"st s-bad\">error</span>";

fn running_state(running: bool) -> &'static str {
    if running {
        "<span class=\"st s-done\">running</span>"
    } else {
        "<span class=\"st s-draft\">stopped</span>"
    }
}

fn rail(running: bool) -> &'static str {
    if running { " run" } else { "" }
}

fn folder_gone(name: &str) -> String {
    format!(
        "its folder sessions/{}/ is gone; it ends at Stop or when idle",
        esc(name)
    )
}

fn session_href(name: &str) -> String {
    format!("/sessions/{}", path_segment(name))
}

fn toggle_form(name: &str, running: bool) -> String {
    let (toggle, working) = toggle_label(running);
    format!(
        "<form method=\"post\" action=\"{href}/{toggle}\"><button data-working=\"{working}\">{toggle}</button></form>",
        href = session_href(name),
    )
}

fn terminal_button(name: &str) -> String {
    format!(
        "<a class=\"btn\" href=\"{}/terminal\" target=\"_blank\" rel=\"noopener\">Terminal ↗</a>",
        session_href(name)
    )
}

async fn session_page(State(app): State<App>, Path(name): Path<String>, uri: Uri) -> Response {
    match listed_session(&app.core, &name).await {
        Some(listed) => Html(page(
            &listed.name,
            Section::Sessions,
            &session_detail(&app.core, &listed, None),
        ))
        .into_response(),
        None => not_found(uri).await.into_response(),
    }
}

async fn listed_session(core: &Core, name: &str) -> Option<ListedSession> {
    core.sessions()
        .await
        .into_iter()
        .find(|listed| listed.name == name)
}

fn session_detail(core: &Core, listed: &ListedSession, typed: Option<SettingsFields>) -> String {
    let detail = match &listed.folder {
        None => gone_session_detail(core, listed),
        Some(folder) => match &folder.contents {
            Contents::Session(def) => {
                let fields = typed.unwrap_or_else(|| SettingsFields::saved(def, &listed.settings));
                startable_session_detail(core, listed, folder, def, &fields)
            }
            Contents::CannotStart(reason) => {
                session_that_cannot_start_detail(core, listed, folder, reason)
            }
        },
    };
    format!(
        "<div class=\"spage\"><a class=\"back\" href=\"/sessions\">← Sessions</a>{detail}</div>"
    )
}

fn startable_session_detail(
    core: &Core,
    listed: &ListedSession,
    folder: &Folder,
    def: &SessionDef,
    fields: &SettingsFields,
) -> String {
    let running = listed.running;
    format!(
        "<div class=\"shead{rail}\">{state}<b>{n}</b><span class=\"kind\">{kind}</span>\
<div class=\"l2\">{status} · {policy}</div>{attach}{folder_line}\
<div class=\"acts\">{toggle}</div></div>\
<h2 class=\"sec\">Settings</h2><div class=\"sformwrap\">{settings}</div>\
<div class=\"zone\"><div class=\"copy\"><a class=\"btn\" href=\"/new-session?copy={copy}\">copy</a></div>{delete}</div>",
        rail = rail(running),
        state = running_state(running),
        n = esc(&def.name),
        kind = def.preset.name(),
        status = if running { "running" } else { "stopped" },
        policy = esc(&policy_text(&listed.settings)),
        attach = attach_line(core, &def.name, running),
        folder_line = folder_line(folder),
        toggle = toggle_form(&def.name, running),
        settings = settings_form(&def.name, running, fields),
        copy = path_segment(&def.name),
        delete = delete_box(folder, running),
    )
}

fn session_that_cannot_start_detail(
    core: &Core,
    listed: &ListedSession,
    folder: &Folder,
    reason: &str,
) -> String {
    let running = listed.running;
    let stop = if running {
        toggle_form(&folder.name, true)
    } else {
        String::new()
    };
    format!(
        "<div class=\"shead bad\">{CANNOT_START_STATE}<b>{n}</b><span class=\"kind\">cannot start</span>\
<div class=\"l2 err\">{reason}</div>{attach}{folder_line}<div class=\"acts\">{stop}</div></div>\
<div class=\"zone\">{delete}</div>",
        n = esc(&folder.name),
        reason = esc(reason),
        attach = attach_line(core, &folder.name, running),
        folder_line = folder_line(folder),
        delete = delete_box(folder, running),
    )
}

fn gone_session_detail(core: &Core, listed: &ListedSession) -> String {
    format!(
        "<div class=\"shead{rail}\">{state}<b>{n}</b><span class=\"kind\">folder gone</span>\
<div class=\"l2\">running · {gone}</div>{attach}<div class=\"acts\">{stop}</div></div>",
        rail = rail(true),
        state = running_state(true),
        n = esc(&listed.name),
        gone = folder_gone(&listed.name),
        attach = attach_line(core, &listed.name, true),
        stop = toggle_form(&listed.name, true),
    )
}

fn attach_line(core: &Core, name: &str, running: bool) -> String {
    if !running {
        return String::new();
    }
    format!(
        "<div class=\"l2\"><code>tmux -L {socket} attach -t {n}</code>\
<a href=\"{href}/terminal\" target=\"_blank\" rel=\"noopener\">Terminal ↗</a></div>",
        socket = esc(core.tmux_socket()),
        n = esc(name),
        href = session_href(name),
    )
}

fn folder_line(folder: &Folder) -> String {
    format!(
        "<div class=\"l2\">files in sessions/{}/ · {}</div>",
        esc(&folder.name),
        groups_and_buttons(folder.groups, folder.buttons)
    )
}

fn groups_and_buttons(groups: usize, buttons: usize) -> String {
    match (groups, buttons) {
        (0, 0) => "no buttons".into(),
        (0, buttons) => counted(buttons, "button"),
        (groups, 0) => format!("{}, no buttons", counted(groups, "group")),
        (groups, buttons) => format!(
            "{}, {}",
            counted(groups, "group"),
            counted(buttons, "button")
        ),
    }
}

fn counted(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        count => format!("{count} {noun}s"),
    }
}

fn delete_box(folder: &Folder, running: bool) -> String {
    let question = delete_question(folder, running);
    format!(
        "<div class=\"danger\"><span>{shown}</span><button class=\"no\" hx-post=\"/sessions/{n}/delete\" hx-confirm=\"{shown}\" data-working=\"Deleting…\">delete</button></div>",
        n = esc(&path_segment(&folder.name)),
        shown = esc(&question),
    )
}

fn delete_question(folder: &Folder, running: bool) -> String {
    let stops = if running { "stops it and " } else { "" };
    let with_buttons = match folder.buttons {
        0 => String::new(),
        buttons => format!(" with its {}", counted(buttons, "button")),
    };
    format!(
        "Delete {n}? This {stops}removes sessions/{n}/{with_buttons}.",
        n = folder.name
    )
}

struct SettingsFields {
    start_command: String,
    setup_commands: String,
    run_policy: Policy,
    read_policy: Policy,
    idle_minutes: String,
    block_seconds: String,
    profile: String,
    block_seconds_refused: bool,
}

impl SettingsFields {
    fn saved(def: &SessionDef, settings: &SessionSettings) -> Self {
        SettingsFields {
            start_command: def.start_command.clone(),
            setup_commands: def.setup_commands.join("\n"),
            run_policy: settings.run_policy,
            read_policy: settings.read_policy,
            idle_minutes: (settings.idle_timeout_secs / 60).to_string(),
            block_seconds: def
                .block_timeout_secs
                .map(|secs| secs.to_string())
                .unwrap_or_default(),
            profile: settings.profile.clone().unwrap_or_default(),
            block_seconds_refused: false,
        }
    }

    fn typed_with_refused_block_seconds(form: &SettingsForm, def: &SessionDef) -> Self {
        SettingsFields {
            start_command: form
                .start_command
                .clone()
                .unwrap_or_else(|| def.start_command.clone()),
            setup_commands: form
                .setup_commands
                .clone()
                .unwrap_or_else(|| def.setup_commands.join("\n")),
            run_policy: parse_policy(&form.run_policy),
            read_policy: parse_policy(&form.read_policy),
            idle_minutes: form.idle_minutes.to_string(),
            block_seconds: form.block_seconds.clone().unwrap_or_default(),
            profile: form.profile.clone().unwrap_or_default(),
            block_seconds_refused: true,
        }
    }
}

fn settings_form(name: &str, running: bool, fields: &SettingsFields) -> String {
    format!(
        "<form method=\"post\" action=\"{href}/settings\" class=\"sform settings\">\
<div class=\"f w\"><label for=\"start_command\">start command</label>\
<input id=\"start_command\" name=\"start_command\" value=\"{start}\"></div>\
<div class=\"f w\"><label for=\"setup_commands\">setup commands, one per line</label>\
<textarea id=\"setup_commands\" name=\"setup_commands\" rows=\"{setup_rows}\">{setup}</textarea>{next_start_note}</div>\
<div class=\"f\"><label for=\"run_policy\">run</label><select id=\"run_policy\" name=\"run_policy\">{run}</select></div>\
<div class=\"f\"><label for=\"read_policy\">read</label><select id=\"read_policy\" name=\"read_policy\">{read}</select></div>\
<div class=\"f\"><label for=\"idle_minutes\">idle minutes</label>\
<input id=\"idle_minutes\" name=\"idle_minutes\" value=\"{idle}\" inputmode=\"numeric\"></div>\
<div class=\"f\"><label for=\"block_seconds\">block seconds</label>{block_seconds}</div>\
<div class=\"f\"><label for=\"profile\">profile</label><input id=\"profile\" name=\"profile\" value=\"{profile}\"></div>\
<div class=\"foot\"><button class=\"primary\" data-working=\"Saving…\">Save</button></div></form>",
        href = session_href(name),
        start = esc(&fields.start_command),
        setup = esc(&fields.setup_commands),
        setup_rows = fields.setup_commands.lines().count().max(1),
        next_start_note = if running {
            "<span class=\"fmsg\">start and setup apply on the next start</span>"
        } else {
            ""
        },
        run = policy_options(fields.run_policy),
        read = policy_options(fields.read_policy),
        idle = esc(&fields.idle_minutes),
        block_seconds = block_seconds_field(fields),
        profile = esc(&fields.profile),
    )
}

fn block_seconds_field(fields: &SettingsFields) -> String {
    let value = esc(&fields.block_seconds);
    if fields.block_seconds_refused {
        format!(
            "<input id=\"block_seconds\" name=\"block_seconds\" value=\"{value}\" placeholder=\"none\" \
class=\"invalid\" aria-invalid=\"true\" aria-describedby=\"block_seconds_refused\">\
<div class=\"fmsg err\" id=\"block_seconds_refused\">{BLOCK_SECONDS_RULE}</div>"
        )
    } else {
        format!(
            "<input id=\"block_seconds\" name=\"block_seconds\" value=\"{value}\" placeholder=\"none\">"
        )
    }
}

fn policy_options(current: Policy) -> String {
    [Policy::Ask, Policy::Auto]
        .iter()
        .map(|policy| {
            let label = format!("{policy:?}").to_lowercase();
            let selected = if *policy == current { " selected" } else { "" };
            format!("<option{selected}>{label}</option>")
        })
        .collect()
}

#[derive(Deserialize)]
struct CopyFrom {
    copy: Option<String>,
}

async fn new_session_page(
    State(app): State<App>,
    Query(copy_from): Query<CopyFrom>,
) -> Html<String> {
    let copied = copy_from.copy.and_then(|name| app.core.session(&name));
    let body = format!(
        "<a class=\"back\" href=\"/sessions\">← Sessions</a><div id=\"new\">{}</div>",
        new_session_form(copied.as_ref().map(|session| &session.def))
    );
    Html(page("New session", Section::Sessions, &body))
}

fn new_session_form(copied: Option<&SessionDef>) -> String {
    let preset = copied.map(|def| def.preset);
    let presets: String = Preset::ALL
        .iter()
        .map(|choice| {
            let selected = if Some(*choice) == preset {
                " selected"
            } else {
                ""
            };
            format!("<option{selected}>{}</option>", choice.name())
        })
        .collect();
    let (copy_line, autofocus) = match copied {
        Some(def) => (
            format!(
                "<div class=\"f w\"><span class=\"fmsg copy-of\">copy of <b>{}</b></span></div>",
                esc(&def.name)
            ),
            " autofocus",
        ),
        None => (String::new(), ""),
    };
    let setup_lines = copied
        .map(|def| def.setup_commands.as_slice())
        .unwrap_or_default();
    format!(
        "<form method=\"post\" action=\"/sessions\" class=\"nform\">{copy_line}\
<div class=\"f c2\"><label for=\"name\">name</label><input id=\"name\" name=\"name\" placeholder=\"name\" required{autofocus}></div>\
<div class=\"f c2\"><label for=\"preset\">type</label><select id=\"preset\" name=\"preset\">{presets}</select></div>\
<div class=\"f w\"><label for=\"start_command\">start command</label>\
<input id=\"start_command\" name=\"start_command\" placeholder=\"start command, e.g. kubectl exec -it pod -- iex\" value=\"{start}\"></div>\
<div class=\"f w\"><label for=\"setup_commands\">setup commands, one per line</label>\
<textarea id=\"setup_commands\" name=\"setup_commands\" placeholder=\"setup commands, one per line\" rows=\"{setup_rows}\">{setup}</textarea></div>\
<div class=\"foot\"><span class=\"fmsg\">Create writes sessions/&lt;name&gt;/ with type, start and setup. A new session asks to run and to read.</span>\
<button class=\"ok\" data-working=\"Creating…\">Create</button></div></form>",
        start = esc(copied
            .map(|def| def.start_command.as_str())
            .unwrap_or_default()),
        setup = esc(&setup_lines.join("\n")),
        setup_rows = setup_lines.len().max(2),
    )
}

#[derive(Deserialize)]
struct NewSessionForm {
    name: String,
    preset: String,
    start_command: Option<String>,
    setup_commands: Option<String>,
}

async fn create_session(State(app): State<App>, Form(form): Form<NewSessionForm>) -> Done {
    let preset = Preset::parse(&form.preset).ok_or_else(|| bad("unknown preset".into()))?;
    let setup = setup_lines(form.setup_commands.as_deref().unwrap_or_default());
    let session = Session::from_preset(
        &form.name,
        preset,
        form.start_command.as_deref().unwrap_or_default(),
        &setup,
    );
    let created = session_href(&session.def.name);
    app.core.create_session(session).map_err(bad)?;
    Ok(Redirect::to(&created))
}

async fn start_session(State(app): State<App>, Path(name): Path<String>) -> Done {
    let core = Arc::clone(&app.core);
    let started = name.clone();
    even_if_the_browser_leaves(async move { core.start_session(&started).await })
        .await
        .map_err(bad)?;
    Ok(Redirect::to(&session_href(&name)))
}

async fn stop_session(State(app): State<App>, Path(name): Path<String>) -> Done {
    app.core.stop_session(&name).await;
    let still_listed = listed_session(&app.core, &name).await.is_some();
    Ok(Redirect::to(&if still_listed {
        session_href(&name)
    } else {
        "/sessions".into()
    }))
}

async fn delete_session(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Answer {
    app.core.delete_session(&name).await.map_err(bad)?;
    Ok(navigate(&headers, "/sessions"))
}

#[derive(Deserialize)]
struct SettingsForm {
    start_command: Option<String>,
    setup_commands: Option<String>,
    run_policy: String,
    read_policy: String,
    idle_minutes: u64,
    block_seconds: Option<String>,
    profile: Option<String>,
}

async fn update_session(
    State(app): State<App>,
    Path(name): Path<String>,
    Form(form): Form<SettingsForm>,
) -> Answer {
    let Session { mut def, settings } = app
        .core
        .session(&name)
        .ok_or_else(|| bad("unknown session".into()))?;
    match form.block_seconds.as_deref().map(parse_block_seconds) {
        None => {}
        Some(Ok(block_timeout_secs)) => def.block_timeout_secs = block_timeout_secs,
        Some(Err(RefusedBlockSeconds)) => {
            return refused_block_seconds_page(&app.core, &name, &def, &form).await;
        }
    }
    if let Some(start_command) = form.start_command
        && start_command != def.start_command.replace('\n', "")
    {
        def.start_command = start_command;
    }
    if let Some(setup_commands) = &form.setup_commands {
        def.setup_commands = setup_lines(setup_commands);
    }
    let settings = SessionSettings {
        run_policy: parse_policy(&form.run_policy),
        read_policy: parse_policy(&form.read_policy),
        idle_timeout_secs: form.idle_minutes.max(1) * 60,
        profile: form.profile.filter(|p| !p.is_empty()),
        ..settings
    };
    app.core
        .save_session(Session { def, settings })
        .map_err(bad)?;
    Ok(Redirect::to(&session_href(&name)).into_response())
}

async fn refused_block_seconds_page(
    core: &Core,
    name: &str,
    def: &SessionDef,
    form: &SettingsForm,
) -> Answer {
    let listed = listed_session(core, name)
        .await
        .ok_or_else(|| bad("unknown session".into()))?;
    let typed = SettingsFields::typed_with_refused_block_seconds(form, def);
    Ok((
        StatusCode::UNPROCESSABLE_ENTITY,
        Html(page(
            name,
            Section::Sessions,
            &session_detail(core, &listed, Some(typed)),
        )),
    )
        .into_response())
}

struct RefusedBlockSeconds;

fn parse_block_seconds(text: &str) -> Result<Option<u64>, RefusedBlockSeconds> {
    match text.trim() {
        "" => Ok(None),
        seconds => whole_seconds_above_zero(seconds)
            .map(Some)
            .ok_or(RefusedBlockSeconds),
    }
}

fn parse_policy(text: &str) -> Policy {
    if text == "auto" {
        Policy::Auto
    } else {
        Policy::Ask
    }
}

// terminal

const SCREEN_READ: usize = 16 * 1024;
const PING_EVERY: Duration = Duration::from_secs(20);
const PAGE_SILENCE_LIMIT: Duration = Duration::from_secs(60);
const LARGEST_SIDE: u16 = 1000;
const MOST_LINES_PER_SCROLL: i64 = 200;

#[derive(Deserialize)]
struct OpenedFor {
    block: Option<String>,
    back: Option<String>,
}

impl OpenedFor {
    fn block_in(&self, core: &Core, session: &str) -> Option<(Block, String)> {
        let block = core
            .block(self.block.as_deref()?)
            .filter(|block| block.session == session)?;
        let back = self
            .back
            .clone()
            .filter(|back| is_a_local_path(back))
            .unwrap_or_else(|| block_page(&block));
        Some((block, back))
    }
}

fn block_page(block: &Block) -> String {
    match (&block.home, &block.group, &block.name) {
        (Home::Button, Some(group), Some(name)) => buttons::path(&block.session, group, name),
        _ => format!("/b/{}", block.id),
    }
}

async fn terminal_page(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(opened_for): Query<OpenedFor>,
) -> Result<Html<String>, Fail> {
    let running = app.core.is_running(&name).await;
    if !running && app.core.session(&name).is_none() {
        return Err((StatusCode::NOT_FOUND, "no such session".into()));
    }
    let opened_for = opened_for
        .block_in(&app.core, &name)
        .map(|(block, back)| (block.id, back));
    Ok(Html(terminal_view::page(&name, running, opened_for)))
}

async fn ended_popup(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(opened_for): Query<OpenedFor>,
) -> Response {
    match opened_for.block_in(&app.core, &name) {
        Some((block, back)) if matches!(block.state, BlockState::Finished | BlockState::Failed) => {
            Html(terminal_view::ended_popup(&block, &back)).into_response()
        }
        _ => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn interrupt_in_the_terminal(State(app): State<App>, Path(name): Path<String>) -> Answer {
    app.core
        .interrupt_the_block_running_in(&name)
        .await
        .map_err(bad)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct SizeFrame {
    cols: u16,
    rows: u16,
}

impl From<SizeFrame> for TerminalSize {
    fn from(frame: SizeFrame) -> Self {
        TerminalSize {
            cols: frame.cols.clamp(1, LARGEST_SIDE),
            rows: frame.rows.clamp(1, LARGEST_SIDE),
        }
    }
}

#[derive(Deserialize)]
struct PageFrame {
    resize: Option<SizeFrame>,
    scroll: Option<i64>,
    #[serde(default)]
    typed: bool,
    clipboard: Option<ClipboardFrame>,
    question: Option<AnswerFrame>,
}

impl PageFrame {
    fn lines_to_scroll(&self) -> Option<i64> {
        self.scroll
            .map(|lines| lines.clamp(-MOST_LINES_PER_SCROLL, MOST_LINES_PER_SCROLL))
            .filter(|lines| *lines != 0)
    }
}

#[derive(Deserialize)]
struct AnswerFrame {
    id: u64,
    answer: Option<String>,
    pick: Option<String>,
    passphrase: Option<Passphrase>,
}

impl AnswerFrame {
    fn reply(self) -> Option<(u64, PageReply)> {
        if let Some(passphrase) = self.passphrase {
            return Some((self.id, PageReply::Passphrase(passphrase)));
        }
        let reply = match (self.answer.as_deref(), self.pick) {
            (_, Some(pick)) => PageReply::Picked(pick),
            (Some("yes"), None) => PageReply::Yes,
            (Some("no"), None) => PageReply::No,
            (Some("dismissed"), None) => PageReply::Dismissed,
            (Some("passkey-failed"), None) => PageReply::PasskeyFailed,
            _ => return None,
        };
        Some((self.id, reply))
    }
}

fn question_frame(id: u64, question: &Question) -> Value {
    match &question.asks {
        Asks::YesOrNo { passkey, labels } => {
            json!({ "id": id, "text": question.text, "passkey": passkey, "labels": labels })
        }
        Asks::Pick(choices) => json!({ "id": id, "text": question.text, "choices": choices }),
        Asks::Passphrase { prompt, error } => {
            json!({ "id": id, "asks": "passphrase", "text": question.text, "prompt": prompt, "error": error })
        }
        Asks::Notice { ok } => {
            json!({ "id": id, "text": question.text, "labels": { "ok": ok } })
        }
    }
}

#[derive(Deserialize)]
struct ClipboardFrame {
    id: u64,
    #[serde(default)]
    ok: bool,
    text: Option<String>,
    error: Option<String>,
}

impl ClipboardFrame {
    fn answer(self) -> ClipboardAnswer {
        match (self.text, self.error) {
            (Some(text), _) => ClipboardAnswer::Text(text),
            (None, Some(error)) if error == "denied" => ClipboardAnswer::Denied,
            (None, Some(error)) if error == "dismissed" => ClipboardAnswer::Dismissed,
            (None, Some(error)) if error == "replaced" => ClipboardAnswer::Replaced,
            (None, Some(error)) => ClipboardAnswer::Refused(error),
            (None, None) if self.ok => ClipboardAnswer::Written,
            (None, None) => ClipboardAnswer::Refused("the page gave no answer".into()),
        }
    }
}

#[derive(Default)]
struct PageAsks {
    waiting: HashMap<u64, tokio::sync::oneshot::Sender<ClipboardAnswer>>,
}

impl PageAsks {
    fn frame_for(&mut self, request: PageRequest) -> Message {
        let clipboard = match request {
            PageRequest::Write { id, text, answer } => {
                self.waiting.insert(id, answer);
                json!({ "id": id, "write": text })
            }
            PageRequest::Read { id, answer } => {
                self.waiting.insert(id, answer);
                json!({ "id": id, "read": true })
            }
            PageRequest::Cancel { id } => {
                self.waiting.remove(&id);
                json!({ "id": id, "cancel": true })
            }
            PageRequest::Ask { id, question } => {
                return state_frame(json!({ "question": question_frame(id, &question) }));
            }
            PageRequest::Withdraw { id } => {
                return state_frame(json!({ "question": { "id": id, "withdrawn": true } }));
            }
        };
        state_frame(json!({ "clipboard": clipboard }))
    }

    fn answered(&mut self, frame: ClipboardFrame) {
        if let Some(waiting) = self.waiting.remove(&frame.id) {
            let _ = waiting.send(frame.answer());
        }
    }
}

async fn terminal_socket(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(size): Query<SizeFrame>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Answer {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    if origin != Some(app.core.origin()) {
        return Err((
            StatusCode::FORBIDDEN,
            "the terminal answers pages of this origin only".into(),
        ));
    }
    let running = app.core.is_running(&name).await;
    if !running && app.core.session(&name).is_none() {
        return Err((StatusCode::NOT_FOUND, "no such session".into()));
    }
    if !running {
        return Err((
            StatusCode::CONFLICT,
            format!("session {name} is not running"),
        ));
    }
    let core = Arc::clone(&app.core);
    Ok(upgrade
        .on_upgrade(move |socket| pump_terminal(core, name, size.into(), socket))
        .into_response())
}

async fn pump_terminal(core: Arc<Core>, session: String, size: TerminalSize, socket: WebSocket) {
    let (mut to_page, mut from_page) = socket.split();
    let (pty, client) = match core.attach_terminal(&session, size).await {
        Ok(attached) => attached,
        Err(_) => {
            if !core.is_running(&session).await {
                send_within_deadline(&mut to_page, state_frame(json!({ "session": "stopped" })))
                    .await;
            }
            return;
        }
    };
    let (mut screen, mut keyboard) = pty.into_split();
    let mut changes = core.subscribe();
    let mut running_block = core.running_block_in(&session);
    let running_id = |block: &Option<Block>| block.as_ref().map(|block| block.id.clone());
    let mut bytes = vec![0u8; SCREEN_READ];
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last_heard = tokio::time::Instant::now();
    let mut page = core.open_terminal_page(&session);
    let mut asks = PageAsks::default();
    send_within_deadline(&mut to_page, running_frame(running_block.as_ref())).await;
    loop {
        tokio::select! {
            read = screen.read(&mut bytes) => {
                let Ok(count @ 1..) = read else {
                    if !core.is_running(&session).await {
                        send_within_deadline(&mut to_page, state_frame(json!({ "session": "stopped" }))).await;
                    }
                    break;
                };
                if !send_within_deadline(&mut to_page, Message::Binary(bytes[..count].to_vec().into())).await {
                    break;
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > PAGE_SILENCE_LIMIT
                    || !send_within_deadline(&mut to_page, Message::Ping(Default::default())).await
                {
                    break;
                }
            }
            frame = from_page.next() => {
                let Some(Ok(frame)) = frame else { break };
                last_heard = tokio::time::Instant::now();
                match frame {
                    Message::Binary(typed) => {
                        let written = if core.page_typed_just_now(page.id) {
                            core.on_the_newest_line_of(&session, keyboard.write_all(&typed)).await
                        } else {
                            keyboard.write_all(&typed).await
                        };
                        if written.is_err() {
                            break;
                        }
                        core.terminal_page_sent_keys(page.id, &typed);
                    }
                    Message::Text(text) => {
                        let Ok(frame) = serde_json::from_str::<PageFrame>(&text) else { continue };
                        if let Some(lines) = frame.lines_to_scroll() {
                            core.scroll_terminal(&session, lines).await;
                        }
                        if let Some(size) = frame.resize {
                            let resized = core
                                .on_the_newest_line_of(&session, async { keyboard.resize(pty_size(size.into())) })
                                .await;
                            if resized.is_ok() {
                                core.terminal_page_sized_its_session(page.id);
                            }
                        }
                        if frame.typed {
                            core.terminal_page_typed(page.id);
                        }
                        if let Some(answer) = frame.clipboard {
                            asks.answered(answer);
                        }
                        if let Some((id, reply)) = frame.question.and_then(AnswerFrame::reply) {
                            core.answer_question(&session, id, reply);
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            Some(request) = page.requests.recv() => {
                if !send_within_deadline(&mut to_page, asks.frame_for(request)).await {
                    break;
                }
            }
            change = changes.recv() => {
                let affects_sessions = matches!(change, Ok(Change::Sessions) | Err(RecvError::Lagged(_)));
                let affects_blocks = matches!(change, Ok(Change::Block { .. }) | Err(RecvError::Lagged(_)));
                if matches!(change, Err(RecvError::Closed)) {
                    break;
                }
                if let Ok(Change::Block { id, .. }) = &change
                    && core.block(id).is_some_and(|block| block.session == session && block.state.has_ended())
                    && !send_within_deadline(&mut to_page, state_frame(json!({ "ended": id }))).await
                {
                    break;
                }
                if affects_sessions && !core.is_running(&session).await {
                    send_within_deadline(&mut to_page, state_frame(json!({ "session": "stopped" }))).await;
                    break;
                }
                let now_running = core.running_block_in(&session);
                if affects_blocks && running_id(&now_running) != running_id(&running_block) {
                    running_block = now_running;
                    if !send_within_deadline(&mut to_page, running_frame(running_block.as_ref())).await {
                        break;
                    }
                }
            }
        }
    }
    core.close_terminal_page(page.id);
    core.detach_terminal(&session, client, (screen, keyboard))
        .await;
}

fn running_frame(block: Option<&Block>) -> Message {
    state_frame(json!({
        "running_block": block.map(|block| &block.id),
        "running_line": block.map(terminal_view::running_line),
    }))
}

fn state_frame(state: Value) -> Message {
    Message::Text(state.to_string().into())
}

async fn send_within_deadline(
    to_page: &mut SplitSink<WebSocket, Message>,
    message: Message,
) -> bool {
    matches!(
        tokio::time::timeout(PAGE_SILENCE_LIMIT, to_page.send(message)).await,
        Ok(Ok(()))
    )
}

// profiles

async fn profiles_page(State(app): State<App>) -> Html<String> {
    let sections: String = app
        .core
        .variables()
        .profiles
        .iter()
        .map(|(profile, set)| {
            let rows: String = set
                .iter()
                .map(|(name, v)| {
                    format!(
                        "<tr><td>{n}</td><td{class}>{value}</td><td><form method=\"post\" action=\"/profiles/{p}/var/delete\">\
<input type=\"hidden\" name=\"name\" value=\"{n}\"><button class=\"no\">remove</button></form></td></tr>",
                        n = esc(name),
                        p = esc(profile),
                        class = if v.secret { " class=\"secret\"" } else { "" },
                        value = if v.secret { "secret".to_string() } else { esc(&v.value) }
                    )
                })
                .collect();
            format!(
                "<h2 class=\"sec name\">{p} <span class=\"n\">{count}</span></h2><div><table class=\"vars\">{rows}</table>\
<form method=\"post\" action=\"/profiles/{p}/var\" class=\"vform\"><input name=\"name\" placeholder=\"name\" required>\
<input name=\"value\" placeholder=\"value\"><label class=\"chk\"><input type=\"checkbox\" name=\"secret\" value=\"1\"> secret</label>\
<button data-working=\"Saving…\">Set</button></form></div>",
                p = esc(profile),
                count = counted(set.len(), "variable")
            )
        })
        .collect();
    Html(page(
        "Profiles",
        Section::Profiles,
        &format!(
            "{sections}<h2 class=\"sec\">New profile</h2><form method=\"post\" action=\"/profiles\" class=\"vform\">\
<input name=\"name\" placeholder=\"prod\" required><button class=\"ok\" data-working=\"Creating…\">Create</button></form>"
        ),
    ))
}

async fn create_profile(State(app): State<App>, Form(form): Form<NameForm>) -> Done {
    app.core.create_profile(&form.name).map_err(bad)?;
    Ok(Redirect::to("/profiles"))
}

async fn set_profile_var(
    State(app): State<App>,
    Path(name): Path<String>,
    Form(form): Form<VarForm>,
) -> Done {
    app.core
        .set_variable(
            VariableScope::Profile(name),
            &form.name,
            &form.value.unwrap_or_default(),
            form.secret.is_some(),
        )
        .map_err(bad)?;
    Ok(Redirect::to("/profiles"))
}

async fn delete_profile_var(
    State(app): State<App>,
    Path(name): Path<String>,
    Form(form): Form<VarForm>,
) -> Done {
    app.core
        .delete_variable(VariableScope::Profile(name), &form.name)
        .map_err(bad)?;
    Ok(Redirect::to("/profiles"))
}

// login

async fn login_page() -> Html<String> {
    Html(sign_in_page(
        "Sign in",
        "<div class=\"signin\"><h2 class=\"sec\">Sign in</h2><div class=\"row\"><button id=\"go\" class=\"primary\">Sign in with passkey</button></div>\
<span id=\"msg\" class=\"err mono\"></span><p class=\"policy\">First time? <a href=\"/enroll\">Enroll a passkey</a> \
with a code from <code>ai-dev enroll</code>.</p></div>",
    ))
}

async fn enroll_page() -> Html<String> {
    Html(sign_in_page(
        "Enroll",
        "<div class=\"signin\"><h2 class=\"sec\">Enroll a passkey</h2><div class=\"row\"><input id=\"code\" placeholder=\"code from ai-dev enroll\">\
<button id=\"go\" class=\"primary\">Enroll</button></div><p id=\"msg\" class=\"err mono\"></p></div>",
    ))
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> impl IntoResponse {
    app.auth.close_session(&headers);
    Redirect::to("/login")
}

#[derive(Deserialize)]
struct CodeBody {
    code: Option<String>,
}

#[derive(Deserialize)]
struct FinishBody<T> {
    challenge_id: String,
    credential: T,
}

async fn register_start(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<CodeBody>,
) -> Result<Json<Value>, Fail> {
    let (challenge_id, options) = app
        .auth
        .start_register(
            &headers,
            &body.code.unwrap_or_default(),
            &app.core.passkeys(),
        )
        .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
    Ok(Json(
        json!({ "challenge_id": challenge_id, "options": options }),
    ))
}

async fn register_finish(
    State(app): State<App>,
    Json(body): Json<FinishBody<RegisterPublicKeyCredential>>,
) -> Result<Response, Fail> {
    let (passkey, cookie) = app
        .auth
        .finish_register(&body.challenge_id, &body.credential)
        .map_err(bad)?;
    app.core.add_passkey(passkey).map_err(bad)?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

async fn login_start(State(app): State<App>) -> Result<Json<Value>, Fail> {
    let (challenge_id, options) = app
        .auth
        .start_login(&app.core.passkeys())
        .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
    Ok(Json(
        json!({ "challenge_id": challenge_id, "options": options }),
    ))
}

async fn login_finish(
    State(app): State<App>,
    Json(body): Json<FinishBody<PublicKeyCredential>>,
) -> Result<Response, Fail> {
    let (result, cookie) = app
        .auth
        .finish_login(&body.challenge_id, &body.credential)
        .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
    app.core.update_passkey_counter(&result).map_err(bad)?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

async fn start_the_passkey_check(
    State(app): State<App>,
    Path((session, id)): Path<(String, u64)>,
) -> Result<Json<Value>, Fail> {
    if !app.core.question_waits_for_the_passkey(&session, id) {
        return Err((
            StatusCode::NOT_FOUND,
            "no question waits for this passkey check".into(),
        ));
    }
    let (challenge_id, options) = app
        .auth
        .start_answer_check(id, &app.core.passkeys())
        .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
    Ok(Json(
        json!({ "challenge_id": challenge_id, "options": options }),
    ))
}

async fn finish_the_passkey_check(
    State(app): State<App>,
    Path((session, id)): Path<(String, u64)>,
    Json(body): Json<FinishBody<PublicKeyCredential>>,
) -> Result<Json<Value>, Fail> {
    let checked = app
        .auth
        .finish_answer_check(id, &body.challenge_id, &body.credential);
    match checked {
        Ok(result) => {
            app.core.update_passkey_counter(&result).map_err(bad)?;
            app.core.answer_yes_after_the_passkey_check(&session, id);
            Ok(Json(json!({ "ok": true })))
        }
        Err(error) => {
            app.core
                .answer_question(&session, id, PageReply::PasskeyFailed);
            Err((StatusCode::UNAUTHORIZED, error))
        }
    }
}

async fn finder_rows(State(app): State<App>) -> Json<Value> {
    let blocks = app
        .core
        .one_off_blocks_oldest_first()
        .into_iter()
        .rev()
        .filter(|block| !block.state.is_dropped())
        .filter_map(|block| {
            let name = block.name?;
            Some(json!({
                "name": name,
                "session": block.session,
                "kind": "block",
                "href": format!("/b/{}", block.id),
            }))
        });
    let buttons = crate::buttons::list(&app.core)
        .unwrap_or_default()
        .into_iter()
        .filter(|button| button.error.is_none())
        .map(|button| {
            json!({
                "href": format!("/buttons#{}", buttons::element_id(&button.session, &button.group, &button.name)),
                "name": button.name,
                "session": button.session,
                "kind": "button",
            })
        });
    Json(Value::Array(blocks.chain(buttons).collect()))
}

async fn buttons_page(State(app): State<App>) -> Result<Html<String>, Fail> {
    Ok(Html(page(
        "Buttons",
        Section::Buttons,
        &crate::buttons::render(&app.core).map_err(bad)?,
    )))
}

async fn not_found(uri: Uri) -> (StatusCode, Html<String>) {
    let body = format!(
        r#"<p class="err mono">There is no page at <code>{}</code>.</p><a class="back" href="/buttons">← Buttons</a>"#,
        esc(uri.path())
    );
    (
        StatusCode::NOT_FOUND,
        Html(page("Not found", Section::NotInMenu, &body)),
    )
}

async fn button_page(State(app): State<App>, Path(path): Path<ButtonPath>) -> Response {
    let core = &app.core;
    let unknown = matches!(
        buttons::find(core, &path.session, &path.group, &path.name),
        Err(reason) if reason == buttons::UNKNOWN_BUTTON
    );
    if unknown && path.run(core).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Html(page("Buttons", Section::Buttons, &buttons::unknown_page())),
        )
            .into_response();
    }
    let card = path.card_alone(core, View::Page, false, None);
    Html(page(
        &path.name,
        Section::Buttons,
        &buttons::render_page(core, &path.session, &card).await,
    ))
    .into_response()
}

#[derive(Deserialize)]
struct ButtonPath {
    session: String,
    #[serde(default)]
    group: String,
    name: String,
}

impl ButtonPath {
    async fn card(
        &self,
        core: &Core,
        view: View,
        stopped: bool,
        error: Option<&str>,
    ) -> Result<Html<String>, Fail> {
        let mut html = self.card_alone(core, view, stopped, error);
        if view == View::Page {
            html.push_str(&buttons::session_line_update(core, &self.session).await);
        }
        Ok(Html(html))
    }

    fn card_alone(&self, core: &Core, view: View, stopped: bool, error: Option<&str>) -> String {
        let button = match buttons::find(core, &self.session, &self.group, &self.name) {
            Ok(button) => button,
            Err(reason) => {
                let Some(run) = self.run(core) else {
                    return buttons::gone(&self.session, &self.group, &self.name, &reason, view);
                };
                buttons::Button {
                    session: self.session.clone(),
                    group: self.group.clone(),
                    name: self.name.clone(),
                    script: run.code,
                    description: String::new(),
                    error: Some(reason),
                }
            }
        };
        buttons::card(core, &button, view, stopped, error)
    }

    fn url(&self, view: View) -> String {
        match view {
            View::List => "/buttons".into(),
            View::Page => buttons::path(&self.session, &self.group, &self.name),
        }
    }

    fn run(&self, core: &Core) -> Option<Block> {
        core.button_run(&self.session, &self.group, &self.name)
    }

    fn require_running(&self, core: &Core, id: &str) -> Result<(), Fail> {
        if self
            .run(core)
            .is_some_and(|run| run.id == id && run.state == BlockState::Running)
        {
            Ok(())
        } else {
            Err(bad("button is not running".into()))
        }
    }
}

async fn run_button(
    State(app): State<App>,
    Path(path): Path<ButtonPath>,
    headers: HeaderMap,
    form: Bytes,
) -> Answer {
    let view = View::named_in(&form);
    let result = app
        .core
        .run_button(
            &path.session,
            &path.group,
            &path.name,
            Starts::WhenATerminalPageIsSized,
        )
        .await;
    if let Ok(Some(id)) = &result {
        return Ok(navigate(
            &headers,
            &terminal_link(&path.session, id, &path.url(view)),
        ));
    }
    if !from_htmx(&headers) {
        return Ok(Redirect::to(&path.url(view)).into_response());
    }
    let card = path
        .card(
            &app.core,
            view,
            matches!(result, Ok(None)),
            result.err().as_deref(),
        )
        .await?;
    Ok(card.into_response())
}

async fn start_button(
    State(app): State<App>,
    Path(path): Path<ButtonPath>,
    headers: HeaderMap,
    form: Bytes,
) -> Answer {
    let view = View::named_in(&form);
    let result = app
        .core
        .start_and_run_button(
            &path.session,
            &path.group,
            &path.name,
            Starts::WhenATerminalPageIsSized,
        )
        .await;
    if let Ok(Some(id)) = &result {
        return Ok(navigate(
            &headers,
            &terminal_link(&path.session, id, &path.url(view)),
        ));
    }
    let card = path
        .card(&app.core, view, true, result.err().as_deref())
        .await?;
    Ok(card.into_response())
}

async fn cancel_button(
    State(app): State<App>,
    Path(path): Path<ButtonPath>,
    form: Bytes,
) -> Result<Html<String>, Fail> {
    if let Some(run) = path.run(&app.core).filter(|b| b.session_stopped) {
        app.core.cancel_start(&run.id).map_err(bad)?;
    }
    path.card(&app.core, View::named_in(&form), false, None)
        .await
}

#[derive(Deserialize)]
struct ButtonPoll {
    id: String,
    state: BlockState,
}

async fn button_status(
    State(app): State<App>,
    Path(path): Path<ButtonPath>,
    Query(poll): Query<ButtonPoll>,
    RawQuery(query): RawQuery,
) -> Answer {
    let view = View::named_in(query.unwrap_or_default().as_bytes());
    if let Some(run) = path.run(&app.core)
        && run.id == poll.id
        && matches!(run.state, BlockState::Queued | BlockState::Running)
        && run.state == poll.state
    {
        return Ok(match view {
            View::List => StatusCode::NO_CONTENT.into_response(),
            View::Page => Html(esc(run.output.as_deref().unwrap_or_default())).into_response(),
        });
    }
    let card = path.card(&app.core, view, false, None).await?;
    Ok((
        [
            ("HX-Retarget", "closest article"),
            ("HX-Reswap", "outerHTML"),
        ],
        card,
    )
        .into_response())
}

#[derive(Deserialize)]
struct ButtonRunPath {
    session: String,
    #[serde(default)]
    group: String,
    name: String,
    id: String,
}

impl ButtonRunPath {
    fn split(self) -> (ButtonPath, String) {
        let button = ButtonPath {
            session: self.session,
            group: self.group,
            name: self.name,
        };
        (button, self.id)
    }
}

async fn button_interrupt(
    State(app): State<App>,
    Path(run): Path<ButtonRunPath>,
) -> Result<Html<String>, Fail> {
    let (path, id) = run.split();
    path.require_running(&app.core, &id)?;
    app.core.interrupt_block(&id).await.map_err(bad)?;
    path.card(&app.core, View::Page, false, None).await
}

fn path_segment(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}
