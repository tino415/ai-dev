use std::sync::Arc;

use ai_dev::auth::Auth;
use ai_dev::core::Core;
use ai_dev::model::*;
use serde_json::{Value, json};
use tempfile::TempDir;

struct Server {
    _dir: TempDir,
    base: String,
    core: Arc<Core>,
    auth: Arc<Auth>,
    static_token: String,
    client: reqwest::Client,
    socket: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux")
            .args(["-L", &self.socket, "kill-server"])
            .output();
    }
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let origin = "http://localhost:7471";
    let socket = format!("aidev-test-{}", short_id());
    let core = Core::open(dir.path(), origin, &socket).unwrap();
    let token_file = dir.path().join("agent_token");
    let auth = Arc::new(Auth::new(dir.path(), origin, &token_file).unwrap());
    let static_token = "test-agent-token".to_string();
    std::fs::write(&token_file, &static_token).unwrap();
    let app = ai_dev::app_router(
        Arc::clone(&core),
        Arc::clone(&auth),
        vec!["127.0.0.1".into(), "localhost".into()],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server {
        _dir: dir,
        base: format!("http://127.0.0.1:{port}"),
        core,
        auth,
        static_token,
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        socket,
    }
}

impl Server {
    async fn call_tool(&self, bearer: Option<&str>, name: &str, arguments: Value) -> (u16, Value) {
        let session = self.initialize(bearer).await;
        let mut request = self
            .client
            .post(format!("{}/mcp", self.base))
            .header("accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }));
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let payload = text
            .lines()
            .find_map(|line| {
                line.strip_prefix("data: ")
                    .filter(|data| data.starts_with('{'))
            })
            .unwrap_or(&text);
        (
            status,
            serde_json::from_str(payload).unwrap_or(Value::String(text.clone())),
        )
    }

    async fn initialize(&self, bearer: Option<&str>) -> Option<String> {
        let post = |body: Value, session: Option<&str>| {
            let mut request = self
                .client
                .post(format!("{}/mcp", self.base))
                .header("accept", "application/json, text/event-stream")
                .json(&body);
            if let Some(token) = bearer {
                request = request.bearer_auth(token);
            }
            if let Some(session) = session {
                request = request.header("mcp-session-id", session);
            }
            request
        };
        let response = post(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
            }),
            None,
        )
        .send()
        .await
        .unwrap();
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if response.status().is_success() {
            post(
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                session.as_deref(),
            )
            .send()
            .await
            .unwrap();
        }
        session
    }

    fn signed_in_cookie(&self) -> String {
        let set_cookie = self.auth.open_session();
        set_cookie.split(';').next().unwrap().to_string()
    }

    async fn add_my_block(&self, cookie: &str, form: &[(&str, &str)]) -> reqwest::Response {
        self.client
            .post(format!("{}/new", self.base))
            .header("cookie", cookie)
            .header("hx-request", "true")
            .form(form)
            .send()
            .await
            .unwrap()
    }

    async fn blocks_page(&self, cookie: &str, path: &str) -> String {
        self.client
            .get(format!("{}{path}", self.base))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    fn tool_text(reply: &Value) -> Value {
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no tool text in {reply}"));
        serde_json::from_str(text).unwrap()
    }
}

#[tokio::test]
async fn approving_and_releasing_endpoints_refuse_a_request_without_a_passkey_session() {
    let s = server().await;
    for path in [
        "/b/x/run",
        "/b/x/run-and-release",
        "/b/x/hold-read",
        "/b/x/reject",
        "/b/x/release",
        "/b/x/hide",
        "/b/x/delete",
        "/b/x/interrupt",
        "/new",
        "/buttons/sh/tools/check/run",
        "/buttons/sh/tools/check/start-and-run",
        "/buttons/sh/tools/check/cancel-start",
        "/buttons/sh/tools/check/x/interrupt",
        "/buttons/sh/check/run",
        "/buttons/sh/check/start-and-run",
        "/buttons/sh/check/cancel-start",
        "/buttons/sh/check/x/interrupt",
        "/sessions/x/start",
        "/sessions/x/terminal/interrupt",
    ] {
        let response = s
            .client
            .post(format!("{}{path}", s.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "{path}");
    }
    let page = s
        .client
        .get(format!("{}/n/anything", s.base))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 303);
}

#[tokio::test]
async fn an_mcp_call_without_the_static_token_is_refused() {
    let s = server().await;
    let (status, _) = s.call_tool(None, "list_sessions", json!({})).await;
    assert_eq!(status, 401);
    let (status, _) = s.call_tool(Some("wrong"), "list_sessions", json!({})).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn a_call_to_the_one_off_tools_without_the_static_token_is_refused() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();

    for (tool, args) in one_off_calls() {
        for bearer in [None, Some("wrong")] {
            let (status, _) = s.call_tool(bearer, tool, args.clone()).await;
            assert_eq!(status, 401, "{tool} with {bearer:?}");
        }
    }
    assert!(s.core.one_off_blocks_oldest_first().is_empty());
}

