use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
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

use crate::auth::{Auth, PASSKEY_SCRIPT};
use crate::core::{Change, Core, VariableScope, page_of, the_next_newer_one_off};
use crate::html::{HTMX, HTMX_SSE, PAGE_SCRIPT, esc, page, sign_in_page};
use crate::model::*;
use crate::notebook_view::{
    self, Part, attach_line, policy_text, preset_name, session_heading, toggle_label,
};
use crate::one_off_view;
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
        .route("/notebooks", post(create_notebook))
        .route("/n/{name}", get(notebook_page))
        .route("/n/{name}/events", get(notebook_events))
        .route("/n/{name}/block", post(add_block))
        .route("/n/{name}/profile", post(set_profile))
        .route("/n/{name}/var", post(set_notebook_var))
        .route("/n/{name}/var/delete", post(delete_notebook_var))
        .route("/n/{name}/tokens/{id}/revoke", post(revoke_token))
        .route("/n/{name}/sessions", post(use_session))
        .route(
            "/n/{name}/sessions/{session}/start",
            post(start_notebook_session),
        )
        .route(
            "/n/{name}/sessions/{session}/stop",
            post(stop_notebook_session),
        )
        .route("/buttons", get(buttons_page))
        .route("/buttons/{session}/{name}/run", post(run_button))
        .route("/one-off", get(one_off_page))
        .route("/one-off/events", get(one_off_events))
        .route("/one-off/block", post(add_one_off_block))
        .route("/one-off/profile", post(set_one_off_profile))
        .route(
            "/one-off/sessions/{session}/start",
            post(start_one_off_session),
        )
        .route(
            "/one-off/sessions/{session}/stop",
            post(stop_one_off_session),
        )
        .route("/b/{id}/run", post(run_block))
        .route("/b/{id}/run-and-release", post(run_and_release_block))
        .route("/b/{id}/hold-read", post(hold_read))
        .route("/b/{id}/rerun", post(rerun_block))
        .route("/b/{id}/input", post(send_hidden_input))
        .route("/b/{id}/interrupt", post(interrupt_block))
        .route("/b/{id}/start-and-run", post(start_and_run_block))
        .route("/b/{id}/cancel-start", post(cancel_start))
        .route("/b/{id}/reject", post(reject_block))
        .route("/b/{id}/delete", post(delete_block))
        .route("/b/{id}/release", post(release_block))
        .route("/b/{id}/hide", post(hide_block))
        .route("/joins/{id}/approve", post(approve_join))
        .route("/joins/{id}/deny", post(deny_join))
        .route("/sessions", get(sessions_page).post(create_session))
        .route("/sessions/{name}/start", post(start_session))
        .route("/sessions/{name}/stop", post(stop_session))
        .route("/sessions/{name}/delete", post(delete_session))
        .route("/sessions/{name}/settings", post(update_session))
        .route("/sessions/{name}/terminal", get(terminal_page))
        .route("/sessions/{name}/terminal/socket", get(terminal_socket))
        .route("/proposals/{id}/start", post(start_proposal))
        .route("/proposals/{id}/reject", post(reject_proposal))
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
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn_with_state(app.clone(), require_login))
        .with_state(app)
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
    if request.method() == axum::http::Method::GET {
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

async fn answer(app: &App, headers: &HeaderMap, notebook: &str, part: Part) -> Response {
    answer_on(app, headers, &Home::Notebook(notebook.to_string()), part).await
}

async fn answer_on(app: &App, headers: &HeaderMap, home: &Home, part: Part) -> Response {
    if !from_htmx(headers) {
        let anchor = match &part {
            Part::Block(id) => format!("#b-{id}"),
            _ => String::new(),
        };
        return Redirect::to(&format!("{}{anchor}", page_of(home))).into_response();
    }
    let html = match home {
        Home::Notebook(notebook) => notebook_view::render(&app.core, notebook, part).await,
        Home::Button => return Redirect::to("/buttons").into_response(),
        Home::OneOff => one_off_view::render(&app.core, part).await,
    };
    Html(html).into_response()
}

async fn even_if_the_browser_leaves<T: Send + 'static>(
    work: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    tokio::spawn(work)
        .await
        .map_err(|error| error.to_string())?
}

