use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::web_authn::{
    AddVirtualAuthenticatorParams, AuthenticatorProtocol, AuthenticatorTransport, EnableParams,
    VirtualAuthenticatorOptions,
};
use chromiumoxide::page::ScreenshotParams;
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;

static ONE_BROWSER_AT_A_TIME: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(20);

struct Server {
    dir: TempDir,
    child: Child,
    socket: String,
    base: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Command::new("tmux")
            .args(["-L", &self.socket, "kill-server"])
            .output();
    }
}

fn on_path(program: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(program))
                .find(|p| p.exists())
        })
        .unwrap_or_else(|| panic!("{program} is not on PATH; run the tests in nix develop"))
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl Server {
    fn start() -> Server {
        let dir = tempfile::tempdir().unwrap();
        let port = free_port();
        let socket = format!("aidev-e2e-{port}");
        std::fs::write(dir.path().join("agent_token"), "e2e-agent-token").unwrap();
        let mut server = Server {
            child: Command::new(env!("CARGO_BIN_EXE_ai-dev"))
                .arg("serve")
                .env_clear()
                .envs(unit_environment(&dir, port, &socket))
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
            dir,
            socket,
            base: format!("http://localhost:{port}"),
        };
        server.wait_until_listening(port);
        server
    }

    fn wait_until_listening(&mut self, port: u16) {
        let deadline = Instant::now() + WAIT;
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "ai-dev exited at start"
            );
            assert!(Instant::now() < deadline, "ai-dev never listened on {port}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn enroll_code(&self) -> String {
        let port = self.base.rsplit(':').next().unwrap().parse().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ai-dev"))
            .arg("enroll")
            .env_clear()
            .envs(unit_environment(&self.dir, port, &self.socket))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }
}

fn unit_environment(dir: &TempDir, port: u16, socket: &str) -> Vec<(String, String)> {
    let tmux_dir = on_path("tmux").parent().unwrap().display().to_string();
    let coreutils_dir = on_path("cat").parent().unwrap().display().to_string();
    let home = std::env::var("HOME").unwrap();
    let user = std::env::var("USER").unwrap_or_default();
    vec![
        ("PATH".into(), format!("{tmux_dir}:{coreutils_dir}")),
        ("HOME".into(), home),
        ("USER".into(), user.clone()),
        ("LOGNAME".into(), user),
        ("AI_DEV_HOME".into(), dir.path().display().to_string()),
        ("AI_DEV_LISTEN".into(), format!("127.0.0.1:{port}")),
        ("AI_DEV_ORIGIN".into(), format!("http://localhost:{port}")),
        (
            "AI_DEV_AGENT_TOKEN_FILE".into(),
            dir.path().join("agent_token").display().to_string(),
        ),
        ("AI_DEV_TMUX_SOCKET".into(), socket.into()),
    ]
}

struct Ui {
    browser: Browser,
    page: Page,
    _profile: TempDir,
}

impl Ui {
    async fn launch() -> Ui {
        let profile = tempfile::tempdir().unwrap();
        let config = BrowserConfig::builder()
            .chrome_executable(on_path("chromium"))
            .new_headless_mode()
            .no_sandbox()
            .user_data_dir(profile.path())
            .window_size(1280, 900)
            .build()
            .unwrap();
        let (browser, mut handler) = Browser::launch(config).await.unwrap();
        tokio::spawn(async move { while handler.next().await.is_some() {} });
        let page = browser.new_page("about:blank").await.unwrap();
        page.execute(EnableParams::default()).await.unwrap();
        let mut authenticator = VirtualAuthenticatorOptions::new(
            AuthenticatorProtocol::Ctap2,
            AuthenticatorTransport::Internal,
        );
        authenticator.has_resident_key = Some(true);
        authenticator.has_user_verification = Some(true);
        authenticator.is_user_verified = Some(true);
        authenticator.automatic_presence_simulation = Some(true);
        page.execute(AddVirtualAuthenticatorParams::new(authenticator))
            .await
            .unwrap();
        Ui {
            browser,
            page,
            _profile: profile,
        }
    }

    async fn enroll(&self, server: &Server) {
        self.open(&server.url("/enroll")).await;
        self.type_into("#code", &server.enroll_code()).await;
        self.click("#go").await;
        self.wait_until(
            "enrolled and signed in",
            "location.pathname === '/' && !!document.querySelector('form[action=\"/notebooks\"]')",
        )
        .await;
    }

    async fn open(&self, url: &str) {
        self.page.goto(url).await.unwrap();
        self.page.wait_for_navigation().await.unwrap();
    }

    async fn click(&self, selector: &str) {
        self.wait_until(
            &format!("{selector} is there"),
            &format!("!!document.querySelector({selector:?})"),
        )
        .await;
        self.page
            .find_element(selector)
            .await
            .unwrap()
            .click()
            .await
            .unwrap();
    }

    async fn type_into(&self, selector: &str, text: &str) {
        self.click(selector).await;
        self.page
            .find_element(selector)
            .await
            .unwrap()
            .type_str(text)
            .await
            .unwrap();
    }

    async fn submit(&self, form: &str, fields: &[(&str, &str)]) {
        for (name, value) in fields {
            self.type_into(&format!("{form} [name={name}]"), value)
                .await;
        }
        self.click(&format!("{form} button")).await;
    }

    async fn type_at_end(&self, selector: &str, text: &str) {
        self.wait_until(
            &format!("{selector} is there"),
            &format!("!!document.querySelector({selector:?})"),
        )
        .await;
        let _: bool = self
            .eval(&format!(
                "(() => {{ const field = document.querySelector({selector:?}); field.focus(); \
                 field.setSelectionRange(field.value.length, field.value.length); return true; }})()"
            ))
            .await;
        self.page
            .find_element(selector)
            .await
            .unwrap()
            .type_str(text)
            .await
            .unwrap();
    }

    async fn value(&self, selector: &str) -> String {
        self.eval(&format!(
            "document.querySelector({selector:?})?.value ?? ''"
        ))
        .await
    }