fn one_off_calls() -> [(&'static str, Value); 3] {
    [
        (
            "propose_block",
            json!({ "agent": "agent-a", "session": "sh", "code": "echo load-$((40 + 2))", "name": "load", "description": "Prints the load.", "why": "to see the load" }),
        ),
        ("read_block", json!({ "name": "load" })),
        (
            "rerun_block",
            json!({ "agent": "agent-a", "name": "load", "why": "to see it again" }),
        ),
    ]
}

#[tokio::test]
async fn read_block_returns_the_output_only_after_let_agent_read() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    let [propose, read, _] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1)
            .await
            .1,
    );
    let id = proposed["block_id"].as_str().unwrap().to_string();
    assert_eq!(proposed["state"], "pending");
    assert_eq!(proposed["link"], format!("{}/b/{id}", s.core.origin()));

    s.core.approve_run(&id, None, None).unwrap();
    for _ in 0..100 {
        if s.core.block(&id).unwrap().state == BlockState::Finished {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let held = Server::tool_text(
        &s.call_tool(Some(&s.static_token), read.0, read.1.clone())
            .await
            .1,
    );
    s.core.decide_read(&id, ReadDecision::Released).unwrap();
    let released = Server::tool_text(&s.call_tool(Some(&s.static_token), read.0, read.1).await.1);

    assert_eq!(
        (&held["state"], &held["output"]),
        (
            &json!("finished"),
            &json!("finished, waiting for the owner to release the output")
        )
    );
    assert_eq!(
        released["output"]["text"].as_str().unwrap().trim(),
        "load-42"
    );
}

#[tokio::test]
async fn a_one_off_block_i_wrote_reads_as_removed_to_an_agent() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    s.core
        .add_my_block("sh", "psql postgres://admin:pw@db", "load", "")
        .unwrap();
    let [_, read, _] = one_off_calls();

    let reply = Server::tool_text(&s.call_tool(Some(&s.static_token), read.0, read.1).await.1);

    assert_eq!(reply["state"], "removed", "{reply}");
    assert!(!reply.to_string().contains("admin:pw"), "{reply}");
}

#[tokio::test]
async fn a_second_reject_of_a_one_off_block_answers_it_unchanged() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    let [propose, _, _] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1)
            .await
            .1,
    );
    let id = proposed["block_id"].as_str().unwrap();
    let cookie = s.signed_in_cookie();
    let reject = || {
        s.client
            .post(format!("{}/b/{id}/reject", s.base))
            .header("cookie", &cookie)
            .header("hx-request", "true")
            .form(&[("note", "")])
            .send()
    };

    let first = reject().await.unwrap();
    let second = reject().await.unwrap();

    assert_eq!(
        (first.status().as_u16(), second.status().as_u16()),
        (200, 200)
    );
    assert_eq!(second.text().await.unwrap(), first.text().await.unwrap());
}

#[tokio::test]
async fn a_one_off_block_rejected_with_a_reason_gives_the_agent_the_reason() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    let [propose, read, rerun] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1)
            .await
            .1,
    );
    s.core
        .reject_block(
            proposed["block_id"].as_str().unwrap(),
            Some("use the prod session".into()),
        )
        .unwrap();

    let rejected = Server::tool_text(&s.call_tool(Some(&s.static_token), read.0, read.1).await.1);
    let refused = Server::tool_text(&s.call_tool(Some(&s.static_token), rerun.0, rerun.1).await.1);

    assert_eq!(
        (&rejected["state"], &rejected["note"]),
        (&json!("rejected"), &json!("use the prod session"))
    );
    assert_eq!(
        refused["error"],
        "the owner rejected block load: use the prod session"
    );
}

#[tokio::test]
async fn a_one_off_block_the_owner_removed_reads_as_removed_and_cannot_be_rerun() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    let [propose, read, rerun] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1)
            .await
            .1,
    );
    let id = proposed["block_id"].as_str().unwrap();
    s.core.approve_run(id, None, None).unwrap();
    for _ in 0..100 {
        if s.core.block(id).unwrap().state == BlockState::Finished {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    s.core.delete_block(id).unwrap();

    let removed = Server::tool_text(&s.call_tool(Some(&s.static_token), read.0, read.1).await.1);
    let refused = Server::tool_text(&s.call_tool(Some(&s.static_token), rerun.0, rerun.1).await.1);

    assert_eq!(
        removed,
        json!({
            "name": "load",
            "state": "removed",
            "output": "the owner removed this block, or it dropped as the oldest of the last 100",
        })
    );
    assert_eq!(
        refused["error"],
        "no kept block is named load: the owner removed it, or it dropped as the oldest of the last 100"
    );
}

async fn with_a_session(s: &Server) {
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
}

#[tokio::test]
async fn a_block_of_mine_posted_with_a_name_and_a_description_shows_both_on_the_page() {
    let s = server().await;
    with_a_session(&s).await;
    let cookie = s.signed_in_cookie();

    let posted = s
        .add_my_block(
            &cookie,
            &[
                ("session", "sh"),
                ("code", "df -h /data"),
                ("name", "data-disk"),
                ("description", "Free space on the data volume."),
            ],
        )
        .await;

    assert_eq!(posted.status(), 200);
    let page = s
        .blocks_page(&cookie, posted.headers()["hx-redirect"].to_str().unwrap())
        .await;
    assert!(
        page.contains(
            "<div class=\"bhead\"><b class=\"bname\">data-disk</b><span class=\"who\">me</span>"
        ),
        "{page}"
    );
    assert!(
        page.contains("<div class=\"what\">Free space on the data volume.</div>"),
        "{page}"
    );
}

#[tokio::test]
async fn a_proposed_block_has_no_fold_of_its_script_nor_of_itself() {
    let s = server().await;
    with_a_session(&s).await;
    let cookie = s.signed_in_cookie();
    let proposed = s
        .core
        .propose_block(
            "sh",
            "ls",
            "agent-a",
            &ai_dev::core::Explanation {
                name: "list",
                description: "List files",
                why: "Check files",
            },
        )
        .unwrap();

    let page = s.blocks_page(&cookie, &format!("/b/{}", proposed.id)).await;
    let start = page.find(&format!("id=\"b-{}\"", proposed.id)).unwrap();
    let end = page[start..].find("</main>").unwrap() + start;
    let block = &page[start..end];
    assert!(block.contains(">ls</textarea>"), "{block}");
    assert!(!block.contains("<details"), "{block}");
    assert!(!block.contains("bfold"), "{block}");
}

#[tokio::test]
async fn a_block_of_mine_posted_under_a_taken_name_adds_no_block() {
    let s = server().await;
    with_a_session(&s).await;
    let cookie = s.signed_in_cookie();
    let form = [("session", "sh"), ("code", "uptime"), ("name", "load")];
    s.add_my_block(&cookie, &form).await;

    let refused = s.add_my_block(&cookie, &form).await;

    assert_eq!(refused.status(), 400);
    assert_eq!(
        refused.text().await.unwrap(),
        "name load is taken by a kept block; pick another"
    );
    assert_eq!(s.core.one_off_blocks_oldest_first().len(), 1);
}

#[tokio::test]
async fn secret_values_never_reach_list_variables() {
    let s = server().await;
    s.core.create_profile("prod").unwrap();
    s.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("prod".into()),
            "pw",
            "hunter2-secret",
            true,
        )
        .unwrap();
    s.core
        .set_variable(
            ai_dev::core::VariableScope::Profile("prod".into()),
            "ns",
            "prod-ns",
            false,
        )
        .unwrap();
    let mut def = Session::from_preset("sh", Preset::Bash, "", &[]);
    def.settings.profile = Some("prod".into());
    s.core.save_session(def).unwrap();

    let (_, reply) = s
        .call_tool(
            Some(&s.static_token),
            "list_variables",
            json!({ "session": "sh" }),
        )
        .await;

    let text = reply.to_string();
    assert!(!text.contains("hunter2-secret"));
    assert!(text.contains("prod-ns"));
}