// notebooks

async fn home(State(app): State<App>) -> Html<String> {
    let rows: String = app
        .core
        .notebooks()
        .iter()
        .map(|n| {
            format!(
                "<div class=\"session\"><a href=\"/n/{0}\"><b>{0}</b></a></div>",
                esc(&n.name)
            )
        })
        .collect();
    Html(page(
        "Notebooks",
        &format!(
            "<div class=\"panel\"><h2>Notebooks</h2>{rows}\
<form method=\"post\" action=\"/notebooks\" class=\"row\"><input name=\"name\" placeholder=\"new notebook\" required>\
<button data-working=\"Creating…\">Create</button></form></div>"
        ),
    ))
}

#[derive(Deserialize)]
struct NameForm {
    name: String,
}

async fn create_notebook(State(app): State<App>, Form(form): Form<NameForm>) -> Done {
    app.core.create_notebook(&form.name).map_err(bad)?;
    Ok(Redirect::to(&format!("/n/{}", form.name)))
}

async fn notebook_page(
    State(app): State<App>,
    Path(name): Path<String>,
) -> Result<Html<String>, Fail> {
    existing_notebook(&app, &name)?;
    app.core.load_notebook_file_if_changed(&name);
    Ok(Html(crate::html::notebook_page(
        &name,
        &notebook_view::subtitle(&app.core, &name),
        &notebook_view::layout(&app.core, &name).await,
    )))
}

fn existing_notebook(app: &App, name: &str) -> Result<Notebook, Fail> {
    app.core
        .notebook(name)
        .ok_or((StatusCode::NOT_FOUND, "no such notebook".into()))
}

#[derive(Deserialize)]
struct RenderedAt {
    #[serde(default)]
    since: u64,
}

async fn notebook_events(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(rendered): Query<RenderedAt>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, Fail> {
    existing_notebook(&app, &name)?;
    let core = Arc::clone(&app.core);
    let changes = BroadcastStream::new(core.subscribe());
    let missed_before_listening = if core.changes_so_far() > rendered.since {
        render_events(&core, &name, every_part(&core, &name)).await
    } else {
        Vec::new()
    };
    let events = changes
        .then(move |change| {
            let core = Arc::clone(&core);
            let name = name.clone();
            async move { events_for(&core, &name, change).await }
        })
        .flat_map(stream::iter);
    Ok(
        Sse::new(stream::iter(missed_before_listening).chain(events))
            .keep_alive(KeepAlive::default()),
    )
}

async fn events_for(
    core: &Core,
    notebook: &str,
    change: Result<Change, BroadcastStreamRecvError>,
) -> Vec<Result<Event, Infallible>> {
    let parts = match change {
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            return vec![Ok(Event::default().event("stale").data("missed changes"))];
        }
        Ok(Change::NotebookLoaded { notebook: n }) if n == notebook => {
            return vec![Ok(Event::default().event("stale").data("loaded from disk"))];
        }
        Ok(Change::BlockAdded { home, id }) if home.is_notebook(notebook) => {
            vec![("block-added".to_string(), Part::Block(id))]
        }
        Ok(Change::Block { home, id }) if home.is_notebook(notebook) => {
            vec![(format!("b-{id}"), Part::Block(id))]
        }
        Ok(Change::Sessions) => vec![
            ("sessions".to_string(), Part::Sessions),
            ("composer".to_string(), Part::Composer),
            ("agents".to_string(), Part::Agents),
        ],
        Ok(Change::Proposals) => vec![("proposals".to_string(), Part::Proposals)],
        Ok(Change::Agents { notebook: n }) if n == notebook => {
            vec![("agents".to_string(), Part::Agents)]
        }
        Ok(Change::Variables) => vec![
            ("variables".to_string(), Part::Variables),
            ("agents".to_string(), Part::Agents),
        ],
        Ok(_) => vec![],
    };
    render_events(core, notebook, parts).await
}