    async fn fill(&self, selector: &str, text: &str) {
        self.wait_until(
            &format!("{selector} is there"),
            &format!("!!document.querySelector({selector:?})"),
        )
        .await;
        let _: bool = self
            .eval(&format!(
                "(() => {{ document.querySelector({selector:?}).value = {text:?}; return true; }})()"
            ))
            .await;
    }

    async fn post_from_the_page(&self, path: &str, form: &str) {
        let status: u16 = self
            .eval(&format!(
                "fetch({path:?}, {{ method: 'POST', headers: {{ 'content-type': 'application/x-www-form-urlencoded' }}, \
                 body: {form:?}, redirect: 'manual' }}).then(r => r.status)"
            ))
            .await;
        assert!(status < 400, "POST {path}: {status}");
    }

    async fn screenshot(&self, server: &Server, screen: &str) {
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("screenshots");
        std::fs::create_dir_all(&folder).unwrap();
        self.page
            .execute(SetDeviceMetricsOverrideParams::new(1280, 900, 1.0, false))
            .await
            .unwrap();
        self.replace_text_of_this_run(server).await;
        self.page
            .save_screenshot(
                ScreenshotParams::builder().full_page(true).build(),
                folder.join(format!("{screen}.png")),
            )
            .await
            .unwrap();
    }

    async fn replace_text_of_this_run(&self, server: &Server) {
        let data_dir = server.dir.path().display().to_string();
        let socket = &server.socket;
        let _: bool = self
            .eval(&format!(
                "(() => {{ const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT); \
                 while (walk.nextNode()) {{ const text = walk.currentNode; \
                 text.textContent = text.textContent.replaceAll({data_dir:?}, '/var/lib/ai-dev').replaceAll({socket:?}, 'ai-dev'); }} \
                 return true; }})()"
            ))
            .await;
    }

    async fn eval<T: serde::de::DeserializeOwned>(&self, expression: &str) -> T {
        self.page
            .evaluate(expression)
            .await
            .unwrap()
            .into_value()
            .unwrap()
    }

    async fn text(&self, selector: &str) -> String {
        self.eval(&format!(
            "document.querySelector({selector:?})?.innerText ?? ''"
        ))
        .await
    }

    async fn wait_until(&self, what: &str, condition: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let met = match self.page.evaluate(format!("!!({condition})")).await {
                Ok(result) => result.into_value::<bool>().unwrap_or(false),
                Err(_) => false,
            };
            if met {
                return;
            }
            if Instant::now() > deadline {
                let body: String = self.eval("document.body?.innerText ?? ''").await;
                panic!(
                    "waited {WAIT:?} for: {what}\npage {:?}:\n{body}",
                    self.page.url().await
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        if let Some(child) = self.browser.get_mut_child() {
            let _ = child.as_mut_inner().start_kill();
        }
    }
}

async fn signed_in() -> (Server, Ui) {
    let server = Server::start();
    let ui = Ui::launch().await;
    ui.enroll(&server).await;
    (server, ui)
}

async fn open_live_notebook(ui: &Ui, server: &Server, name: &str) {
    ui.open(&server.url("/")).await;
    ui.submit("form[action=\"/notebooks\"]", &[("name", name)])
        .await;
    ui.wait_until(
        "the notebook listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
    let _: bool = ui.eval("window.neverReloaded = true").await;
}

async fn assert_never_reloaded(ui: &Ui) {
    let same: bool = ui.eval("window.neverReloaded === true").await;
    assert!(same, "the page reloaded");
}

struct Explained<'a> {
    name: &'a str,
    description: &'a str,
    why: &'a str,
}

#[derive(Clone)]
struct Agent {
    client: reqwest::Client,
    url: String,
}

impl Agent {
    fn of(server: &Server) -> Agent {
        Agent {
            client: reqwest::Client::new(),
            url: server.url("/mcp"),
        }
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth("e2e-agent-token")
            .header("accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .send()
            .await
            .unwrap();
        let text = response.text().await.unwrap();
        let payload = text
            .lines()
            .find_map(|line| {
                line.strip_prefix("data: ")
                    .filter(|data| data.starts_with('{'))
            })
            .unwrap_or(&text);
        let reply: Value =
            serde_json::from_str(payload).unwrap_or_else(|_| panic!("{tool}: {text}"));
        let tool_text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool}: {reply}"));
        serde_json::from_str(tool_text).unwrap()
    }

    async fn join(&self, ui: &Ui, notebook: &str, name: &str) -> String {
        let pending = self
            .call(
                "join_notebook",
                json!({ "notebook": notebook, "agent": name }),
            )
            .await;
        let link = pending["approve_link"]
            .as_str()
            .unwrap_or_else(|| panic!("{pending}"));
        let join_id = link.rsplit("#join-").next().unwrap();
        ui.click(&format!("#join-{join_id} button.ok")).await;
        ui.wait_until(
            "the join is admitted",
            &format!("!document.getElementById('join-{join_id}')"),
        )
        .await;
        let joined = self
            .call(
                "join_notebook",
                json!({ "notebook": notebook, "agent": name }),
            )
            .await;
        joined["token"]
            .as_str()
            .unwrap_or_else(|| panic!("{joined}"))
            .to_string()
    }

    async fn propose(&self, token: &str, code: &str, why: &str) -> String {
        let name = format!("step-{}", ai_dev::model::short_id());
        let explained = Explained {
            name: &name,
            description: "Runs one step of the test.",
            why,
        };
        self.propose_explained(token, code, &explained).await
    }

    async fn propose_explained(
        &self,
        token: &str,
        code: &str,
        explained: &Explained<'_>,
    ) -> String {
        let proposed = self
            .call(
                "propose_block",
                json!({
                    "token": token,
                    "session": "sh",
                    "code": code,
                    "name": explained.name,
                    "description": explained.description,
                    "why": explained.why,
                }),
            )
            .await;
        proposed["block_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{proposed}"))
            .to_string()
    }

    async fn propose_one_off(&self, code: &str, explained: &Explained<'_>) -> String {
        let proposed = self
            .call(
                "propose_one_off_block",
                json!({
                    "agent": "agent-a",
                    "session": "sh",
                    "code": code,
                    "name": explained.name,
                    "description": explained.description,
                    "why": explained.why,
                }),
            )
            .await;
        proposed["block_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{proposed}"))
            .to_string()
    }
}