#[tokio::test]
async fn an_mcp_call_needs_no_session_so_it_survives_a_restart() {
    let s = server().await;
    assert_eq!(s.initialize(Some(&s.static_token)).await, None);
    for session in [None, Some("from-before-the-restart")] {
        let mut request = s
            .client
            .post(format!("{}/mcp", s.base))
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(&s.static_token)
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "list_sessions", "arguments": {} }
            }));
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200, "{session:?}");
        let reply: Value = response.json().await.unwrap();
        assert!(
            reply["result"]["content"][0]["text"].is_string(),
            "{session:?}: {reply}"
        );
    }
}

#[tokio::test]
async fn an_mcp_call_is_refused_while_the_token_file_is_missing() {
    let s = server().await;
    std::fs::remove_file(s._dir.path().join("agent_token")).unwrap();
    let (status, _) = s
        .call_tool(Some(&s.static_token), "list_sessions", json!({}))
        .await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn the_manifest_and_its_icons_answer_without_a_login() {
    let s = server().await;
    let manifest = s
        .client
        .get(format!("{}/static/manifest.webmanifest", s.base))
        .send()
        .await
        .unwrap();
    assert_eq!(manifest.status(), 200);
    assert_eq!(
        manifest.headers()["content-type"],
        "application/manifest+json"
    );
    let manifest: Value = manifest.json().await.unwrap();
    let icons = manifest["icons"].as_array().unwrap();
    let sizes: Vec<&str> = icons
        .iter()
        .map(|icon| icon["sizes"].as_str().unwrap())
        .collect();
    assert!(
        sizes.contains(&"192x192") && sizes.contains(&"512x512"),
        "{sizes:?}"
    );
    for icon in icons {
        let response = s
            .client
            .get(format!("{}{}", s.base, icon["src"].as_str().unwrap()))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{icon}");
        assert_eq!(response.headers()["content-type"], "image/png");
        let png = response.bytes().await.unwrap();
        let (width, height) = (
            u32::from_be_bytes(png[16..20].try_into().unwrap()),
            u32::from_be_bytes(png[20..24].try_into().unwrap()),
        );
        assert_eq!(format!("{width}x{height}"), icon["sizes"], "{icon}");
    }
}

#[tokio::test]
async fn the_login_page_shows_the_running_version_in_its_footer() {
    let s = server().await;
    let page = s
        .client
        .get(format!("{}/login", s.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        page.contains("<footer class=\"meta\">ai-dev 0.1.0"),
        "{page}"
    );
}

#[tokio::test]
async fn the_login_page_links_the_manifest_and_icons() {
    let s = server().await;
    let page = s
        .client
        .get(format!("{}/login", s.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for tag in [
        "<link rel=\"manifest\" href=\"/static/manifest.webmanifest\">",
        "<meta name=\"theme-color\" content=\"#3b5bdb\" media=\"(prefers-color-scheme: light)\">",
        "<link rel=\"icon\" href=\"/static/icon-192.png\">",
        "<link rel=\"apple-touch-icon\" href=\"/static/icon-192.png\">",
    ] {
        assert!(page.contains(tag), "{tag}");
    }
}

#[tokio::test]
async fn the_login_page_lets_the_phone_keyboard_cover_it() {
    let s = server().await;
    let page = s
        .client
        .get(format!("{}/login", s.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let viewport = "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">";
    assert!(page.contains(viewport), "{page}");
}

#[tokio::test]
async fn signed_out_links_keep_the_path_and_query() {
    let s = server().await;
    for (path, target) in [
        ("/b/abc", "/login?next=%2Fb%2Fabc"),
        ("/?session=sh", "/login?next=%2F%3Fsession%3Dsh"),
    ] {
        let response = s
            .client
            .get(format!("{}{path}", s.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 303);
        assert_eq!(response.headers()["location"], target);
    }
    assert!(s.auth.open_session().contains("; SameSite=Lax;"));
}

#[tokio::test]
async fn the_list_filters_by_session_and_only_the_selected_script_opens() {
    let s = server().await;
    with_a_session(&s).await;
    s.core
        .save_session(Session::from_preset("dev", Preset::Bash, "", &[]))
        .unwrap();
    let cookie = s.signed_in_cookie();
    let first = s
        .core
        .add_my_block("sh", "echo selected", "first", "")
        .unwrap();
    s.core
        .add_my_block("dev", "echo private", "other", "")
        .unwrap();
    s.core
        .add_my_block("sh", "echo label\necho body", "", "")
        .unwrap();
    let list = s.blocks_page(&cookie, "/?session=sh").await;
    assert!(list.contains(">first</b>"));
    assert!(list.contains(">echo label</b>"));
    assert!(!list.contains("echo body"));
    assert!(!list.contains(">other</b>"));
    assert!(!list.contains("echo selected"));
    let detail = s.blocks_page(&cookie, &format!("/b/{}", first.id)).await;
    assert!(detail.contains("echo selected"));
    assert!(!detail.contains("echo private"));
    assert_eq!(detail.matches("class=\"block ").count(), 1);
    let gone = s.blocks_page(&cookie, "/b/missing").await;
    assert!(gone.contains("This block is gone. Only the last 100 are kept."));
    for (path, status) in [("/one-off", 303), ("/one-off/events", 404)] {
        let response = s
            .client
            .get(format!("{}{path}", s.base))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
}

#[tokio::test]
async fn read_waits_for_the_run_and_release_before_returning_output() {
    use std::time::Duration;
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    let [propose, ..] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1)
            .await
            .1,
    );
    let id = proposed["block_id"].as_str().unwrap();
    let read = s.call_tool(
        Some(&s.static_token),
        "read_block",
        json!({"name":"load","wait_seconds":30}),
    );
    tokio::pin!(read);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut read)
            .await
            .is_err()
    );
    s.core.approve_run_and_release(id, None, None).unwrap();
    let (_, reply) = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .unwrap();
    let result = Server::tool_text(&reply);
    assert_eq!(result["state"], "finished");
    assert_eq!(result["output"]["text"], "load-42");
}

#[tokio::test]
async fn one_second_read_times_out_waiting_for_run() {
    let s = server().await;
    with_a_session(&s).await;
    let [propose, ..] = one_off_calls();
    s.call_tool(Some(&s.static_token), propose.0, propose.1)
        .await;
    let start = std::time::Instant::now();
    let (_, reply) = s
        .call_tool(
            Some(&s.static_token),
            "read_block",
            json!({"name":"load","wait_seconds":1}),
        )
        .await;
    let elapsed = start.elapsed().as_secs_f64();
    assert!((1.0..3.0).contains(&elapsed), "{elapsed}");
    let result = Server::tool_text(&reply);
    assert_eq!(result["state"], "pending");
    assert_eq!(result["output"], "waiting for the owner to run the block");
}

#[tokio::test]
async fn waiting_read_stays_with_the_original_block_when_its_name_is_reused() {
    use std::time::Duration;
    let s = server().await;
    with_a_session(&s).await;
    let [propose, ..] = one_off_calls();
    let proposed = Server::tool_text(
        &s.call_tool(Some(&s.static_token), propose.0, propose.1.clone())
            .await
            .1,
    );
    let first = proposed["block_id"].as_str().unwrap();
    let read = s.core.read_block("load", 30);
    tokio::pin!(read);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut read)
            .await
            .is_err()
    );
    s.core
        .reject_block(first, Some("use another session".into()))
        .unwrap();
    s.call_tool(Some(&s.static_token), propose.0, propose.1)
        .await;
    let block = tokio::time::timeout(Duration::from_secs(1), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(block.id, first);
    assert_eq!(block.state, BlockState::Rejected);
    assert_eq!(block.note.as_deref(), Some("use another session"));
}

#[tokio::test]
async fn a_waiting_read_stays_pending_until_hidden_or_removed() {
    use std::time::Duration;
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    for hide in [true, false] {
        let [propose, ..] = one_off_calls();
        let reply = Server::tool_text(
            &s.call_tool(Some(&s.static_token), propose.0, propose.1)
                .await
                .1,
        );
        let id = reply["block_id"].as_str().unwrap();
        let mut changes = s.core.subscribe();
        s.core.approve_run(id, None, None).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while s.core.block(id).unwrap().state != BlockState::Finished {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        let read = s.call_tool(
            Some(&s.static_token),
            "read_block",
            json!({"name":"load","wait_seconds":30}),
        );
        tokio::pin!(read);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut read)
                .await
                .is_err()
        );
        if hide {
            s.core.decide_read(id, ReadDecision::Hidden).unwrap()
        } else {
            s.core.delete_block(id).unwrap()
        }
        let (_, reply) = tokio::time::timeout(Duration::from_secs(2), read)
            .await
            .unwrap();
        let result = Server::tool_text(&reply);
        if hide {
            assert_eq!(result["output"], "the owner kept the output hidden");
            s.core.delete_block(id).unwrap()
        } else {
            assert_eq!(result["state"], "removed")
        }
        assert!(!result.to_string().contains("load-42"));
    }
}

impl Server {
    async fn post_form(&self, path: &str, form: &[(&str, &str)]) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.base))
            .header("cookie", self.signed_in_cookie())
            .form(form)
            .send()
            .await
            .unwrap()
    }

    fn session_file(&self, session: &str, file: &str) -> std::path::PathBuf {
        self._dir.path().join("sessions").join(session).join(file)
    }
}