fn every_part(core: &Core, notebook: &str) -> Vec<(String, Part)> {
    let mut parts = vec![
        ("sessions".to_string(), Part::Sessions),
        ("variables".to_string(), Part::Variables),
        ("agents".to_string(), Part::Agents),
        ("proposals".to_string(), Part::Proposals),
        ("composer".to_string(), Part::Composer),
    ];
    for block in core.blocks(notebook) {
        parts.push(("block-added".to_string(), Part::Block(block.id.clone())));
        parts.push((format!("b-{}", block.id), Part::Block(block.id)));
    }
    parts
}

async fn render_events(
    core: &Core,
    notebook: &str,
    parts: Vec<(String, Part)>,
) -> Vec<Result<Event, Infallible>> {
    let mut events = Vec::new();
    for (name, part) in parts {
        let html = notebook_view::render(core, notebook, part).await;
        events.push(Ok(Event::default().event(name).data(html)));
    }
    events
}

#[derive(Deserialize)]
struct AddBlockForm {
    session: String,
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
}

async fn add_block(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<AddBlockForm>,
) -> Answer {
    if form.code.trim().is_empty() {
        return Err(bad("type the code to run first".into()));
    }
    let block = app
        .core
        .add_my_block(
            &name,
            &form.session,
            &form.code,
            &form.name,
            &form.description,
        )
        .map_err(bad)?;
    app.core.approve_run(&block.id, None, None).map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Composer).await)
}

#[derive(Deserialize)]
struct ProfileForm {
    profile: String,
}

async fn set_profile(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ProfileForm>,
) -> Answer {
    app.core
        .set_notebook_profile(&name, Some(form.profile))
        .map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Variables).await)
}

#[derive(Deserialize)]
struct VarForm {
    name: String,
    value: Option<String>,
    secret: Option<String>,
}

async fn set_notebook_var(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<VarForm>,
) -> Answer {
    app.core
        .set_variable(
            VariableScope::Notebook(name.clone()),
            &form.name,
            &form.value.unwrap_or_default(),
            form.secret.is_some(),
        )
        .map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Variables).await)
}

async fn delete_notebook_var(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<VarForm>,
) -> Answer {
    app.core
        .delete_variable(VariableScope::Notebook(name.clone()), &form.name)
        .map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Variables).await)
}

async fn revoke_token(
    State(app): State<App>,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    app.core.revoke_token(&name, &id).map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Agents).await)
}

#[derive(Deserialize)]
struct SessionChoice {
    session: String,
}

async fn use_session(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<SessionChoice>,
) -> Answer {
    app.core.use_session(&name, &form.session).map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Sessions).await)
}

async fn start_notebook_session(
    State(app): State<App>,
    Path((name, session)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    existing_notebook(&app, &name)?;
    let core = Arc::clone(&app.core);
    even_if_the_browser_leaves(async move { core.start_session(&session).await })
        .await
        .map_err(bad)?;
    Ok(answer(&app, &headers, &name, Part::Sessions).await)
}

async fn stop_notebook_session(
    State(app): State<App>,
    Path((name, session)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    existing_notebook(&app, &name)?;
    app.core.stop_session(&session).await;
    Ok(answer(&app, &headers, &name, Part::Sessions).await)
}

// one-off blocks

async fn one_off_page(State(app): State<App>) -> Html<String> {
    Html(crate::html::notebook_page(
        one_off_view::TITLE,
        one_off_view::SUBTITLE,
        &one_off_view::layout(&app.core).await,
    ))
}

async fn one_off_events(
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
            async move { one_off_events_for(&core, change).await }
        })
        .flat_map(stream::iter);
    Sse::new(stream::iter(missed_before_listening).chain(events)).keep_alive(KeepAlive::default())
}