async fn create_bash_session(ui: &Ui, server: &Server, name: &str) {
    ui.open(&server.url("/sessions")).await;
    ui.submit("form[action=\"/sessions\"]", &[("name", name)])
        .await;
    ui.click(&format!("form[action=\"/sessions/{name}/start\"] button"))
        .await;
    ui.wait_until(
        &format!("{name} shows as running"),
        &format!("document.querySelector('form[action=\"/sessions/{name}/stop\"]')"),
    )
    .await;
}

#[tokio::test]
async fn a_session_started_under_the_units_path_keeps_running_while_notebooks_open() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;

    create_bash_session(&ui, &server, "sh").await;
    ui.open(&server.url("/")).await;
    ui.submit("form[action=\"/notebooks\"]", &[("name", "nb")])
        .await;
    ui.wait_until("the notebook opened", "location.pathname === '/n/nb'")
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    ui.open(&server.url("/sessions")).await;

    let listed = ui.text("form[action=\"/sessions/sh/stop\"]").await;
    assert!(
        !listed.is_empty(),
        "sh is not running: {}",
        ui.text("body").await
    );
}

struct Commands<'a> {
    preset: &'a str,
    start: &'a str,
    setup: &'a str,
}

async fn create_session_with_commands(
    ui: &Ui,
    server: &Server,
    name: &str,
    commands: &Commands<'_>,
) {
    ui.open(&server.url("/sessions")).await;
    ui.fill("#new [name=name]", name).await;
    ui.fill("#new [name=preset]", commands.preset).await;
    ui.fill("#new [name=start_command]", commands.start).await;
    ui.fill("#new [name=setup_commands]", commands.setup).await;
    ui.click("#new button").await;
    ui.wait_until(
        &format!("{name} is listed"),
        &format!("document.querySelector('{}')", settings_form(name)),
    )
    .await;
}

fn settings_form(session: &str) -> String {
    format!("form[action=\"/sessions/{session}/settings\"]")
}

async fn saved_commands(ui: &Ui, session: &str) -> (String, String) {
    let form = settings_form(session);
    (
        ui.value(&format!("{form} [name=start_command]")).await,
        ui.value(&format!("{form} [name=setup_commands]")).await,
    )
}

async fn wait_for_the_page_to_reload(ui: &Ui, what: &str) {
    ui.wait_until(
        what,
        "window.neverReloaded !== true && document.readyState === 'complete'",
    )
    .await;
}

#[tokio::test]
async fn a_saved_start_and_setup_show_after_a_reload_and_run_on_the_next_start() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let dir = server.dir.path();
    let start = format!("cd {}", dir.display());
    let form = settings_form("sh");
    assert_eq!(
        ui.text(&format!("{form} .commands .policy")).await,
        "start and setup apply on the next start"
    );

    ui.fill(&format!("{form} [name=start_command]"), &start)
        .await;
    ui.fill(
        &format!("{form} [name=setup_commands]"),
        "touch setup-one\ntouch setup-two",
    )
    .await;
    let _: bool = ui.eval("window.neverReloaded = true").await;
    ui.click(&format!("{form} button")).await;
    wait_for_the_page_to_reload(&ui, "the settings saved").await;
    ui.open(&server.url("/sessions")).await;

    assert_eq!(
        saved_commands(&ui, "sh").await,
        (start, "touch setup-one\ntouch setup-two".to_string())
    );
    assert!(!dir.join("setup-one").exists());

    ui.click("form[action=\"/sessions/sh/stop\"] button").await;
    ui.click("form[action=\"/sessions/sh/start\"] button").await;
    ui.wait_until(
        "sh runs again",
        "document.querySelector('form[action=\"/sessions/sh/stop\"]')",
    )
    .await;
    assert!(dir.join("setup-one").exists());
    assert!(dir.join("setup-two").exists());
}

#[tokio::test]
async fn copy_fills_new_session_from_a_session_and_creates_its_twin() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let commands = Commands {
        preset: "psql",
        start: "psql \"$TEST_DATABASE_URL\"",
        setup: "\\pset pager off\n\\timing on",
    };
    create_session_with_commands(&ui, &server, "sh", &commands).await;

    ui.click("form[method=get]:has(input[value=sh]) button")
        .await;
    ui.wait_until("the copy opened", "location.search === '?copy=sh'")
        .await;

    let at: String = ui.eval("location.pathname + location.search").await;
    assert_eq!(at, "/sessions?copy=sh");
    assert_eq!(ui.text("#new .policy").await, "copy of sh");
    assert_eq!(ui.value("#new [name=name]").await, "");
    let focused: String = ui.eval("document.activeElement.name ?? ''").await;
    assert_eq!(focused, "name");
    assert_eq!(ui.value("#new [name=preset]").await, "psql");
    assert_eq!(ui.value("#new [name=start_command]").await, commands.start);
    assert_eq!(ui.value("#new [name=setup_commands]").await, commands.setup);

    ui.type_into("#new [name=name]", "sh2").await;
    ui.click("#new button").await;
    ui.wait_until(
        "sh2 is listed",
        &format!("document.querySelector('{}')", settings_form("sh2")),
    )
    .await;

    assert_eq!(
        saved_commands(&ui, "sh2").await,
        (commands.start.to_string(), commands.setup.to_string())
    );
    assert_eq!(
        ui.text(".session:has(form[action=\"/sessions/sh2/settings\"]) .kind")
            .await,
        "preset psql"
    );
}

#[tokio::test]
async fn a_settings_post_without_start_and_setup_keeps_both() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let commands = Commands {
        preset: "bash",
        start: "cd /srv",
        setup: "set -o pipefail\nexport PAGER=cat",
    };
    create_session_with_commands(&ui, &server, "sh", &commands).await;

    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=auto&read_policy=auto&idle_minutes=30",
    )
    .await;
    ui.open(&server.url("/sessions")).await;

    assert_eq!(
        ui.value(&format!("{} [name=run_policy]", settings_form("sh")))
            .await,
        "auto"
    );
    assert_eq!(
        saved_commands(&ui, "sh").await,
        (commands.start.to_string(), commands.setup.to_string())
    );
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_sessions() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    create_session_with_commands(
        &ui,
        &server,
        "prod-iex",
        &Commands {
            preset: "iex",
            start: "kubectl --context prod -n shop exec -it deploy/shop -- bin/shop remote",
            setup: "alias Shop.Repo\nimport Ecto.Query",
        },
    )
    .await;

    ui.screenshot(&server, "sessions").await;

    ui.click("form[method=get]:has(input[value=prod-iex]) button")
        .await;
    ui.wait_until("the copy opened", "location.search === '?copy=prod-iex'")
        .await;
    ui.screenshot(&server, "sessions-copy").await;
}