const PROD_DB: [(&str, &str); 4] = [
    ("name", "prod-db"),
    ("preset", "psql"),
    ("start_command", "psql service=prod-ro"),
    ("setup_commands", "\\pset pager off\r\n\r\n\\x auto"),
];

#[tokio::test]
async fn a_session_created_on_the_page_is_a_folder_holding_its_type_start_and_setup() {
    let s = server().await;
    let created = s.post_form("/sessions", &PROD_DB).await;
    assert_eq!(created.status().as_u16(), 303);
    let read = |file| std::fs::read_to_string(s.session_file("prod-db", file)).unwrap();
    assert_eq!(read("type"), "psql\n");
    assert_eq!(read("start"), "psql service=prod-ro\n");
    assert_eq!(read("setup"), "\\pset pager off\n\\x auto\n");
    let session = s.core.session("prod-db").unwrap();
    assert_eq!(session.settings.run_policy, Policy::Ask);
    assert_eq!(session.settings.read_policy, Policy::Ask);
    let again = s.post_form("/sessions", &PROD_DB).await;
    assert_eq!(
        again.text().await.unwrap(),
        "session prod-db already exists"
    );
}

#[tokio::test]
async fn saving_only_a_policy_leaves_the_session_files_untouched() {
    let s = server().await;
    s.post_form("/sessions", &PROD_DB).await;
    let modified = |file| {
        std::fs::metadata(s.session_file("prod-db", file))
            .unwrap()
            .modified()
            .unwrap()
    };
    let before = ["type", "start", "setup"].map(modified);
    let saved = s
        .post_form(
            "/sessions/prod-db/settings",
            &[
                ("start_command", "psql service=prod-ro"),
                ("setup_commands", "\\pset pager off\r\n\\x auto"),
                ("run_policy", "auto"),
                ("read_policy", "ask"),
                ("idle_minutes", "30"),
            ],
        )
        .await;
    assert_eq!(saved.status().as_u16(), 303);
    assert_eq!(["type", "start", "setup"].map(modified), before);
    assert_eq!(
        s.core.session("prod-db").unwrap().settings.run_policy,
        Policy::Auto
    );
}

