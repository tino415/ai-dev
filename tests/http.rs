use std::sync::Arc;

use ai_dev::auth::Auth;
use ai_dev::core::{Core, JoinOutcome};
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
            .post(format!("{}/n/nb/block", self.base))
            .header("cookie", cookie)
            .header("hx-request", "true")
            .form(form)
            .send()
            .await
            .unwrap()
    }

    async fn notebook_page(&self, cookie: &str) -> String {
        self.client
            .get(format!("{}/n/nb", self.base))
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
        "/b/x/input",
        "/b/x/interrupt",
        "/joins/x/approve",
        "/proposals/x/start",
        "/sessions/x/start",
        "/n/x/tokens/y/revoke",
        "/one-off/block",
        "/one-off/profile",
        "/one-off/sessions/x/start",
        "/one-off/sessions/x/stop",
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
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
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
            "propose_one_off_block",
            json!({ "agent": "agent-a", "session": "sh", "code": "echo load-$((40 + 2))", "name": "load", "description": "Prints the load.", "why": "to see the load" }),
        ),
        ("read_one_off_block", json!({ "name": "load" })),
        (
            "rerun_one_off_block",
            json!({ "agent": "agent-a", "name": "load", "why": "to see it again" }),
        ),
    ]
}

#[tokio::test]
async fn read_one_off_block_returns_the_output_only_after_let_agent_read() {
    let s = server().await;
    s.core
        .save_session(SessionDef::from_preset(
            "sh",
            Preset::Bash,
            "bash --norc",
            &[],
        ))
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
    assert!(
        proposed["link"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/one-off#b-{id}")),
        "{proposed}"
    );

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
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
    s.core
        .add_my_one_off_block("sh", "psql postgres://admin:pw@db", "load", "")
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
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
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
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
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
        "the owner rejected one-off block load: use the prod session"
    );
}

#[tokio::test]
async fn a_one_off_block_the_owner_removed_reads_as_removed_and_cannot_be_rerun() {
    let s = server().await;
    s.core
        .save_session(SessionDef::from_preset(
            "sh",
            Preset::Bash,
            "bash --norc",
            &[],
        ))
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
        "no kept one-off block is named load: the owner removed it, or it dropped as the oldest of the last 100"
    );
}

#[tokio::test]
async fn without_the_notebook_token_an_agent_cannot_propose_or_read() {
    let s = server().await;
    s.core.create_notebook("nb").unwrap();
    s.core
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();

    for (tool, args) in [
        (
            "propose_block",
            json!({ "token": "bogus", "session": "sh", "code": "ls", "name": "files", "description": "Lists the files.", "why": "to list" }),
        ),
        ("read_block", json!({ "token": "bogus", "block_id": "x" })),
        ("list_variables", json!({ "token": "bogus" })),
        (
            "propose_session",
            json!({ "token": "bogus", "name": "s2", "preset": "bash", "why": "to compare" }),
        ),
    ] {
        let (status, reply) = s.call_tool(Some(&s.static_token), tool, args).await;
        assert_eq!(status, 200, "{tool}: {reply}");
        assert!(
            Server::tool_text(&reply)["error"]
                .as_str()
                .unwrap()
                .contains("token"),
            "{tool}"
        );
    }
    assert!(s.core.blocks("nb").is_empty());
}