#[tokio::test]
async fn the_page_terminal_draws_in_a_monospace_font() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;

    let widths: Value = ui
        .eval(
            "(() => { const rows = getComputedStyle(document.querySelector('.xterm-rows')); \
             const width = text => { const probe = document.createElement('span'); \
             probe.style.fontFamily = rows.fontFamily; probe.style.fontSize = rows.fontSize; \
             probe.style.whiteSpace = 'pre'; probe.textContent = text.repeat(20); document.body.append(probe); \
             const measured = probe.getBoundingClientRect().width; probe.remove(); return measured; }; \
             return { i: width('i'), w: width('W') }; })()",
        )
        .await;
    assert_eq!(
        widths["i"], widths["w"],
        "i and W differ in width: {widths}"
    );
}

async fn window_height(server: &Server) -> u64 {
    let output = tokio::process::Command::new("tmux")
        .args([
            "-L",
            &server.socket,
            "display",
            "-p",
            "-t",
            "=sh:",
            "#{window_height}",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "tmux display: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

const ROWS_FILL_THEIR_BOX: &str = "(() => { const box = document.getElementById('screen').getBoundingClientRect(); \
    const drawn = document.querySelector('.xterm-screen').getBoundingClientRect(); \
    const cell = drawn.height / document.querySelectorAll('.xterm-rows > div').length; \
    return drawn.height > 0 && drawn.bottom <= box.bottom && drawn.right <= box.right \
    && box.bottom - drawn.bottom < cell + 4.5; })()";

#[tokio::test]
async fn a_shorter_window_refits_the_terminal_whole_and_the_session_follows() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;

    for height in (500..=532).rev() {
        ui.page
            .execute(SetDeviceMetricsOverrideParams::new(390, height, 2.0, true))
            .await
            .unwrap();
        ui.wait_until(
            &format!("the rows fill their box in a window {height} high"),
            ROWS_FILL_THEIR_BOX,
        )
        .await;
    }
    let rows: u64 = ui
        .eval("document.querySelectorAll('.xterm-rows > div').length")
        .await;
    let below_the_status_line = rows - 1;
    let deadline = Instant::now() + WAIT;
    loop {
        let height = window_height(&server).await;
        if height == below_the_status_line {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the session stayed {height} rows, the page has {rows}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn typing_into_the_page_terminal_runs_in_the_session_and_its_output_shows_in_the_rows() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.wait_until(
        "the Terminal link",
        "!!document.querySelector('a[href=\"/sessions/sh/terminal\"][target=_blank]')",
    )
    .await;

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.click(".xterm").await;
    let keyboard = ui
        .page
        .find_element(".xterm-helper-textarea")
        .await
        .unwrap();
    keyboard.type_str("echo e2e-ok").await.unwrap();
    keyboard.press_key("Enter").await.unwrap();

    ui.wait_until(
        "e2e-ok on a row of its own",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trim() === 'e2e-ok')",
    )
    .await;
}

#[tokio::test]
async fn on_a_phone_the_key_row_sits_inside_the_window_below_the_terminal() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let phone = SetDeviceMetricsOverrideParams::new(390, 844, 2.0, true);
    ui.page.execute(phone).await.unwrap();

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;

    let layout: Value = ui
        .eval(
            "(() => { const keys = document.getElementById('keys').getBoundingClientRect(); \
             const xterm = document.querySelector('.xterm').getBoundingClientRect(); \
             return { window: innerHeight, page: document.documentElement.scrollHeight, \
             keys_top: keys.top, keys_bottom: keys.bottom, xterm_bottom: xterm.bottom }; })()",
        )
        .await;
    let at = |key: &str| layout[key].as_f64().unwrap();
    assert!(at("page") <= at("window"), "the page scrolls: {layout}");
    assert!(
        at("keys_bottom") <= at("window"),
        "the key row ends below the window: {layout}"
    );
    assert!(
        at("xterm_bottom") <= at("keys_top"),
        "the terminal covers the key row: {layout}"
    );
}

#[tokio::test]
async fn an_agent_that_rejoins_is_listed_once_and_its_old_token_stops_working() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    open_live_notebook(&ui, &server, "nb").await;

    let first = agent.join(&ui, "nb", "agent-a").await;
    let second = agent.join(&ui, "nb", "agent-a").await;

    ui.wait_until(
        "one row for agent-a",
        "document.querySelectorAll('#agents .admitted').length === 1",
    )
    .await;
    assert!(ui.text("#agents .admitted").await.contains("agent-a"));
    let refused = agent
        .call("list_variables", json!({ "token": first }))
        .await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap_or_default()
            .contains("token"),
        "{refused}"
    );
    let accepted = agent
        .call("list_variables", json!({ "token": second }))
        .await;
    assert!(accepted["variables"].is_array(), "{accepted}");
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn an_agent_block_runs_and_is_released_from_the_page_while_other_blocks_stream_in() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;

    let id = agent
        .propose(&token, "echo hello-from-$((40 + 2))", "to see the greeting")
        .await;
    let block = format!("#b-{id}");
    ui.wait_until(
        "the block shows its why",
        &format!(
            "document.querySelector('{block} .why')?.innerText.includes('to see the greeting')"
        ),
    )
    .await;
    let streaming = {
        let agent = agent.clone();
        let token = token.clone();
        tokio::spawn(async move {
            for n in 0..8 {
                agent
                    .propose(&token, &format!("echo filler-{n}"), "to keep the page busy")
                    .await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the output shows without a reload",
        &format!("document.querySelector('{block} pre.out')?.innerText.includes('hello-from-42')"),
    )
    .await;
    ui.click(&format!("{block} button.ok")).await;
    ui.wait_until(
        "the block says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText.includes('agent read')"),
    )
    .await;
    streaming.await.unwrap();
    ui.wait_until(
        "every filler block arrived",
        "document.querySelectorAll('#blocks .block.agent').length === 9",
    )
    .await;

    let read = agent
        .call("read_block", json!({ "token": token, "block_id": id }))
        .await;
    assert!(
        read["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("hello-from-42"),
        "{read}"
    );
    assert_eq!(read["why"], "to see the greeting");
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn text_typed_into_the_page_survives_updates_from_the_server() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose(&token, "echo first", "to see the first line")
        .await;
    let block = format!("#b-{id}");

    ui.type_at_end(&format!("{block} textarea[name=code]"), "-edited")
        .await;
    ui.type_into(&format!("{block} input[name=note]"), "kept note")
        .await;
    ui.type_at_end("#composer textarea[name=code]", "echo from-composer")
        .await;
    ui.type_into("#variables input[name=name]", "region").await;
    ui.type_into("#variables input[name=value]", "eu-1").await;
    agent
        .propose(&token, "echo second", "to see the second line")
        .await;
    ui.post_from_the_page("/n/nb/var", "name=zone&value=z1")
        .await;
    ui.post_from_the_page("/sessions", "name=other&preset=bash")
        .await;
    ui.wait_until("the updates reached the page", "(t => t.includes('zone') && t.includes('other'))(document.querySelector('#agents').innerText)")
        .await;
    ui.wait_until(
        "the second block arrived",
        "document.querySelectorAll('#blocks .block.agent').length === 2",
    )
    .await;

    assert_eq!(
        ui.value(&format!("{block} textarea[name=code]")).await,
        "echo first-edited"
    );
    assert_eq!(
        ui.value(&format!("{block} input[name=note]")).await,
        "kept note"
    );
    assert_eq!(
        ui.value("#composer textarea[name=code]").await,
        "echo from-composer"
    );
    assert_eq!(ui.value("#variables input[name=name]").await, "region");
    assert_eq!(ui.value("#variables input[name=value]").await, "eu-1");

    ui.click("#variables .row:last-child button").await;
    ui.wait_until("both variables are listed", "(t => t.includes('region') && t.includes('zone'))(document.querySelector('#variables table').innerText)")
        .await;
    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the edited code ran",
        &format!("document.querySelector('{block} pre.out')?.innerText.includes('first-edited')"),
    )
    .await;
    ui.click("#composer button.ok").await;
    ui.wait_until("the composed block ran", "[...document.querySelectorAll('#blocks .block.me pre.out')].some(o => o.innerText.includes('from-composer'))")
        .await;
    let read = agent
        .call("read_block", json!({ "token": token, "block_id": id }))
        .await;
    assert_eq!(read["edited_by_owner_from"], "echo first", "{read}");
    assert_eq!(read["note"], "kept note", "{read}");
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn run_on_a_stopped_session_offers_to_start_it_and_a_finished_block_runs_again() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    ui.click("form[action=\"/sessions/sh/stop\"] button").await;
    ui.wait_until(
        "sh shows as stopped",
        "document.querySelector('form[action=\"/sessions/sh/start\"]')",
    )
    .await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose(&token, "echo again-$((40 + 2))", "to run twice")
        .await;
    let block = format!("#b-{id}");
    ui.wait_until(
        "the block arrived",
        &format!("document.querySelector('{block} button.primary')"),
    )
    .await;

    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the block says the session is not running",
        &format!(
            "document.querySelector('{block} .stopped')?.innerText.includes('sh is not running')"
        ),
    )
    .await;
    assert!(
        ui.text(&format!("{block} .state"))
            .await
            .contains("proposed")
    );
    ui.click(&format!("{block} button[hx-post$=\"/start-and-run\"]"))
        .await;
    ui.wait_until(
        "the output shows",
        &format!("document.querySelector('{block} pre.out')?.innerText.includes('again-42')"),
    )
    .await;
    ui.click(&format!("{block} button.ok")).await;
    ui.wait_until(
        "the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText.includes('agent read')"),
    )
    .await;

    ui.click(&format!("{block} button[hx-post$=\"/rerun\"]"))
        .await;
    ui.wait_until(
        "the new output waits for read approval",
        &format!("document.querySelector('{block} .state')?.innerText.includes('waiting for read approval') && document.querySelector('{block} pre.out')?.innerText.includes('again-42')"),
    )
    .await;
    let read = agent
        .call("read_block", json!({ "token": token, "block_id": id }))
        .await;
    assert!(!read.to_string().contains("again-42"), "{read}");
    assert_never_reloaded(&ui).await;
}