#[tokio::test]
async fn deleting_a_session_asks_with_its_button_count_and_removes_its_folder() {
    let s = server().await;
    s.post_form("/sessions", &PROD_DB).await;
    for (group, name) in [("tables", "sizes"), ("locks", "waiting")] {
        let folder = s.session_file("prod-db", group);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(name), "select 1;").unwrap();
    }
    let page = s.blocks_page(&s.signed_in_cookie(), "/sessions").await;
    assert!(page.contains("files in sessions/prod-db/ · 2 groups, 2 buttons"));
    assert!(page.contains(
        "hx-confirm=\"Delete prod-db? This removes sessions/prod-db/ with its 2 buttons.\""
    ));
    let deleted = s.post_form("/sessions/prod-db/delete", &[]).await;
    assert_eq!(deleted.status().as_u16(), 303);
    assert!(!s._dir.path().join("sessions/prod-db").exists());
    assert!(s.core.session("prod-db").is_none());
}

#[tokio::test]
async fn seventeen_scripts_beside_the_session_files_are_counted_found_and_run_without_a_group() {
    let s = server().await;
    let cookie = s.signed_in_cookie();
    let folder = s._dir.path().join("sessions/dev");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "bash\n").unwrap();
    std::fs::write(folder.join("start"), "bash --norc\n").unwrap();
    std::fs::write(folder.join("setup"), "cd /\n").unwrap();
    let names: Vec<String> = (1..=17).map(|n| format!("script-{n:02}")).collect();
    for name in &names {
        std::fs::write(folder.join(name), "echo hi\n").unwrap();
    }
    std::fs::write(folder.join("bad name"), "echo no\n").unwrap();

    let sessions = s.blocks_page(&cookie, "/sessions").await;
    assert!(sessions.contains("files in sessions/dev/ · 18 buttons"));
    std::fs::remove_file(folder.join("bad name")).unwrap();
    let sessions = s.blocks_page(&cookie, "/sessions").await;
    assert!(sessions.contains("files in sessions/dev/ · 17 buttons"));
    assert!(
        sessions
            .contains("hx-confirm=\"Delete dev? This removes sessions/dev/ with its 17 buttons.\"")
    );

    let page = s.blocks_page(&cookie, "/buttons").await;
    assert!(!page.contains("<h3"));
    let rows: Value = s
        .client
        .get(format!("{}/find", s.base))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hrefs: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["href"].as_str().unwrap())
        .collect();
    let expected: Vec<String> = names
        .iter()
        .map(|name| format!("/buttons#button-dev~{name}"))
        .collect();
    assert_eq!(hrefs, expected);
    for name in &names {
        assert!(page.contains(&format!("id=\"button-dev~{name}\"")));
    }

    let card = s
        .post_from_button_page("/buttons/dev/script-01/run", "")
        .await
        .text()
        .await
        .unwrap();
    assert!(card.contains("id=\"button-dev~script-01\""), "{card}");
    assert!(card.contains("Start dev and run"), "{card}");
    std::fs::write(folder.join("bad name"), "echo no\n").unwrap();
    for rejected in ["type", "start", "setup", "bad%20name"] {
        for action in ["run", "start-and-run"] {
            let card = s
                .post_from_button_page(&format!("/buttons/dev/{rejected}/{action}"), "")
                .await
                .text()
                .await
                .unwrap();
            assert!(card.contains("class=\"err\""), "{rejected}: {card}");
            assert!(!card.contains("<button"), "{rejected}: {card}");
        }
    }
    assert!(!s.core.is_running("dev").await);
}