#[tokio::test]
async fn joined_agent_proposes_and_reads_through_mcp_and_a_revoked_token_stops_working() {
    let s = server().await;
    s.core.create_notebook("nb").unwrap();
    s.core
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();

    let (_, join) = s
        .call_tool(
            Some(&s.static_token),
            "join_notebook",
            json!({ "notebook": "nb", "agent": "agent-a" }),
        )
        .await;
    assert!(
        Server::tool_text(&join)["approve_link"]
            .as_str()
            .unwrap()
            .contains("/n/nb#join-")
    );
    let join_id = s.core.pending_joins("nb")[0].id.clone();
    s.core.approve_join(&join_id).unwrap();
    let (_, joined) = s
        .call_tool(
            Some(&s.static_token),
            "join_notebook",
            json!({ "notebook": "nb", "agent": "agent-a" }),
        )
        .await;
    let token = Server::tool_text(&joined)["token"]
        .as_str()
        .unwrap()
        .to_string();

    let (_, proposed) = s
        .call_tool(
            Some(&s.static_token),
            "propose_block",
            json!({ "token": token, "session": "sh", "code": "ls", "name": "files", "description": "Lists the files.", "why": "to see the files" }),
        )
        .await;
    let view = Server::tool_text(&proposed);
    assert_eq!(view["state"], "pending");
    assert_eq!(view["why"], "to see the files");
    assert_eq!(view["output"], Value::Null);
    let block_id = view["block_id"].as_str().unwrap().to_string();
    assert_eq!(s.core.block(&block_id).unwrap().author, "agent-a");

    let (_, read) = s
        .call_tool(
            Some(&s.static_token),
            "read_block",
            json!({ "token": token, "block_id": block_id }),
        )
        .await;
    let read = Server::tool_text(&read);
    assert_eq!(
        (&read["name"], &read["description"]),
        (&json!("files"), &json!("Lists the files."))
    );

    let token_id = s.core.notebook("nb").unwrap().tokens[0].id.clone();
    s.core.revoke_token("nb", &token_id).unwrap();
    let (_, after) = s
        .call_tool(
            Some(&s.static_token),
            "read_block",
            json!({ "token": token, "block_id": block_id }),
        )
        .await;
    assert!(
        Server::tool_text(&after)["error"]
            .as_str()
            .unwrap()
            .contains("token")
    );
}

async fn notebook_with_a_session(s: &Server) {
    s.core.create_notebook("nb").unwrap();
    s.core
        .save_session(SessionDef::from_preset("sh", Preset::Bash, "", &[]))
        .unwrap();
}

#[tokio::test]
async fn a_block_of_mine_posted_with_a_name_and_a_description_shows_both_on_the_page() {
    let s = server().await;
    notebook_with_a_session(&s).await;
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
    let page = s.notebook_page(&cookie).await;
    assert!(
        page.contains(
            "<div class=\"bhead\"><button type=\"button\" class=\"bfold\" title=\"fold the block\" aria-expanded=\"true\"></button><b class=\"bname\">data-disk</b><span class=\"who\">me</span>"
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
    notebook_with_a_session(&s).await;
    let cookie = s.signed_in_cookie();
    let proposed = s.core.add_block("nb", "sh", "ls", "agent-a").unwrap();

    let page = s.notebook_page(&cookie).await;
    let start = page.find(&format!("id=\"b-{}\"", proposed.id)).unwrap();
    let end = page.find("id=\"composer\"").unwrap();
    let block = &page[start..end];
    assert!(block.contains(">ls</textarea>"), "{block}");
    assert!(!block.contains("<details"), "{block}");
    assert!(!block.contains("bfold"), "{block}");
}

#[tokio::test]
async fn a_block_of_mine_posted_under_a_taken_name_adds_no_block() {
    let s = server().await;
    notebook_with_a_session(&s).await;
    let cookie = s.signed_in_cookie();
    let form = [("session", "sh"), ("code", "uptime"), ("name", "load")];
    s.add_my_block(&cookie, &form).await;

    let refused = s.add_my_block(&cookie, &form).await;

    assert_eq!(refused.status(), 400);
    assert_eq!(
        refused.text().await.unwrap(),
        "name load is taken in this notebook, pick another"
    );
    assert_eq!(s.core.blocks("nb").len(), 1);
}

#[tokio::test]
async fn secret_values_never_reach_list_variables() {
    let s = server().await;
    s.core.create_notebook("nb").unwrap();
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
    s.core
        .set_notebook_profile("nb", Some("prod".into()))
        .unwrap();
    s.core.request_join("nb", "agent-a").unwrap();
    s.core
        .approve_join(&s.core.pending_joins("nb")[0].id)
        .unwrap();
    let JoinOutcome::Token(token) = s.core.request_join("nb", "agent-a").unwrap() else {
        panic!()
    };

    let (_, reply) = s
        .call_tool(
            Some(&s.static_token),
            "list_variables",
            json!({ "token": token }),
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
                "params": { "name": "list_notebooks", "arguments": {} }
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