const RUN_AND_LET_READ: &str = "button[hx-post$=\"/run-and-release\"]";

#[tokio::test]
async fn run_and_let_read_ends_with_the_agent_having_read_the_output() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose(&token, "echo one-click-$((40 + 2))", "to read it at once")
        .await;
    let block = format!("#b-{id}");

    ui.click(&format!("{block} {RUN_AND_LET_READ}")).await;
    ui.wait_until(
        "the badge says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText === 'ran · agent read'"),
    )
    .await;

    let read = agent
        .call("read_block", json!({ "token": token, "block_id": id }))
        .await;
    assert!(
        read["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("one-click-42"),
        "{read}"
    );
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn run_and_let_read_is_absent_under_an_auto_read_policy_and_on_my_own_block() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    ui.click("form[action=\"/sessions/sh/stop\"] button").await;
    ui.wait_until(
        "sh shows as stopped",
        "document.querySelector('form[action=\"/sessions/sh/start\"]')",
    )
    .await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent.propose(&token, "echo agents", "to compare").await;
    let block = format!("#b-{id}");
    ui.click("#composer textarea").await;
    ui.type_into("#composer textarea", "echo mine").await;
    ui.click("#composer button.ok").await;
    ui.wait_until(
        "my block waits for the stopped session",
        "document.querySelector('#blocks .block.me .stopped')",
    )
    .await;

    let on_the_agents_block: bool = ui
        .eval(&format!(
            "!!document.querySelector('{block} {RUN_AND_LET_READ}')"
        ))
        .await;
    let on_my_block: bool = ui
        .eval(&format!(
            "!!document.querySelector('#blocks .block.me {RUN_AND_LET_READ}')"
        ))
        .await;
    assert!(on_the_agents_block);
    assert!(!on_my_block);

    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=ask&read_policy=auto&idle_minutes=30",
    )
    .await;
    ui.wait_until(
        "the agent's block drops the button under an auto read policy",
        &format!(
            "document.querySelector('{block} button.primary') && !document.querySelector('{block} {RUN_AND_LET_READ}')"
        ),
    )
    .await;
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn a_running_block_takes_hidden_input_from_the_page_and_can_be_interrupted() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let asks = r#"perl -MPOSIX -e '$t = POSIX::Termios->new; $t->getattr(0); $t->setlflag($t->getlflag & ~ECHO); $t->setattr(0, TCSAFLUSH); print "password: "; $p = <STDIN>; chomp $p; print "\ngot ", length($p), " characters\n"'"#;
    let first = agent.propose(&token, asks, "needs a password").await;
    let second = agent.propose(&token, asks, "needs a password again").await;
    let (first, second) = (format!("#b-{first}"), format!("#b-{second}"));
    ui.wait_until(
        "the blocks arrived",
        &format!("document.querySelector('{second} button.primary')"),
    )
    .await;

    ui.click(&format!("{first} button.primary")).await;
    ui.wait_until(
        "the prompt shows",
        &format!("document.querySelector('{first} pre.out')?.innerText.includes('password:')"),
    )
    .await;
    ui.type_at_end(
        &format!("{first} input[type=password]"),
        "correct horse battery",
    )
    .await;
    ui.click(&format!("{first} form button[type=submit]")).await;
    ui.wait_until(
        "the block finished with the value hidden",
        &format!("document.querySelector('{first} pre.out')?.innerText.includes('got 21 characters') && document.querySelector('{first} pre.out').innerText.includes('hidden input sent')"),
    )
    .await;
    assert!(!ui.text(&first).await.contains("correct horse"));

    ui.click(&format!("{second} button.primary")).await;
    ui.wait_until(
        "the second prompt shows",
        &format!("document.querySelector('{second} pre.out')?.innerText.includes('password:')"),
    )
    .await;
    ui.click(&format!("{second} button[hx-post$=\"/interrupt\"]"))
        .await;
    ui.wait_until("the interrupted block ended", &format!("document.querySelector('{second} .state')?.innerText.includes('waiting for read approval')")).await;
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn a_long_unbroken_output_line_does_not_widen_the_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose(&token, "printf '%0300d\\n' 0", "prints one long line")
        .await;
    let block = format!("#b-{id}");

    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the long line shows",
        &format!("document.querySelector('{block} pre.out')?.innerText.includes('0'.repeat(300))"),
    )
    .await;

    for (width, height, mobile) in [(1280, 900, false), (390, 844, true)] {
        ui.page
            .execute(SetDeviceMetricsOverrideParams::new(
                width, height, 2.0, mobile,
            ))
            .await
            .unwrap();
        let widths: Value = ui
            .eval("({ page: document.documentElement.scrollWidth, window: window.innerWidth })")
            .await;
        assert!(
            widths["page"].as_u64().unwrap() <= widths["window"].as_u64().unwrap(),
            "at {width} px the page scrolls sideways: {widths}"
        );
    }
}