#[tokio::test]
async fn a_direct_button_runs_beside_a_grouped_one_of_the_same_name() {
    let s = server().await;
    with_a_session(&s).await;
    s.core.start_session("sh").await.unwrap();
    s.install_button("echo grouped");
    std::fs::write(s.session_file("sh", "check.sh"), "echo direct").unwrap();
    let response = s
        .post_from_button_page("/buttons/sh/check/run", "")
        .await
        .error_for_status()
        .unwrap();
    let terminal = response.headers()["hx-redirect"].to_str().unwrap();
    assert!(
        terminal.ends_with("&back=%2Fbuttons%2Fsh%2Fcheck"),
        "{terminal}"
    );
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while s
            .core
            .button_run("sh", "", "check")
            .and_then(|run| run.output)
            .is_none_or(|out| !out.contains("direct"))
        {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let run = s.core.button_run("sh", "", "check").unwrap();
    let status = s
        .client
        .get(format!(
            "{}/buttons/sh/check/status?id={}&state=running",
            s.base, run.id
        ))
        .header("cookie", s.signed_in_cookie())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(status.contains("id=\"button-sh~check\""), "{status}");
    assert!(s.core.button_run("sh", "tools", "check").is_none());
    s.post_from_button_page(&format!("{BUTTON}/run"), "").await;
    assert_eq!(
        s.button_output("grouped").await.group.as_deref(),
        Some("tools")
    );
    assert_eq!(
        s.core
            .button_run("sh", "", "check")
            .unwrap()
            .output
            .as_deref(),
        Some("direct")
    );
}

#[tokio::test]
async fn a_folder_whose_type_is_not_one_of_the_four_is_listed_with_its_reason_and_cannot_start() {
    let s = server().await;
    std::fs::create_dir_all(s._dir.path().join("sessions/k8s")).unwrap();
    std::fs::write(s.session_file("k8s", "type"), "zsh\n").unwrap();
    let reason = "sessions/k8s/type says “zsh”, not bash, iex, psql or mysql";
    let page = s.blocks_page(&s.signed_in_cookie(), "/sessions").await;
    assert!(page.contains("<b>k8s</b> <span class=\"kind\">cannot start</span>"));
    assert!(page.contains(reason));
    assert!(page.contains("hx-post=\"/sessions/k8s/delete\""));
    assert!(!page.contains("/sessions/k8s/start"));
    assert!(!page.contains("/sessions/k8s/settings"));
    let started = s.post_form("/sessions/k8s/start", &[]).await;
    assert_eq!(
        started.text().await.unwrap(),
        format!("session k8s cannot start: {reason}")
    );
    let (_, proposed) = s
        .call_tool(
            Some(&s.static_token),
            "propose_block",
            json!({ "agent": "agent-a", "session": "k8s", "code": "true", "name": "t", "description": "Does nothing.", "why": "to try" }),
        )
        .await;
    assert_eq!(
        Server::tool_text(&proposed)["error"],
        format!("session k8s cannot start: {reason}")
    );
}

#[tokio::test]
async fn find_lists_named_blocks_newest_first_then_buttons_and_leaves_out_unnamed_blocks() {
    let s = server().await;
    with_a_session(&s).await;
    let cookie = s.signed_in_cookie();
    for (name, code) in [("pin-status", "git log -1"), ("", "uptime"), ("pods", "ls")] {
        let posted = s
            .add_my_block(
                &cookie,
                &[("session", "sh"), ("code", code), ("name", name)],
            )
            .await;
        assert_eq!(posted.status(), 200);
    }
    let buttons = s.session_file("sh", "greetings");
    std::fs::create_dir_all(&buttons).unwrap();
    std::fs::write(buttons.join("hello.sh"), "echo hello\n").unwrap();
    let id_of = |name: &str| {
        s.core
            .one_off_blocks_oldest_first()
            .into_iter()
            .find(|block| block.name.as_deref() == Some(name))
            .unwrap()
            .id
    };

    let rows: Value = s
        .client
        .get(format!("{}/find", s.base))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(
        rows,
        json!([
            { "name": "pods", "session": "sh", "kind": "block", "href": format!("/b/{}", id_of("pods")) },
            { "name": "pin-status", "session": "sh", "kind": "block", "href": format!("/b/{}", id_of("pin-status")) },
            { "name": "hello", "session": "sh", "kind": "button", "href": "/buttons#button-sh~greetings~hello" },
        ])
    );
}

#[tokio::test]
async fn find_answers_only_a_signed_in_browser() {
    let s = server().await;
    let status = s
        .client
        .get(format!("{}/find", s.base))
        .send()
        .await
        .unwrap()
        .status();
    assert!(status.is_redirection() || status == 401, "{status}");
}

const BUTTON: &str = "/buttons/sh/tools/check";
const PROGRAM_START: std::time::Duration = std::time::Duration::from_millis(300);

impl Server {
    fn install_button(&self, script: &str) {
        let folder = self._dir.path().join("sessions/sh/tools");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("check"), script).unwrap();
    }

    async fn post_from_button_page(&self, path: &str, value: &str) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.base))
            .header("cookie", self.signed_in_cookie())
            .header("hx-request", "true")
            .form(&[("value", value), ("from", "page")])
            .send()
            .await
            .unwrap()
    }

    async fn running_button(&self) -> Block {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if let Some(run) = self.core.button_run("sh", "tools", "check")
                    && run.state == BlockState::Running
                {
                    tokio::time::sleep(PROGRAM_START).await;
                    return run;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn button_output(&self, text: &str) -> Block {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if let Some(run) = self.core.button_run("sh", "tools", "check")
                    && run.output.as_deref().is_some_and(|out| out.contains(text))
                {
                    return run;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn tablet_button_offers_start_and_cancel_before_running_the_latest_script() {
    let s = server().await;
    with_a_session(&s).await;
    s.install_button("echo original");
    let card = s
        .post_from_button_page(&format!("{BUTTON}/run"), "")
        .await
        .text()
        .await
        .unwrap();
    assert!(card.contains("Start sh and run"), "{card}");
    assert!(card.contains("Cancel"));
    s.post_from_button_page(&format!("{BUTTON}/cancel-start"), "")
        .await
        .error_for_status()
        .unwrap();
    assert!(!s.core.is_running("sh").await);
    assert!(s.core.button_run("sh", "tools", "check").is_none());
    s.post_from_button_page(&format!("{BUTTON}/run"), "").await;
    s.install_button("echo latest");
    s.post_from_button_page(&format!("{BUTTON}/start-and-run"), "")
        .await
        .error_for_status()
        .unwrap();
    let run = s.button_output("latest").await;
    s.core.stop_session("sh").await;
    let card = s
        .post_from_button_page(&format!("{BUTTON}/run"), "")
        .await
        .text()
        .await
        .unwrap();
    assert!(card.contains("Start sh and run"));
    let card = s
        .post_from_button_page(&format!("{BUTTON}/cancel-start"), "")
        .await
        .text()
        .await
        .unwrap();
    assert!(card.contains("latest"));
    assert_eq!(
        s.core.button_run("sh", "tools", "check").unwrap().id,
        run.id
    );
}

#[tokio::test]
async fn tablet_button_takes_an_interrupt_only_for_the_running_script() {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    s.install_button("echo started; sleep 30");
    s.post_from_button_page(&format!("{BUTTON}/run"), "").await;
    let id = s.running_button().await.id;
    let interrupt = format!("{BUTTON}/{id}/interrupt");
    let page = s.blocks_page(&s.signed_in_cookie(), BUTTON).await;
    assert!(
        page.contains(&format!(r#"hx-post="{interrupt}""#)),
        "{page}"
    );
    assert!(!page.contains("type=\"password\""));
    for path in [
        format!("/b/{id}"),
        format!("{BUTTON}/bad"),
        format!("/buttons/x/tools/check/{id}"),
        format!("/buttons/sh/x/check/{id}"),
        format!("/buttons/sh/tools/x/{id}"),
    ] {
        assert!(
            s.post_from_button_page(&format!("{path}/interrupt"), "")
                .await
                .status()
                .is_client_error()
        );
        assert_eq!(
            s.post_from_button_page(&format!("{path}/input"), "wrong")
                .await
                .status(),
            404
        );
    }
    let script = s._dir.path().join("sessions/sh/tools/check");
    let source = std::fs::read_to_string(&script).unwrap();
    std::fs::remove_file(&script).unwrap();
    let page = s.get_page(BUTTON).await;
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains(&interrupt));
    let other = s
        .core
        .add_my_block("sh", "echo other", "check", "")
        .unwrap();
    assert!(
        s.post_from_button_page(&format!("{BUTTON}/{}/interrupt", other.id), "")
            .await
            .status()
            .is_client_error()
    );
    assert!(s.core.agents_block_named("check").is_none());
    s.post_from_button_page(&interrupt, "")
        .await
        .error_for_status()
        .unwrap();
    s.button_output("started").await;

    std::fs::write(&script, source).unwrap();
    s.post_from_button_page(&format!("{BUTTON}/run"), "").await;
    let next = s.running_button().await;
    assert_ne!(next.id, id);
    assert!(
        s.post_from_button_page(&interrupt, "")
            .await
            .status()
            .is_client_error()
    );
    let response = s
        .post_from_button_page(&format!("{BUTTON}/{}/interrupt", next.id), "")
        .await;
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
}

impl Server {
    async fn get_page(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .header("cookie", self.signed_in_cookie())
            .send()
            .await
            .unwrap()
    }

    async fn plain_post(&self, path: &str, form: &[(&str, &str)]) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.base))
            .header("cookie", self.signed_in_cookie())
            .form(form)
            .send()
            .await
            .unwrap()
    }
}

const CHECK_SCRIPT: &str = "# Checks the disk\necho checked-output\n";

#[tokio::test]
async fn buttons_lists_each_button_by_name_with_run_and_a_link_to_its_page() {
    let s = server().await;
    with_a_session(&s).await;
    s.install_button(CHECK_SCRIPT);
    s.core.start_session("sh").await.unwrap();

    let list = s.get_page("/buttons").await.text().await.unwrap();
    assert!(
        list.contains(&format!(r#"<a href="{BUTTON}"><b>check</b></a>"#)),
        "{list}"
    );
    assert!(list.contains(&format!(r#"action="{BUTTON}/run""#)));
    assert!(list.contains(r#"id="button-sh~tools~check""#));
    assert!(!list.contains("Checks the disk"));

    let response = s
        .client
        .post(format!("{}{BUTTON}/run", s.base))
        .header("cookie", s.signed_in_cookie())
        .header("hx-request", "true")
        .send()
        .await
        .unwrap();
    let terminal = response.headers()["hx-redirect"].to_str().unwrap();
    assert!(
        terminal.starts_with("/sessions/sh/terminal?block="),
        "{terminal}"
    );
    assert!(terminal.ends_with("&back=%2Fbuttons"), "{terminal}");
    s.button_output("checked-output").await;
    let list = s.get_page("/buttons").await.text().await.unwrap();
    assert!(!list.contains("checked-output"));
    s.core.stop_session("sh").await;
}

#[tokio::test]
async fn a_button_page_shows_its_description_script_and_last_output() {
    let s = server().await;
    with_a_session(&s).await;
    s.install_button(CHECK_SCRIPT);
    s.core.start_session("sh").await.unwrap();
    s.post_from_button_page(&format!("{BUTTON}/run"), "").await;
    s.button_output("checked-output").await;

    let response = s.get_page(BUTTON).await;
    assert_eq!(response.status(), 200);
    let page = response.text().await.unwrap();

    assert!(page.contains("Checks the disk"), "{page}");
    assert!(page.contains("checked-output"));
    assert!(page.contains(r#"<pre class="out last-run""#));
    assert!(page.contains(r#"<a class="back" href="/buttons">← Buttons</a>"#));
    assert!(page.contains(r#"<input type="hidden" name="from" value="page">"#));
    s.core.stop_session("sh").await;
}

#[tokio::test]
async fn run_opens_the_terminal_which_leads_back_to_the_list_or_the_page_run_was_on() {
    let s = server().await;
    with_a_session(&s).await;
    s.install_button(CHECK_SCRIPT);
    s.core.start_session("sh").await.unwrap();

    let from_list = s.plain_post(&format!("{BUTTON}/run"), &[]).await;
    assert_eq!(from_list.status(), 303);
    let location = from_list.headers()["location"].to_str().unwrap();
    assert!(
        location.starts_with("/sessions/sh/terminal?block="),
        "{location}"
    );
    assert!(location.ends_with("&back=%2Fbuttons"), "{location}");
    s.button_output("checked-output").await;

    let from_page = s
        .plain_post(&format!("{BUTTON}/run"), &[("from", "page")])
        .await;
    assert_eq!(from_page.status(), 303);
    let location = from_page.headers()["location"].to_str().unwrap();
    assert!(
        location.ends_with("&back=%2Fbuttons%2Fsh%2Ftools%2Fcheck"),
        "{location}"
    );
    s.core.stop_session("sh").await;
}

#[tokio::test]
async fn an_unknown_button_page_answers_not_found_with_a_link_back_to_buttons() {
    let s = server().await;
    with_a_session(&s).await;
    s.install_button(CHECK_SCRIPT);

    let response = s.get_page("/buttons/sh/tools/missing").await;

    assert_eq!(response.status(), 404);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains(r#"<a class="back" href="/buttons">← Buttons</a>"#)
    );
}

#[tokio::test]
async fn an_old_notebook_url_redirects_to_buttons() {
    let s = server().await;

    for path in ["/n/buttons", "/n/buttons/events"] {
        let response = s.get_page(path).await;

        assert_eq!(response.status(), 303);
        assert_eq!(response.headers()["location"], "/buttons");
    }
}

#[tokio::test]
async fn a_form_posted_from_an_old_notebook_page_redirects_to_buttons() {
    let s = server().await;

    let response = s.plain_post("/n/buttons/block", &[]).await;

    assert_eq!(response.status(), 303);
    assert_eq!(response.headers()["location"], "/buttons");
}

#[tokio::test]
async fn an_unknown_url_answers_not_found_with_a_page_linking_back_to_buttons() {
    let s = server().await;

    let response = s.get_page("/sessoins").await;

    assert_eq!(response.status(), 404);
    assert!(response.text().await.unwrap().contains(
        r#"<p class="err mono">There is no page at <code>/sessoins</code>.</p><a class="back" href="/buttons">← Buttons</a>"#
    ));
}

impl Server {
    async fn wait_for_state(&self, id: &str, wanted: BlockState) -> Block {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let block = self.core.block(id).unwrap();
                if block.state == wanted {
                    return block;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn read_block(&self, name: &str) -> Value {
        Server::tool_text(
            &self
                .call_tool(
                    Some(&self.static_token),
                    "read_block",
                    json!({ "name": name }),
                )
                .await
                .1,
        )
    }

    fn propose(&self, name: &str, code: &str) -> Block {
        self.core
            .propose_block(
                "sh",
                code,
                "agent-a",
                &ai_dev::core::Explanation {
                    name,
                    description: "A check",
                    why: "To see",
                },
            )
            .unwrap()
    }
}

async fn server_with_a_running_shell() -> Server {
    let s = server().await;
    s.core
        .save_session(Session::from_preset("sh", Preset::Bash, "bash --norc", &[]))
        .unwrap();
    s.core.start_session("sh").await.unwrap();
    s
}

#[tokio::test]
async fn read_block_gives_the_columns_and_says_only_of_a_block_that_got_keys_that_the_owner_typed()
{
    let s = server_with_a_running_shell().await;
    let untouched = s.propose("untouched", "echo untouched");
    s.core
        .approve_run_and_release(&untouched.id, None, None)
        .unwrap();
    s.wait_for_state(&untouched.id, BlockState::Finished).await;
    let typed = s.propose("typed", "sleep 1; echo typed");
    s.core.approve_run(&typed.id, None, None).unwrap();
    s.wait_for_state(&typed.id, BlockState::Running).await;
    let page = s.core.open_terminal_page("sh");
    s.core.terminal_page_typed(page.id);
    s.core.terminal_page_sent_keys(page.id, b"y");
    s.wait_for_state(&typed.id, BlockState::Finished).await;
    s.core
        .decide_read(&typed.id, ReadDecision::Released)
        .unwrap();

    let untouched = s.read_block("untouched").await;
    let typed = s.read_block("typed").await;

    assert_eq!(untouched["columns"], 220);
    assert!(untouched.get("owner_typed_into_the_terminal").is_none());
    assert_eq!(typed["columns"], 220);
    assert_eq!(
        typed["owner_typed_into_the_terminal"],
        "the owner typed into the terminal while this block ran; what was typed may show in the output"
    );
}

#[tokio::test]
async fn run_opens_the_terminal_whose_popup_leads_back_to_the_page_run_was_tapped_on() {
    let s = server_with_a_running_shell().await;
    let block = s.propose("check", "echo checked");

    let response = s
        .client
        .post(format!("{}/b/{}/run", s.base, block.id))
        .header("cookie", s.signed_in_cookie())
        .header("hx-request", "true")
        .header("hx-current-url", format!("{}/n/ops?x=1", s.base))
        .form(&[("note", "")])
        .send()
        .await
        .unwrap();

    assert_eq!(
        response.headers()["hx-redirect"],
        format!(
            "/sessions/sh/terminal?block={}&back=%2Fn%2Fops%3Fx%3D1",
            block.id
        )
        .as_str()
    );
    s.wait_for_state(&block.id, BlockState::Finished).await;
    let popup = s
        .get_page(&format!(
            "/sessions/sh/terminal/ended?block={}&back=%2Fn%2Fops%3Fx%3D1",
            block.id
        ))
        .await
        .text()
        .await
        .unwrap();
    assert!(popup.contains(">Let agent read</button>"), "{popup}");
    assert!(popup.contains(">Keep hidden</button>"), "{popup}");
    assert!(popup.contains(r#"data-back="/n/ops?x=1""#), "{popup}");
    assert!(popup.contains(">Stay in the terminal</a>"), "{popup}");
}

#[tokio::test]
async fn the_popup_of_a_block_from_another_site_or_session_goes_back_to_its_own_page() {
    let s = server_with_a_running_shell().await;
    let block = s.propose("check", "echo checked");
    s.core.approve_run(&block.id, None, None).unwrap();
    s.wait_for_state(&block.id, BlockState::Finished).await;

    let popup = s
        .get_page(&format!(
            "/sessions/sh/terminal/ended?block={}&back=https%3A%2F%2Fevil.example%2F",
            block.id
        ))
        .await
        .text()
        .await
        .unwrap();
    let elsewhere = s
        .get_page(&format!(
            "/sessions/other/terminal/ended?block={}",
            block.id
        ))
        .await;

    assert!(
        popup.contains(&format!(r#"data-back="/b/{}""#, block.id)),
        "{popup}"
    );
    assert_eq!(elsewhere.status(), 204);
}

#[tokio::test]
async fn the_popup_of_a_block_whose_back_hides_a_host_behind_a_tab_goes_back_to_its_own_page() {
    let s = server_with_a_running_shell().await;
    let block = s.propose("check", "echo checked");
    s.core.approve_run(&block.id, None, None).unwrap();
    s.wait_for_state(&block.id, BlockState::Finished).await;

    let popup = s
        .get_page(&format!(
            "/sessions/sh/terminal/ended?block={}&back=%2F%09%2Fevil.example",
            block.id
        ))
        .await
        .text()
        .await
        .unwrap();

    assert!(
        popup.contains(&format!(r#"data-back="/b/{}""#, block.id)),
        "{popup}"
    );
}