async fn one_off_events_for(
    core: &Core,
    change: Result<Change, BroadcastStreamRecvError>,
) -> Vec<Result<Event, Infallible>> {
    let parts = match change {
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            return vec![Ok(Event::default().event("stale").data("missed changes"))];
        }
        Ok(Change::BlockAdded {
            home: Home::OneOff,
            id,
        }) => vec![
            ("block-added".to_string(), Part::Block(id)),
            ("kept".to_string(), Part::Kept),
        ],
        Ok(Change::Block {
            home: Home::OneOff,
            id,
        }) if core.block(&id).is_none() => vec![
            (format!("b-{id}"), Part::Block(id)),
            ("kept".to_string(), Part::Kept),
        ],
        Ok(Change::Block {
            home: Home::OneOff,
            id,
        }) => vec![(format!("b-{id}"), Part::Block(id))],
        Ok(Change::BlockMoved {
            home: Home::OneOff,
            id,
        }) => {
            return vec![Ok(Event::default()
                .event("block-moved")
                .data(where_it_moved(core, &id)))];
        }
        Ok(Change::Sessions) => vec![
            ("sessions".to_string(), Part::Sessions),
            ("composer".to_string(), Part::Composer),
            ("agents".to_string(), Part::Agents),
        ],
        Ok(Change::Variables) => vec![
            ("variables".to_string(), Part::Variables),
            ("agents".to_string(), Part::Agents),
        ],
        Ok(_) => vec![],
    };
    let mut events = Vec::new();
    for (name, part) in parts {
        let html = one_off_view::render(core, part).await;
        events.push(Ok(Event::default().event(name).data(html)));
    }
    events
}

fn where_it_moved(core: &Core, id: &str) -> String {
    let below = the_next_newer_one_off(&core.one_off_blocks_oldest_first(), id)
        .map(|newer| format!(" data-below=\"b-{newer}\""))
        .unwrap_or_default();
    format!("<i id=\"b-{id}\"{below}></i>")
}

async fn add_one_off_block(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<AddBlockForm>,
) -> Answer {
    if form.code.trim().is_empty() {
        return Err(bad("type the code to run first".into()));
    }
    let block = app
        .core
        .add_my_one_off_block(&form.session, &form.code, &form.name, &form.description)
        .map_err(bad)?;
    app.core.approve_run(&block.id, None, None).map_err(bad)?;
    Ok(answer_on(&app, &headers, &Home::OneOff, Part::Composer).await)
}

async fn set_one_off_profile(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProfileForm>,
) -> Answer {
    app.core
        .set_one_off_profile(Some(form.profile))
        .map_err(bad)?;
    Ok(answer_on(&app, &headers, &Home::OneOff, Part::Variables).await)
}

async fn start_one_off_session(
    State(app): State<App>,
    Path(session): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let core = Arc::clone(&app.core);
    even_if_the_browser_leaves(async move { core.start_session(&session).await })
        .await
        .map_err(bad)?;
    Ok(answer_on(&app, &headers, &Home::OneOff, Part::Sessions).await)
}