fn shown(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.checkVisibility() === true")
}

fn hidden(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.checkVisibility() === false")
}

fn opened(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.open === true")
}

fn closed(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.open === false")
}

async fn reload_live_notebook(ui: &Ui) {
    ui.page.reload().await.unwrap();
    ui.page.wait_for_navigation().await.unwrap();
    ui.wait_until(
        "the reloaded notebook listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
}

#[tokio::test]
async fn a_folded_output_stays_folded_while_the_block_prints_and_after_a_reload() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose(
            &token,
            "echo tick-1; sleep 2; echo tick-2; sleep 2; echo tick-3",
            "prints slowly",
        )
        .await;
    let block = format!("#b-{id}");
    let output = format!("{block} details[data-fold=output]");

    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the output so far shows, open",
        &format!(
            "{} && document.querySelector('{block} pre.out').textContent.includes('tick-1')",
            opened(&output)
        ),
    )
    .await;
    ui.click(&format!("{output} > summary")).await;
    ui.wait_until("the output folds", &closed(&output)).await;
    ui.wait_until(
        "the block printed more and ended",
        &format!(
            "document.querySelector('{block} pre.out')?.textContent.includes('tick-3') \
             && document.querySelector('{block} .state')?.innerText.includes('waiting for read approval')"
        ),
    )
    .await;
    ui.wait_until("the output is still folded", &closed(&output))
        .await;

    reload_live_notebook(&ui).await;
    ui.wait_until("the output is folded after a reload", &closed(&output))
        .await;
}

#[tokio::test]
async fn a_whole_folded_block_keeps_let_agent_read_in_view_and_it_works() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent.propose(&token, "echo read-me", "to read it").await;
    let block = format!("#b-{id}");

    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the block waits for read approval",
        &format!("document.querySelector('{block} .state')?.innerText.includes('waiting for read approval')"),
    )
    .await;
    ui.click(&format!("{block} button.bfold")).await;
    ui.wait_until(
        "the block folds to its head, its description and the decision",
        &format!(
            "{} && {} && {} && {}",
            hidden(&format!("{block} pre.out")),
            hidden(&format!("{block} .why")),
            shown(&format!("{block} .what")),
            shown(&format!("{block} .decide button.ok"))
        ),
    )
    .await;
    ui.click(&format!("{block} .decide button.ok")).await;
    ui.wait_until(
        "the agent read it and the block stays folded",
        &format!(
            "document.querySelector('{block} .state')?.innerText.includes('agent read') \
             && document.querySelector('{block}').classList.contains('shut')"
        ),
    )
    .await;
    let read = agent
        .call("read_block", json!({ "token": token, "block_id": id }))
        .await;
    assert!(
        read["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("read-me"),
        "{read}"
    );
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
async fn fold_all_leaves_a_proposed_block_open_and_unfold_all_opens_a_long_output() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let long = format!(
        "#b-{}",
        agent
            .propose(&token, "seq 1 15", "prints fifteen lines")
            .await
    );
    ui.click(&format!("{long} button.primary")).await;
    let long_output = format!("{long} details[data-fold=output]");
    ui.wait_until(
        "the long output ended folded",
        &format!(
            "{} && document.querySelector('{long} .state')?.innerText.includes('waiting for read approval')",
            closed(&long_output)
        ),
    )
    .await;
    let proposed = format!(
        "#b-{}",
        agent.propose(&token, "echo later", "runs later").await
    );
    ui.wait_until(
        "the proposed block arrived",
        &shown(&format!("{proposed} textarea")),
    )
    .await;

    ui.click(".foldall [data-all=shut]").await;
    ui.wait_until(
        "the ran block folds and the proposed one stays open",
        &format!(
            "document.querySelector('{long}').classList.contains('shut') \
             && !document.querySelector('{proposed}').classList.contains('shut') && {}",
            shown(&format!("{proposed} textarea"))
        ),
    )
    .await;

    ui.click(".foldall [data-all=open]").await;
    ui.wait_until(
        "the ran block and its long output open",
        &format!(
            "!document.querySelector('{long}').classList.contains('shut') && {} && {}",
            opened(&long_output),
            shown(&format!("{long} pre.out"))
        ),
    )
    .await;
}

#[tokio::test]
async fn fold_all_folds_a_block_from_the_notebook_file_and_it_stays_folded_after_a_reload() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    std::fs::write(
        server.dir.path().join("notebooks").join("nb.md"),
        "# nb\n\nDescription: Greets from the file.\n```sh session=sh author=human id=fromfile\necho from-file\n```\n",
    )
    .unwrap();
    open_live_notebook(&ui, &server, "nb").await;
    let saved = "#b-fromfile";
    ui.wait_until(
        "the saved block shows",
        &shown(&format!("{saved} textarea")),
    )
    .await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let proposed = format!(
        "#b-{}",
        agent.propose(&token, "echo later", "runs later").await
    );
    ui.wait_until(
        "the proposed block arrived",
        &shown(&format!("{proposed} textarea")),
    )
    .await;

    ui.click(".foldall [data-all=shut]").await;
    let saved_folded = format!(
        "document.querySelector('{saved}').classList.contains('shut') && {} && {} && {}",
        shown(&format!("{saved} .what")),
        hidden(&format!("{saved} textarea")),
        hidden(&format!("{saved} .actions"))
    );
    ui.wait_until(
        "the saved block folds to its head and description and the proposed one stays open",
        &format!(
            "{saved_folded} && !document.querySelector('{proposed}').classList.contains('shut') && {}",
            shown(&format!("{proposed} textarea"))
        ),
    )
    .await;

    reload_live_notebook(&ui).await;
    ui.wait_until("the saved block is folded after a reload", &saved_folded)
        .await;

    ui.click(".foldall [data-all=open]").await;
    ui.wait_until(
        "the saved block opens",
        &format!(
            "!document.querySelector('{saved}').classList.contains('shut') && {}",
            shown(&format!("{saved} textarea"))
        ),
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_folded_blocks() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let shut = format!(
        "#b-{}",
        agent
            .propose_explained(
                &token,
                "echo disk-$((40 + 2))-percent-full",
                &Explained {
                    name: "disk-usage",
                    description: "Prints how full the disk is.",
                    why: "to see how full the disk is",
                },
            )
            .await
    );
    let long = format!(
        "#b-{}",
        agent
            .propose_explained(
                &token,
                "for n in $(seq 1 14); do echo \"payouts worker-$n stuck\"; done",
                &Explained {
                    name: "stuck-jobs",
                    description: "Lists the stuck jobs, one per line.",
                    why: "the payout queue stopped draining",
                },
            )
            .await
    );
    let proposed = format!(
        "#b-{}",
        agent
            .propose_explained(
                &token,
                "echo resumed",
                &Explained {
                    name: "resume-queue",
                    description: "Resumes the payouts queue.",
                    why: "the queue is paused",
                },
            )
            .await
    );
    for block in [&shut, &long] {
        ui.click(&format!("{block} button.primary")).await;
        ui.wait_until(
            "the block waits for read approval",
            &format!("document.querySelector('{block} .state')?.innerText.includes('waiting for read approval')"),
        )
        .await;
    }
    ui.click(&format!("{shut} button.bfold")).await;
    ui.wait_until(
        "the first block folds whole, the long output starts folded",
        &format!(
            "document.querySelector('{shut}').classList.contains('shut') && {} && {}",
            closed(&format!("{long} details[data-fold=output]")),
            shown(&format!("{proposed} textarea"))
        ),
    )
    .await;
    ui.screenshot(&server, "notebook-folded").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_a_block_waiting_at_a_full_screen_prompt() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose_explained(
            &token,
            r#"echo initializing; printf '\033[?1049h\033[5;10H┌───────────────────────────────┐\033[6;10H│ Please enter the passphrase   │\033[7;10H│ Passphrase: ________________  │\033[8;10H│      <OK>         <Cancel>    │\033[9;10H└───────────────────────────────┘'; read -rs answer; printf '\033[?1049l'"#,
            &Explained {
                name: "decrypt-state",
                description: "Asks for the passphrase in a full-screen dialog, then decrypts.",
                why: "decrypts the state",
            },
        )
        .await;
    let block = format!("#b-{id}");

    ui.click(&format!("{block} button.primary")).await;
    ui.wait_until(
        "the block shows the prompt's screen",
        &format!("document.querySelector('{block} pre.out')?.innerText.includes('Passphrase: ')"),
    )
    .await;
    ui.screenshot(&server, "notebook-full-screen-prompt").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_an_agent_block_run_and_let_read() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_notebook(&ui, &server, "nb").await;
    let token = agent.join(&ui, "nb", "agent-a").await;
    let id = agent
        .propose_explained(
            &token,
            "echo checking-the-disk; sleep 3; echo disk-$((40 + 2))-percent-full",
            &Explained {
                name: "disk-usage",
                description: "Prints how full the disk is.",
                why: "to see how full the disk is",
            },
        )
        .await;
    let block = format!("#b-{id}");

    ui.wait_until(
        "the proposed block shows its buttons",
        &format!("document.querySelector('{block} {RUN_AND_LET_READ}')"),
    )
    .await;
    ui.screenshot(&server, "notebook-agent-block-proposed")
        .await;

    ui.click(&format!("{block} {RUN_AND_LET_READ}")).await;
    ui.wait_until(
        "the running block shows its output so far and says the agent reads when done",
        &format!("document.querySelector('{block} .state')?.innerText === 'running · agent reads when done' \
                  && document.querySelector('{block} pre.out')?.innerText.includes('checking-the-disk')"),
    )
    .await;
    ui.screenshot(&server, "notebook-agent-reads-when-done")
        .await;

    ui.wait_until(
        "the block says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText === 'ran · agent read'"),
    )
    .await;
    ui.screenshot(&server, "notebook-agent-read").await;
}