async fn stop_one_off_session(
    State(app): State<App>,
    Path(session): Path<String>,
    headers: HeaderMap,
) -> Answer {
    app.core.stop_session(&session).await;
    Ok(answer_on(&app, &headers, &Home::OneOff, Part::Sessions).await)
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

fn home_of(app: &App, id: &str) -> Result<Home, Fail> {
    app.core.block(id).map(|block| block.home).ok_or_else(|| {
        bad(format!(
            "this block is gone: it was removed, or it dropped as the oldest of the last {ONE_OFF_KEPT} one-off blocks"
        ))
    })
}

async fn answering_the_block_or_its_place(
    app: &App,
    headers: &HeaderMap,
    id: &str,
    act: impl FnOnce(&Core) -> Result<(), String>,
) -> Answer {
    let Some(home) = app.core.block(id).map(|block| block.home) else {
        return Ok(answer_for_block(app, headers, &Home::OneOff, id).await);
    };
    act(&app.core).map_err(bad)?;
    Ok(answer_for_block(app, headers, &home, id).await)
}

async fn answer_for_block(app: &App, headers: &HeaderMap, home: &Home, id: &str) -> Response {
    answer_on(app, headers, home, Part::Block(id.to_string())).await
}

async fn run_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RunForm>,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core
        .approve_run(&id, form.code, form.note)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn run_and_release_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RunForm>,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core
        .approve_run_and_release(&id, form.code, form.note)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn hold_read(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let home = home_of(&app, &id)?;
    app.core.hold_read(&id).map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn rerun_block(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let home = home_of(&app, &id)?;
    app.core.rerun_block(&id).map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

#[derive(Deserialize)]
struct HiddenInputForm {
    value: String,
}

async fn send_hidden_input(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<HiddenInputForm>,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core
        .send_hidden_input(&id, &form.value)
        .await
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn interrupt_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core.interrupt_block(&id).await.map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn start_and_run_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let home = home_of(&app, &id)?;
    let core = Arc::clone(&app.core);
    let block_id = id.clone();
    even_if_the_browser_leaves(async move { core.start_and_run(&block_id).await })
        .await
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn cancel_start(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core.cancel_start(&id).map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn reject_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<RejectForm>,
) -> Answer {
    answering_the_block_or_its_place(&app, &headers, &id, |core| {
        core.reject_block(&id, form.note)
    })
    .await
}

async fn delete_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    answering_the_block_or_its_place(&app, &headers, &id, |core| core.delete_block(&id)).await
}

async fn release_block(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let home = home_of(&app, &id)?;
    app.core
        .decide_read(&id, ReadDecision::Released)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn hide_block(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let home = home_of(&app, &id)?;
    app.core
        .decide_read(&id, ReadDecision::Hidden)
        .map_err(bad)?;
    Ok(answer_for_block(&app, &headers, &home, &id).await)
}

async fn approve_join(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let notebook = app
        .core
        .join_notebook_of(&id)
        .ok_or_else(|| bad("unknown join request".into()))?;
    app.core.approve_join(&id).map_err(bad)?;
    Ok(answer(&app, &headers, &notebook, Part::Agents).await)
}

async fn deny_join(State(app): State<App>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let notebook = app
        .core
        .join_notebook_of(&id)
        .ok_or_else(|| bad("unknown join request".into()))?;
    app.core.deny_join(&id).map_err(bad)?;
    Ok(answer(&app, &headers, &notebook, Part::Agents).await)
}

// sessions

#[derive(Deserialize)]
struct CopyFrom {
    copy: Option<String>,
}

async fn sessions_page(State(app): State<App>, Query(copy_from): Query<CopyFrom>) -> Html<String> {
    let rows: String = app
        .core
        .sessions()
        .await
        .iter()
        .map(|(def, running)| session_row(&app.core, def, *running))
        .collect();
    let copied = copy_from.copy.and_then(|name| app.core.session(&name));
    let body = format!(
        "{proposals}<div class=\"panel\"><h2>Sessions</h2>{rows}</div>{new_session}",
        proposals = session_proposals(&app.core),
        new_session = new_session_panel(copied.as_ref()),
    );
    Html(page("Sessions", &body))
}

fn session_row(core: &Core, def: &SessionDef, running: bool) -> String {
    let (toggle, working) = toggle_label(running);
    format!(
        "<div class=\"session\"><div>{heading}\
<div class=\"policy\">{status} · {policy}</div>{attach}\
<form method=\"post\" action=\"/sessions/{n}/settings\" class=\"settings\">\
<div class=\"commands\"><label>start command</label>\
<input name=\"start_command\" value=\"{start}\">\
<label>setup commands, one per line</label>\
<textarea name=\"setup_commands\" rows=\"{setup_rows}\">{setup}</textarea>{next_start_note}</div>\
<div class=\"row policy\">run <select name=\"run_policy\">{run}</select> \
read <select name=\"read_policy\">{read}</select> idle minutes <input name=\"idle_minutes\" size=\"4\" value=\"{idle}\"> \
block seconds <input name=\"block_seconds\" size=\"4\" value=\"{block}\" placeholder=\"none\"> \
profile <input name=\"profile\" size=\"8\" value=\"{profile}\"><button data-working=\"Saving…\">Save</button></div></form></div>\
<div class=\"row\"><form method=\"post\" action=\"/sessions/{n}/{toggle}\"><button data-working=\"{working}\">{toggle}</button></form>\
<form method=\"get\" action=\"/sessions\"><input type=\"hidden\" name=\"copy\" value=\"{n}\"><button>copy</button></form>\
<form method=\"post\" action=\"/sessions/{n}/delete\"><button class=\"no\" data-working=\"Deleting…\">delete</button></form></div></div>",
        heading = session_heading(def, running),
        attach = attach_line(core, def, running),
        n = esc(&def.name),
        status = if running { "running" } else { "stopped" },
        policy = policy_text(def),
        start = esc(&def.start_command),
        setup = esc(&def.setup_commands.join("\n")),
        setup_rows = def.setup_commands.len().max(1),
        next_start_note = if running {
            "<div class=\"policy\">start and setup apply on the next start</div>"
        } else {
            ""
        },
        run = policy_options(def.run_policy),
        read = policy_options(def.read_policy),
        idle = def.idle_timeout_secs / 60,
        block = def
            .block_timeout_secs
            .map(|secs| secs.to_string())
            .unwrap_or_default(),
        profile = esc(&def.profile.clone().unwrap_or_default()),
    )
}

fn new_session_panel(copied: Option<&SessionDef>) -> String {
    let preset = copied.map(preset_name).unwrap_or_default();
    let presets: String = ["bash", "iex", "psql", "mysql"]
        .iter()
        .map(|name| {
            let selected = if *name == preset { " selected" } else { "" };
            format!("<option{selected}>{name}</option>")
        })
        .collect();
    let (copy_line, autofocus) = match copied {
        Some(def) => (
            format!(
                "<div class=\"policy\">copy of <b>{}</b></div>",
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
        "<div class=\"panel\" id=\"new\"><h2>New session</h2><form method=\"post\" action=\"/sessions\" class=\"stack\">{copy_line}\
<div class=\"row\"><input name=\"name\" placeholder=\"name\" required{autofocus}> <select name=\"preset\">{presets}</select></div>\
<input name=\"start_command\" placeholder=\"start command, e.g. kubectl exec -it pod -- iex\" value=\"{start}\">\
<textarea name=\"setup_commands\" placeholder=\"setup commands, one per line\" rows=\"{setup_rows}\">{setup}</textarea>\
<div><button class=\"ok\" data-working=\"Creating…\">Create</button></div></form></div>",
        start = esc(copied
            .map(|def| def.start_command.as_str())
            .unwrap_or_default()),
        setup = esc(&setup_lines.join("\n")),
        setup_rows = setup_lines.len().max(2),
    )
}

fn session_proposals(core: &Core) -> String {
    core.proposals()
        .iter()
        .map(|p| {
            format!(
                "<div class=\"block agent\"><div class=\"bhead\"><span class=\"who\">{by}</span> → <b>new session {n}</b> in \
<a href=\"/n/{nb}\">{nb}</a><span class=\"state s-proposed\">proposed session</span></div><div class=\"why\">Why: {why}</div>\
<pre>{start}\n{setup}</pre><div class=\"actions\">\
<form method=\"post\" action=\"/proposals/{id}/start\"><button class=\"primary\" data-working=\"Starting…\">Start session</button></form>\
<form method=\"post\" action=\"/proposals/{id}/reject\"><button class=\"no\" data-working=\"Rejecting…\">Reject</button></form></div></div>",
                n = esc(&p.def.name),
                by = esc(&p.by),
                nb = esc(&p.notebook),
                why = esc(&p.why),
                start = esc(&p.def.start_command),
                setup = esc(&p.def.setup_commands.join("\n")),
                id = p.id
            )
        })
        .collect()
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
struct NewSessionForm {
    name: String,
    preset: String,
    start_command: Option<String>,
    setup_commands: Option<String>,
}

async fn create_session(State(app): State<App>, Form(form): Form<NewSessionForm>) -> Done {
    let preset = Preset::parse(&form.preset).ok_or_else(|| bad("unknown preset".into()))?;
    let setup = setup_lines(form.setup_commands.as_deref().unwrap_or_default());
    let def = SessionDef::from_preset(
        &form.name,
        preset,
        form.start_command.as_deref().unwrap_or_default(),
        &setup,
    );
    if app.core.session(&def.name).is_some() {
        return Err(bad(format!("session {} already exists", def.name)));
    }
    app.core.save_session(def).map_err(bad)?;
    Ok(Redirect::to("/sessions"))
}

async fn start_session(State(app): State<App>, Path(name): Path<String>) -> Done {
    let core = Arc::clone(&app.core);
    even_if_the_browser_leaves(async move { core.start_session(&name).await })
        .await
        .map_err(bad)?;
    Ok(Redirect::to("/sessions"))
}

async fn stop_session(State(app): State<App>, Path(name): Path<String>) -> Done {
    app.core.stop_session(&name).await;
    Ok(Redirect::to("/sessions"))
}

async fn delete_session(State(app): State<App>, Path(name): Path<String>) -> Done {
    app.core.delete_session(&name).await.map_err(bad)?;
    Ok(Redirect::to("/sessions"))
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
) -> Done {
    let mut def = app
        .core
        .session(&name)
        .ok_or_else(|| bad("unknown session".into()))?;
    if let Some(start_command) = form.start_command {
        def.start_command = start_command;
    }
    if let Some(setup_commands) = &form.setup_commands {
        def.setup_commands = setup_lines(setup_commands);
    }
    def.run_policy = parse_policy(&form.run_policy);
    def.read_policy = parse_policy(&form.read_policy);
    def.idle_timeout_secs = form.idle_minutes.max(1) * 60;
    if let Some(block_seconds) = &form.block_seconds {
        def.block_timeout_secs = parse_block_seconds(block_seconds)?;
    }
    def.profile = form.profile.filter(|p| !p.is_empty());
    app.core.save_session(def).map_err(bad)?;
    Ok(Redirect::to("/sessions"))
}

fn setup_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_block_seconds(text: &str) -> Result<Option<u64>, Fail> {
    match text.trim() {
        "" => Ok(None),
        seconds => match seconds.parse::<u64>() {
            Ok(seconds) if seconds > 0 => Ok(Some(seconds)),
            _ => Err(bad(
                "block seconds is a whole number above 0, or empty for no limit".into(),
            )),
        },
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

async fn terminal_page(
    State(app): State<App>,
    Path(name): Path<String>,
) -> Result<Html<String>, Fail> {
    let def = app
        .core
        .session(&name)
        .ok_or((StatusCode::NOT_FOUND, "no such session".into()))?;
    let running = app.core.is_running(&name).await;
    Ok(Html(terminal_view::page(&def, running)))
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
    app.core
        .session(&name)
        .ok_or((StatusCode::NOT_FOUND, "no such session".into()))?;
    if !app.core.is_running(&name).await {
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
    let mut bytes = vec![0u8; SCREEN_READ];
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last_heard = tokio::time::Instant::now();
    send_within_deadline(
        &mut to_page,
        state_frame(json!({ "running_block": running_block })),
    )
    .await;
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
                        if keyboard.write_all(&typed).await.is_err() {
                            break;
                        }
                    }
                    Message::Text(text) => {
                        if let Ok(PageFrame { resize: Some(size) }) = serde_json::from_str(&text) {
                            let _ = keyboard.resize(pty_size(size.into()));
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            change = changes.recv() => {
                let affects_sessions = matches!(change, Ok(Change::Sessions) | Err(RecvError::Lagged(_)));
                let affects_blocks = matches!(change, Ok(Change::Block { .. }) | Err(RecvError::Lagged(_)));
                if matches!(change, Err(RecvError::Closed)) {
                    break;
                }
                if affects_sessions && !core.is_running(&session).await {
                    send_within_deadline(&mut to_page, state_frame(json!({ "session": "stopped" }))).await;
                    break;
                }
                let now_running = core.running_block_in(&session);
                if affects_blocks && now_running != running_block {
                    running_block = now_running;
                    if !send_within_deadline(&mut to_page, state_frame(json!({ "running_block": running_block }))).await {
                        break;
                    }
                }
            }
        }
    }
    drop((screen, keyboard));
    core.detach_terminal(&session, client).await;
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

fn proposal_notebook(app: &App, id: &str) -> Result<String, Fail> {
    app.core
        .proposals()
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.notebook)
        .ok_or_else(|| bad("unknown proposal".into()))
}

async fn start_proposal(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let notebook = proposal_notebook(&app, &id)?;
    let core = Arc::clone(&app.core);
    even_if_the_browser_leaves(async move { core.approve_proposal(&id).await })
        .await
        .map_err(bad)?;
    Ok(after_proposal(&app, &headers, &notebook).await)
}

async fn reject_proposal(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    let notebook = proposal_notebook(&app, &id)?;
    app.core.reject_proposal(&id).map_err(bad)?;
    Ok(after_proposal(&app, &headers, &notebook).await)
}

async fn after_proposal(app: &App, headers: &HeaderMap, notebook: &str) -> Response {
    if from_htmx(headers) {
        answer(app, headers, notebook, Part::Proposals).await
    } else {
        Redirect::to("/sessions").into_response()
    }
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
                "<div class=\"panel\"><h2>{p}</h2><table class=\"vars\">{rows}</table>\
<form method=\"post\" action=\"/profiles/{p}/var\" class=\"row\"><input name=\"name\" placeholder=\"name\" required>\
<input name=\"value\" placeholder=\"value\"><label class=\"policy\"><input type=\"checkbox\" name=\"secret\" value=\"1\"> secret</label>\
<button data-working=\"Saving…\">Set</button></form></div>",
                p = esc(profile)
            )
        })
        .collect();
    Html(page(
        "Profiles",
        &format!(
            "{sections}<div class=\"panel\"><h2>New profile</h2><form method=\"post\" action=\"/profiles\" class=\"row\">\
<input name=\"name\" placeholder=\"prod\" required><button data-working=\"Creating…\">Create</button></form></div>"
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
        "<div class=\"panel\"><h2>Sign in</h2><button id=\"go\" class=\"primary\">Sign in with passkey</button> \
<span id=\"msg\" class=\"err\"></span><p class=\"policy\">First time? <a href=\"/enroll\">Enroll a passkey</a> \
with a code from <code>ai-dev enroll</code>.</p></div>",
        &format!("{PASSKEY_SCRIPT}\ngo.onclick=()=>login().catch(e=>msg.textContent=e.message);"),
    ))
}

async fn enroll_page() -> Html<String> {
    Html(sign_in_page(
        "Enroll",
        "<div class=\"panel\"><h2>Enroll a passkey</h2><div class=\"row\"><input id=\"code\" placeholder=\"code from ai-dev enroll\">\
<button id=\"go\" class=\"primary\">Enroll</button></div><p id=\"msg\" class=\"err\"></p></div>",
        &format!(
            "{PASSKEY_SCRIPT}\ngo.onclick=()=>enroll(code.value).catch(e=>msg.textContent=e.message);"
        ),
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

async fn buttons_page(State(app): State<App>) -> Result<Html<String>, Fail> {
    Ok(Html(page(
        "Buttons",
        &crate::buttons::render(&app.core).map_err(bad)?,
    )))
}

async fn run_button(State(app): State<App>, Path((session, name)): Path<(String, String)>) -> Done {
    app.core.run_button(&session, &name).await.map_err(bad)?;
    Ok(Redirect::to(&format!("/buttons#button-{session}--{name}")))
}