async fn open_live_one_off_page(ui: &Ui, server: &Server) {
    ui.open(&server.url("/one-off")).await;
    ui.wait_until(
        "the one-off page listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
    let _: bool = ui.eval("window.neverReloaded = true").await;
}

struct RerunAskOnTop {
    asked: String,
    newer: String,
}

async fn a_one_off_block_run_read_and_asked_to_run_again(ui: &Ui, agent: &Agent) -> RerunAskOnTop {
    let asked = agent
        .propose_one_off(
            "echo disk-$((40 + 2))-percent-full",
            &Explained {
                name: "disk-usage",
                description: "Prints how full the disk is.",
                why: "to see how full the disk is",
            },
        )
        .await;
    let block = format!("#b-{asked}");
    ui.click(&format!("{block} {RUN_AND_LET_READ}")).await;
    ui.wait_until(
        "the block says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText === 'ran · agent read'"),
    )
    .await;
    let newer = agent
        .propose_one_off(
            "uptime",
            &Explained {
                name: "load",
                description: "Prints the load.",
                why: "to see the load",
            },
        )
        .await;
    ui.wait_until(
        "the newer block shows at the top",
        &format!("document.getElementById('blocks').firstElementChild?.id === 'b-{newer}'"),
    )
    .await;
    agent
        .call(
            "rerun_one_off_block",
            json!({ "agent": "agent-a", "name": "disk-usage", "why": "to see if it filled up" }),
        )
        .await;
    ui.wait_until(
        "the asked block moves to the top and shows the ask above its last output",
        &format!(
            "document.getElementById('blocks').firstElementChild?.id === 'b-{asked}' \
             && document.querySelector('{block} .state')?.innerText === 'asks to run again' \
             && document.querySelector('{block} .why')?.innerText === 'Why (run again): to see if it filled up' \
             && document.querySelector('{block} pre.out')?.innerText.includes('disk-42-percent-full')"
        ),
    )
    .await;
    RerunAskOnTop { asked, newer }
}

#[tokio::test]
async fn a_one_off_block_asked_to_run_again_moves_to_the_top_live_and_reject_puts_it_back() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_one_off_page(&ui, &server).await;

    let RerunAskOnTop { asked, newer } =
        a_one_off_block_run_read_and_asked_to_run_again(&ui, &agent).await;
    ui.click(&format!("#b-{asked} button.no")).await;

    ui.wait_until(
        "the block is back to ran below the newer one, its output kept",
        &format!(
            "document.querySelector('#b-{asked} .state')?.innerText === 'ran · agent read' \
             && document.querySelector('#b-{asked} pre.out')?.innerText.includes('disk-42-percent-full') \
             && [...document.querySelectorAll('#blocks > .block')].map(b => b.id).join() === 'b-{newer},b-{asked}'"
        ),
    )
    .await;
    let read = agent
        .call("read_one_off_block", json!({ "name": "disk-usage" }))
        .await;
    assert_eq!(
        read["output"]["text"].as_str().unwrap_or_default().trim(),
        "disk-42-percent-full",
        "{read}"
    );
    assert_never_reloaded(&ui).await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_one_off() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_one_off_page(&ui, &server).await;

    a_one_off_block_run_read_and_asked_to_run_again(&ui, &agent).await;

    ui.screenshot(&server, "one-off").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_one_off_rejected() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    open_live_one_off_page(&ui, &server).await;
    let rejected = agent
        .propose_one_off(
            "psql -c 'select count(*) from orders'",
            &Explained {
                name: "orders",
                description: "Counts the orders.",
                why: "to see how many orders came in",
            },
        )
        .await;
    let block = format!("#b-{rejected}");

    ui.type_into(&format!("{block} input[name=note]"), "use the prod session")
        .await;
    ui.click(&format!("{block} button.no")).await;
    ui.wait_until(
        "the block stays on the page, marked rejected, with its reason",
        &format!(
            "document.querySelector('{block}')?.classList.contains('rejected') \
             && document.querySelector('{block} .state')?.innerText === 'rejected' \
             && document.querySelector('{block} .reason')?.innerText === 'Note to the agent: use the prod session'"
        ),
    )
    .await;

    ui.screenshot(&server, "one-off-rejected").await;
}

#[tokio::test]
async fn sign_in_returns_only_to_local_links() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    for (path, target) in [
        ("/sessions?from=link", "/sessions?from=link"),
        ("/login?next=//example.com", "/"),
    ] {
        ui.post_from_the_page("/logout", "").await;
        ui.open(&server.url(path)).await;
        ui.click("#go").await;
        ui.wait_until(
            "signed in at the local address",
            &format!("location.href === {:?}", server.url(target)),
        )
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn screenshots_of_buttons() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let folder = server.dir.path().join("buttons/sh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("hello"), "# Says hello\necho hello\n").unwrap();
    std::fs::write(folder.join("disk.sh"), "# Show free disk space\ndf -h .\n").unwrap();
    ui.open(&server.url("/buttons")).await;
    ui.click("form[action='/buttons/sh/hello/run'] button")
        .await;
    ui.wait_until(
        "button output",
        "document.querySelector('pre.out')?.textContent === 'hello'",
    )
    .await;
    ui.click("#button-sh--hello summary").await;
    ui.screenshot(&server, "buttons").await;
}
