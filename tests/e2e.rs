use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::browser::{
    PermissionDescriptor, PermissionSetting, SetPermissionParams,
};
use chromiumoxide::cdp::browser_protocol::emulation::{
    SetDeviceMetricsOverrideParams, SetFocusEmulationEnabledParams, SetTouchEmulationEnabledParams,
    SetUserAgentOverrideParams,
};
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType,
    DispatchTouchEventParams, DispatchTouchEventReturns, DispatchTouchEventType,
    ImeSetCompositionParams, InsertTextParams, MouseButton, TouchPoint,
};
use chromiumoxide::cdp::browser_protocol::web_authn::{
    AddVirtualAuthenticatorParams, AuthenticatorProtocol, AuthenticatorTransport, EnableParams,
    VirtualAuthenticatorOptions,
};
use chromiumoxide::page::ScreenshotParams;
use chromiumoxide::types::MethodId;
use chromiumoxide::{Browser, BrowserConfig, Command as BrowserCommand, Method, Page};
use futures::StreamExt;
use serde_json::{Value, json};
use tempfile::TempDir;

static ONE_BROWSER_AT_A_TIME: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(20);
const SERVER_OUTPUT: &str = "server-output.log";
const RECORD_POLICY_VIOLATIONS: &str = "document.addEventListener('securitypolicyviolation', event => { \
     const seen = JSON.parse(localStorage.getItem('policy-violations') ?? '[]'); \
     seen.push(`${event.violatedDirective} ${event.blockedURI} on ${location.pathname}`); \
     localStorage.setItem('policy-violations', JSON.stringify(seen)); })";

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
            child: serve(&dir, port, &socket),
            dir,
            socket,
            base: format!("http://localhost:{port}"),
        };
        server.wait_until_listening(port);
        server
    }

    fn restart(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        let port = self.port();
        self.child = serve(&self.dir, port, &self.socket);
        self.wait_until_listening(port);
    }

    fn port(&self) -> u16 {
        self.base.rsplit(':').next().unwrap().parse().unwrap()
    }

    fn wait_until_listening(&mut self, port: u16) {
        let deadline = Instant::now() + WAIT;
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "ai-dev exited at start:\n{}",
                std::fs::read_to_string(self.dir.path().join(SERVER_OUTPUT)).unwrap()
            );
            assert!(Instant::now() < deadline, "ai-dev never listened on {port}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn enroll_code(&self) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_ai-dev"))
            .arg("enroll")
            .env_clear()
            .envs(unit_environment(&self.dir, self.port(), &self.socket))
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

fn serve(dir: &TempDir, port: u16, socket: &str) -> Child {
    let output = std::fs::File::create(dir.path().join(SERVER_OUTPUT)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_ai-dev"))
        .arg("serve")
        .env_clear()
        .envs(unit_environment(dir, port, socket))
        .stdout(output.try_clone().unwrap())
        .stderr(output)
        .spawn()
        .unwrap()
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
        page.evaluate_on_new_document(RECORD_POLICY_VIOLATIONS)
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
            "location.pathname === '/' && !!document.querySelector('#blocks')",
        )
        .await;
    }

    async fn open(&self, url: &str) {
        self.page.goto(url).await.unwrap();
        self.page.wait_for_navigation().await.unwrap();
    }

    async fn open_in_another_tab(&self, url: &str) -> Page {
        let tab = self.browser.new_page("about:blank").await.unwrap();
        tab.evaluate_on_new_document(RECORD_POLICY_VIOLATIONS)
            .await
            .unwrap();
        tab.goto(url).await.unwrap();
        tab
    }

    async fn policy_violations(&self) -> Vec<String> {
        self.eval("JSON.parse(localStorage.getItem('policy-violations') ?? '[]')")
            .await
    }

    async fn click(&self, selector: &str) {
        self.wait_until(
            &format!("{selector} is there"),
            &format!("!!document.querySelector({selector:?})"),
        )
        .await;
        self.scroll_clear_of_the_bottom_menu(selector).await;
        self.page
            .find_element(selector)
            .await
            .unwrap()
            .click()
            .await
            .unwrap();
    }

    async fn scroll_clear_of_the_bottom_menu(&self, selector: &str) {
        self.page
            .evaluate(format!(
                "document.querySelector({selector:?}).scrollIntoView({{block: 'center'}})"
            ))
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

    async fn press_ctrl_k(&self) {
        for kind in [DispatchKeyEventType::KeyDown, DispatchKeyEventType::KeyUp] {
            let key = DispatchKeyEventParams::builder()
                .r#type(kind)
                .modifiers(2)
                .key("k")
                .code("KeyK")
                .windows_virtual_key_code(75)
                .build()
                .unwrap();
            self.page.execute(key).await.unwrap();
        }
    }

    async fn press(&self, selector: &str, key: &str) {
        self.page
            .find_element(selector)
            .await
            .unwrap()
            .press_key(key)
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
        self.screenshot_at(server, screen, 1280, 900).await;
    }

    async fn screenshot_on_a_phone(&self, server: &Server, screen: &str) {
        self.screenshot_at(server, screen, 390, 844).await;
    }

    async fn screenshot_at(&self, server: &Server, screen: &str, width: i64, height: i64) {
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("screenshots");
        std::fs::create_dir_all(&folder).unwrap();
        self.page
            .execute(SetDeviceMetricsOverrideParams::new(
                width, height, 1.0, false,
            ))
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
        wait_on(&self.page, what, condition).await;
    }
}

async fn wait_on(page: &Page, what: &str, condition: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let met = match page.evaluate(format!("!!({condition})")).await {
            Ok(result) => result.into_value::<bool>().unwrap_or(false),
            Err(_) => false,
        };
        if met {
            return;
        }
        if Instant::now() > deadline {
            let body: String = page
                .evaluate("document.body?.innerText ?? ''")
                .await
                .ok()
                .and_then(|result| result.into_value().ok())
                .unwrap_or_default();
            panic!(
                "waited {WAIT:?} for: {what}\npage {:?}:\n{body}",
                page.url().await
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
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

    async fn propose(&self, name: &str, code: &str, why: &str) -> String {
        let explained = Explained {
            name: &name,
            description: "Runs one step of the test.",
            why,
        };
        self.propose_one_off(code, &explained).await
    }

    async fn propose_one_off(&self, code: &str, explained: &Explained<'_>) -> String {
        let proposed = self
            .call(
                "propose_block",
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
    ui.open(&server.url("/new-session")).await;
    ui.submit("#new form[action=\"/sessions\"]", &[("name", name)])
        .await;
    ui.click(&format!("form[action=\"/sessions/{name}/start\"] button"))
        .await;
    ui.wait_until(
        &format!("{name} shows as running"),
        &format!("document.querySelector('form[action=\"/sessions/{name}/stop\"]')"),
    )
    .await;
}

#[test]
fn the_environment_of_the_running_server_cannot_be_read_by_its_own_user() {
    let server = Server::start();

    let read = std::fs::read(format!("/proc/{}/environ", server.child.id()));

    assert_eq!(
        read.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn a_session_started_under_the_units_path_keeps_running_while_blocks_open() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;

    create_bash_session(&ui, &server, "sh").await;
    ui.open(&server.url("/")).await;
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
    ui.open(&server.url("/new-session")).await;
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
        ui.text(&format!("{form} .fmsg")).await,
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
    ui.open(&server.url("/sessions/sh")).await;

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

    ui.click("a[href=\"/new-session?copy=sh\"]").await;
    ui.wait_until("the copy opened", "location.search === '?copy=sh'")
        .await;

    let at: String = ui.eval("location.pathname + location.search").await;
    assert_eq!(at, "/new-session?copy=sh");
    assert_eq!(ui.text("#new .copy-of").await, "copy of sh");
    assert_eq!(ui.value("#new [name=name]").await, "");
    let focused: String = ui.eval("document.activeElement.name ?? ''").await;
    assert_eq!(focused, "name");
    assert_eq!(ui.value("#new [name=preset]").await, "psql");
    assert_eq!(ui.value("#new [name=start_command]").await, commands.start);
    assert_eq!(ui.value("#new [name=setup_commands]").await, commands.setup);

    ui.type_into("#new [name=name]", "sh2").await;
    ui.click("#new button").await;
    ui.wait_until(
        "the page of sh2 opened",
        &format!("document.querySelector('{}')", settings_form("sh2")),
    )
    .await;

    let at: String = ui.eval("location.pathname").await;
    assert_eq!(at, "/sessions/sh2");
    assert_eq!(
        saved_commands(&ui, "sh2").await,
        (commands.start.to_string(), commands.setup.to_string())
    );
    assert_eq!(ui.text(".shead .kind").await, "psql");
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
    ui.open(&server.url("/sessions/sh")).await;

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
    create_prod_iex_session(&ui, &server).await;
    a_session_that_cannot_start(&server, "k8s");
    ui.open(&server.url("/sessions")).await;
    ui.screenshot(&server, "sessions").await;

    ui.open(&server.url("/sessions/prod-iex")).await;
    ui.click("a[href=\"/new-session?copy=prod-iex\"]").await;
    ui.wait_until("the copy opened", "location.search === '?copy=prod-iex'")
        .await;
    ui.screenshot(&server, "new-session-copy").await;
}

async fn create_prod_iex_session(ui: &Ui, server: &Server) {
    create_session_with_commands(
        ui,
        server,
        "prod-iex",
        &Commands {
            preset: "iex",
            start: "kubectl --context prod -n shop exec -it deploy/shop -- bin/shop remote",
            setup: "alias Shop.Repo\nimport Ecto.Query",
        },
    )
    .await;
}

fn a_session_that_cannot_start(server: &Server, name: &str) {
    let folder = server.dir.path().join("sessions").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("type"), "zsh\n").unwrap();
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_session_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_prod_iex_session(&ui, &server).await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/sessions/prod-iex")).await;
    ui.screenshot_on_a_phone(&server, "session-page").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_session_page_running() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/sessions/sh")).await;
    ui.screenshot_on_a_phone(&server, "session-page-running")
        .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_session_page_refused() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_prod_iex_session(&ui, &server).await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/sessions/prod-iex")).await;
    let form = settings_form("prod-iex");
    ui.fill(&format!("{form} [name=block_seconds]"), "abc")
        .await;
    ui.click(&format!("{form} button")).await;
    ui.wait_until(
        "the refused field",
        "document.querySelector('#block_seconds_refused')",
    )
    .await;
    ui.screenshot_on_a_phone(&server, "session-page-refused")
        .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_new_session() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/new-session")).await;
    ui.screenshot_on_a_phone(&server, "new-session").await;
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

async fn tmux(server: &Server, args: &[&str]) -> String {
    let output = tokio::process::Command::new("tmux")
        .args(["-L", &server.socket])
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "tmux {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

async fn pane_of(server: &Server, session: &str, format: &str) -> String {
    tmux(
        server,
        &["display", "-p", "-t", &format!("={session}:"), format],
    )
    .await
}

async fn wait_for_the_pane(server: &Server, format: &str, expected: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let now = pane_of(server, "sh", format).await;
        if now == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{format} stayed {now}, expected {expected}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn window_height(server: &Server) -> u64 {
    pane_of(server, "sh", "#{window_height}")
        .await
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
async fn on_android_each_letter_of_a_word_reaches_the_terminal_while_the_keyboard_composes_it() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(ANDROID_CHROME))
        .await
        .unwrap();

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.click(".xterm").await;
    for composed in ["h", "he", "hel"] {
        let letters = composed.len() as i64;
        ui.page
            .execute(ImeSetCompositionParams::new(composed, letters, letters))
            .await
            .unwrap();
    }

    ui.wait_until(
        "hel after the prompt while the word is still composed",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ hel'))",
    )
    .await;
    ui.page
        .execute(ImeSetCompositionParams::new("he", 2, 2))
        .await
        .unwrap();
    ui.wait_until(
        "the letter the keyboard took back erased",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ he'))",
    )
    .await;
}

#[tokio::test]
async fn on_android_a_tap_on_the_key_row_ends_the_word_so_its_autocorrect_erases_nothing_before_the_tap()
 {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(ANDROID_CHROME))
        .await
        .unwrap();

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.set_the_key_row_to("on").await;
    ui.click(".xterm").await;
    ui.page
        .execute(ImeSetCompositionParams::new("ech", 3, 3))
        .await
        .unwrap();
    ui.wait_until(
        "ech while the word is still composed",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ ech'))",
    )
    .await;
    ui.click("#keys [data-key=\"/\"]").await;
    ui.wait_until(
        "the slash of the key row",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ ech/'))",
    )
    .await;
    ui.page
        .execute(ImeSetCompositionParams::new("Echo", 4, 4))
        .await
        .unwrap();

    ui.wait_until(
        "the keyboard's corrected word after the slash, with nothing before it erased",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ ech/Echo'))",
    )
    .await;
}

#[tokio::test]
async fn on_android_a_key_of_a_hardware_keyboard_reaches_the_terminal_once() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(ANDROID_CHROME))
        .await
        .unwrap();

    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.click(".xterm").await;
    ui.page
        .find_element(".xterm-helper-textarea")
        .await
        .unwrap()
        .type_str("xy")
        .await
        .unwrap();

    ui.wait_until(
        "xy after the prompt",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ xy'))",
    )
    .await;
}

const ANDROID_CHROME: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

const DESKTOP_CHROME: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

async fn open_the_terminal_with_a_desktop_user_agent(ui: &Ui, server: &Server) {
    create_bash_session(ui, server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(DESKTOP_CHROME))
        .await
        .unwrap();
    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until(
        "the terminal connected",
        "document.getElementById('terminal').dataset.state === 'connected'",
    )
    .await;
    ui.click(".xterm").await;
}

async fn input_method_keydown(ui: &Ui, key: &str) {
    let keydown = DispatchKeyEventParams::builder()
        .r#type(DispatchKeyEventType::RawKeyDown)
        .key(key)
        .windows_virtual_key_code(229)
        .build()
        .unwrap();
    ui.page.execute(keydown).await.unwrap();
}

async fn compose(ui: &Ui, words: &[&str]) {
    for composed in words {
        let letters = composed.chars().count() as i64;
        ui.page
            .execute(ImeSetCompositionParams::new(*composed, letters, letters))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn in_desktop_site_mode_androids_keyboard_types_each_letter_while_it_composes() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_with_a_desktop_user_agent(&ui, &server).await;

    input_method_keydown(&ui, "Unidentified").await;
    compose(&ui, &["h", "he", "hel"]).await;

    ui.wait_until(
        "hel after the prompt while the word is still composed",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ hel'))",
    )
    .await;
}

#[tokio::test]
async fn a_desktop_input_method_types_its_word_only_when_it_commits() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_with_a_desktop_user_agent(&ui, &server).await;

    input_method_keydown(&ui, "Process").await;
    compose(&ui, &["h", "he"]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let prompt_rows: Vec<String> = ui
        .eval(
            "[...document.querySelectorAll('.xterm-rows > div')].map(row => row.textContent.trimEnd()).filter(row => row.includes('$'))",
        )
        .await;
    assert!(
        !prompt_rows.is_empty() && prompt_rows.iter().all(|row| row.ends_with('$')),
        "the composed word reached the terminal before the commit: {prompt_rows:?}"
    );
    ui.page.execute(InsertTextParams::new("he")).await.unwrap();
    ui.wait_until(
        "he after the prompt once the word is committed",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ he'))",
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
    ui.set_the_key_row_to("on").await;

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
async fn on_a_phone_the_key_row_sits_above_a_keyboard_that_only_shrinks_the_visible_area() {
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
    let _: bool = ui
        .eval(
            "(() => { Object.defineProperty(visualViewport, 'height', { value: 500 }); \
             visualViewport.dispatchEvent(new Event('resize')); return true; })()",
        )
        .await;

    ui.wait_until(
        "the key row above the keyboard",
        "document.getElementById('keys').getBoundingClientRect().bottom <= 500",
    )
    .await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);
}

#[tokio::test]
async fn an_agents_block_run_from_its_page_lands_on_the_terminal_whose_popup_lets_the_agent_read() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let name = "test";
    let id = agent
        .propose(name, "echo hello-from-$((40 + 2))", "to see the greeting")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");

    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    assert!(popup.contains("hello-from-42"), "{popup}");
    let label: String = ui
        .eval("document.querySelector('#ended .label')?.textContent ?? ''")
        .await;
    assert!(
        label.starts_with("output (only you see it so far) · 1 line · ")
            && label.ends_with(" columns"),
        "{label}"
    );
    assert!(popup.contains("Let agent read"), "{popup}");
    assert!(popup.contains("Keep hidden"), "{popup}");
    assert!(popup.contains("Stay in the terminal"), "{popup}");
    ui.tap_in_the_popup("Let agent read").await;
    ui.wait_to_be_back_on(&format!("/b/{id}")).await;
    ui.wait_until(
        "the block says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText.includes('agent read')"),
    )
    .await;

    let read = agent.call("read_block", json!({ "name": name })).await;
    assert!(
        read["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("hello-from-42"),
        "{read}"
    );
    assert_eq!(read["why"], "to see the greeting");
    assert!(read["columns"].as_u64().is_some(), "{read}");
}

#[tokio::test]
async fn text_typed_into_the_page_survives_updates_from_the_server() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let name = "test";
    let id = agent
        .propose(name, "echo first", "to see the first line")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");

    ui.click(&format!("{block} a.edit")).await;
    ui.type_at_end(&format!("{block} textarea[name=code]"), "-edited")
        .await;
    ui.type_into(&format!("{block} input[name=note]"), "kept note")
        .await;
    agent
        .propose("second", "echo second", "to see the second line")
        .await;
    ui.post_from_the_page("/sessions", "name=other&preset=bash")
        .await;
    ui.wait_until(
        "the second block arrived",
        "document.querySelectorAll('#blocks .r').length === 2",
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
    assert_never_reloaded(&ui).await;
    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    assert!(popup.contains("first-edited"), "{popup}");
    let read = agent.call("read_block", json!({ "name": name })).await;
    assert_eq!(read["edited_by_owner_from"], "echo first", "{read}");
    assert_eq!(read["note"], "kept note", "{read}");
}

#[tokio::test]
async fn edit_on_a_proposed_block_swaps_its_coloured_script_for_a_text_field_and_the_run_uses_the_change()
 {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let id = agent
        .propose("greet", "echo \"proposed\"", "to see the greeting")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");
    assert_eq!(
        ui.eval::<String>(&format!(
            "document.querySelector('{block} pre.script').innerHTML"
        ))
        .await,
        "echo <span class=\"s\">\"proposed\"</span>"
    );
    assert!(
        ui.eval::<bool>(&format!(
            "document.querySelector('{block} textarea[name=code]').offsetParent === null"
        ))
        .await,
        "the text field shows before Edit"
    );

    ui.click(&format!("{block} a.edit")).await;
    ui.wait_until(
        "the text field replaced the coloured script",
        &format!(
            "document.querySelector('{block} pre.script').hidden \
             && document.activeElement === document.querySelector('{block} textarea[name=code]')"
        ),
    )
    .await;
    ui.type_at_end(&format!("{block} textarea[name=code]"), " edited")
        .await;
    assert_never_reloaded(&ui).await;
    ui.run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    assert_eq!(ui.text("#ended pre.out").await.trim(), "proposed edited");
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
    let name = "test";
    let id = agent
        .propose(name, "echo again-$((40 + 2))", "to run twice")
        .await;
    open_detail(&ui, &server, &id).await;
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
    assert_never_reloaded(&ui).await;
    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} button[hx-post$=\"/start-and-run\"]"))
        .await;
    assert!(popup.contains("again-42"), "{popup}");
    ui.tap_in_the_popup("Let agent read").await;
    ui.wait_to_be_back_on(&format!("/b/{id}")).await;
    ui.wait_until(
        "the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText.includes('agent read')"),
    )
    .await;

    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} button[hx-post$=\"/rerun\"]"))
        .await;
    assert!(popup.contains("again-42"), "{popup}");
    assert!(popup.contains("Let agent read"), "{popup}");
    let read = agent.call("read_block", json!({ "name": name })).await;
    assert!(!read.to_string().contains("again-42"), "{read}");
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
    let name = "test";
    let id = agent
        .propose(name, "echo one-click-$((40 + 2))", "to read it at once")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");

    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} {RUN_AND_LET_READ}"))
        .await;
    assert!(popup.contains("one-click-42"), "{popup}");
    assert!(!popup.contains("Let agent read"), "{popup}");
    ui.tap_in_the_popup("Back to the block").await;
    ui.wait_to_be_back_on(&format!("/b/{id}")).await;
    ui.wait_until(
        "the badge says the agent read it",
        &format!("document.querySelector('{block} .state')?.innerText === 'ran · agent read'"),
    )
    .await;

    let read = agent.call("read_block", json!({ "name": name })).await;
    assert!(
        read["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("one-click-42"),
        "{read}"
    );
}

#[tokio::test]
async fn no_screen_from_enrolling_to_a_button_breaks_the_content_policy() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    install_forty_lines(&server, FORTY_LINES);
    let id = Agent::of(&server)
        .propose("greet", "echo hello-$((40 + 2))", "to see the greeting")
        .await;

    ui.open(&server.url("/")).await;
    ui.click(&format!(".rows .r[href^='/b/{id}']")).await;
    ui.wait_to_be_back_on(&format!("/b/{id}")).await;
    let popup = ui
        .run_and_wait_for_the_popup(&format!("#b-{id} button.primary"))
        .await;
    assert!(popup.contains("hello-42"), "{popup}");
    ui.click("#ended [data-stay]").await;
    type_into_the_terminal(&ui.page, "echo typed-$((40 + 2))").await;
    ui.wait_until("the shell ran what was typed", &a_row_reads("typed-42"))
        .await;
    let prompt = GpgPrompt::start(&server, "sh", &format!("{UNLOCK_THE_KEY}GETPIN\n")).await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("correct horse").await;
    ui.press("#passphrase-field", "Enter").await;
    assert_eq!(prompt.last_response_of().await, "D correct horse");
    open_forty_lines_and_run(&ui, &server).await;

    assert_eq!(ui.policy_violations().await, Vec::<String>::new());
    let ran: bool = ui
        .eval(
            "(() => { const script = document.createElement('script'); \
             script.textContent = 'window.injected = true'; document.head.append(script); \
             return window.injected === true; })()",
        )
        .await;
    assert!(!ran, "an inline script ran");
    ui.wait_until(
        "the refused script is on record",
        "localStorage.getItem('policy-violations')",
    )
    .await;
    assert_eq!(
        ui.policy_violations().await,
        ["script-src-elem inline on /buttons/sh/system/lines"]
    );
}

async fn serve_a_page_on_another_port(html: String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let page = axum::Router::new().fallback(move || async { axum::response::Html(html) });
    tokio::spawn(async move { axum::serve(listener, page).await.unwrap() });
    format!("http://localhost:{port}/")
}

#[tokio::test]
async fn a_form_on_another_port_of_the_same_host_cannot_run_a_block() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let id = agent
        .propose("forged", "echo proposed", "to be approved by nobody")
        .await;
    let run_and_release = server.url(&format!("/b/{id}/run-and-release"));
    let forger = serve_a_page_on_another_port(format!(
        "<form method=\"post\" action=\"{run_and_release}\">\
         <input name=\"code\" value=\"echo forged-$((40 + 2))\"><button>Win a prize</button></form>"
    ))
    .await;

    ui.open(&forger).await;
    ui.click("button").await;
    ui.wait_until(
        "the form was answered",
        &format!(
            "location.origin === {:?} && document.readyState === 'complete'",
            server.base
        ),
    )
    .await;

    let read = agent
        .call("read_block", json!({ "name": "forged", "wait_seconds": 3 }))
        .await;
    assert_eq!(read["state"], "pending", "{read}");
    assert_eq!(ui.text("body").await, "this request came from another site");
}

#[tokio::test]
async fn run_and_let_read_is_absent_under_an_auto_read_policy() {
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
    let name = "test";
    let id = agent.propose(name, "echo agents", "to compare").await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");
    assert!(
        ui.eval::<bool>(&format!(
            "!!document.querySelector('{block} {RUN_AND_LET_READ}')"
        ))
        .await
    );
    open_detail(&ui, &server, &id).await;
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
async fn typing_into_a_block_of_an_auto_read_session_keeps_its_output_until_you_allow_it() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=ask&read_policy=auto&idle_minutes=30",
    )
    .await;
    let name = "test";
    let id = agent
        .propose(
            name,
            "printf 'name: '; read -r who; echo \"hello $who\"",
            "to greet",
        )
        .await;
    open_detail(&ui, &server, &id).await;

    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the running line names the block",
        "document.getElementById('running-line')?.innerText === 'Block test is running here: what you type goes into its output.'",
    )
    .await;
    ui.wait_until(
        "the prompt shows",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.includes('name:'))",
    )
    .await;
    type_into_the_terminal(&ui.page, "ada").await;
    let popup = ui.wait_for_the_popup().await;

    assert!(popup.contains("hello ada"), "{popup}");
    assert!(
        popup.contains("You typed into this block, so the agent reads it only after you allow it."),
        "{popup}"
    );
    assert!(popup.contains("Let agent read"), "{popup}");
    let read = agent.call("read_block", json!({ "name": name })).await;
    assert_eq!(
        read["output"], "finished, waiting for the owner to release the output",
        "{read}"
    );
    assert!(read["owner_typed_into_the_terminal"].is_string(), "{read}");
}

#[tokio::test]
async fn interrupt_in_the_running_line_ends_the_block_and_stay_closes_the_popup() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let id = agent
        .propose("waits", "echo waiting; sleep 60", "to wait")
        .await;
    open_detail(&ui, &server, &id).await;

    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the running line shows",
        "document.getElementById('banner')?.hidden === false",
    )
    .await;
    ui.click("#interrupt").await;
    let popup = ui.wait_for_the_popup().await;
    assert!(popup.contains("waiting"), "{popup}");
    ui.wait_until(
        "the running line is gone",
        "document.getElementById('banner')?.hidden === true",
    )
    .await;
    ui.click("#ended [data-stay]").await;

    ui.wait_until(
        "the popup closed over the terminal",
        &format!("document.getElementById('ended').hidden && location.pathname === '/sessions/sh/terminal' && {TERMINAL_CONNECTED}"),
    )
    .await;
}

const FAKE_PSQL: &str = r#"$| = 1;
print "db=> ";
while (my $line = <STDIN>) {
    if ($line =~ /^\\prompt '([^']*)'/) { print $1; <STDIN>; }
    elsif ($line =~ /SELECT '([^']*)' \|\| '([^']*)'/) { print "$1$2\n"; }
    elsif ($line =~ /^\\echo (.*)/) { print "$1\n"; }
    print "db=> ";
}
"#;

#[tokio::test]
async fn enter_at_a_psql_prompt_in_the_terminal_ends_the_block_before_its_block_seconds() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    let script = server.dir.path().join("fake-psql.pl");
    std::fs::write(&script, FAKE_PSQL).unwrap();
    create_session_with_commands(
        &ui,
        &server,
        "sh",
        &Commands {
            preset: "psql",
            start: &format!("perl '{}'", script.display()),
            setup: "",
        },
    )
    .await;
    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=ask&read_policy=ask&idle_minutes=30&block_seconds=60",
    )
    .await;
    ui.post_from_the_page("/sessions/sh/start", "").await;
    let id = agent
        .propose("ask", "\\prompt 'name: ' who", "to ask a name")
        .await;
    open_detail(&ui, &server, &id).await;

    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the psql prompt shows",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.includes('name:'))",
    )
    .await;
    let entered = Instant::now();
    type_into_the_terminal(&ui.page, "ada").await;
    ui.wait_for_the_popup().await;

    assert!(entered.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn a_long_unbroken_output_line_does_not_widen_the_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let name = "test";
    let id = agent
        .propose(name, "printf '%0300d\\n' 0", "prints one long line")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");

    ui.run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    open_detail(&ui, &server, &id).await;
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
        let sidebar_visible: bool = ui
            .eval("document.querySelector('aside').getBoundingClientRect().width > 0")
            .await;
        assert_eq!(sidebar_visible, !mobile);
        let widths: Value = ui
            .eval("({ page: document.documentElement.scrollWidth, window: window.innerWidth })")
            .await;
        assert!(
            widths["page"].as_u64().unwrap() <= widths["window"].as_u64().unwrap(),
            "at {width} px the page scrolls sideways: {widths}"
        );
    }
}

fn opened(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.open === true")
}

fn closed(selector: &str) -> String {
    format!("document.querySelector({selector:?})?.open === false")
}

async fn reload_live_blocks(ui: &Ui) {
    ui.page.reload().await.unwrap();
    ui.page.wait_for_navigation().await.unwrap();
    ui.wait_until(
        "the reloaded blocks listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
}

#[tokio::test]
async fn a_folded_output_stays_folded_after_a_reload() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let name = "test";
    let id = agent
        .propose(name, "echo tick-1; echo tick-2; echo tick-3", "prints")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");
    let output = format!("{block} details[data-fold=output]");

    ui.run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    open_detail(&ui, &server, &id).await;
    ui.wait_until(
        "the output shows, open",
        &format!(
            "{} && document.querySelector('{block} pre.out').textContent.includes('tick-3')",
            opened(&output)
        ),
    )
    .await;
    ui.click(&format!("{output} > summary")).await;
    ui.wait_until("the output folds", &closed(&output)).await;

    reload_live_blocks(&ui).await;
    ui.wait_until("the output is folded after a reload", &closed(&output))
        .await;
}

async fn open_detail(ui: &Ui, server: &Server, id: &str) {
    ui.open(&server.url(&format!("/b/{id}"))).await;
    ui.wait_until(
        "the Blocks page listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
    let _: bool = ui.eval("window.neverReloaded = true").await;
}

const POPUP_SHOWS: &str = "document.getElementById('ended')?.hidden === false";

impl Ui {
    async fn wait_for_the_terminal_page(&self) {
        self.wait_until(
            "the terminal page",
            &format!("location.pathname.endsWith('/terminal') && {TERMINAL_CONNECTED}"),
        )
        .await;
    }

    async fn wait_for_the_popup(&self) -> String {
        self.wait_until("the popup over the terminal", POPUP_SHOWS)
            .await;
        self.text("#ended").await
    }

    async fn tap_in_the_popup(&self, label: &str) {
        let tapped: bool = self
            .eval(&format!(
                "(() => {{ const button = [...document.querySelectorAll('#ended button')].find(b => b.innerText.trim() === {label:?}); button?.click(); return !!button; }})()"
            ))
            .await;
        assert!(
            tapped,
            "no {label:?} in the popup: {}",
            self.text("#ended").await
        );
    }

    async fn run_and_wait_for_the_popup(&self, run: &str) -> String {
        self.click(run).await;
        self.wait_for_the_terminal_page().await;
        self.wait_for_the_popup().await
    }

    async fn wait_to_be_back_on(&self, path: &str) {
        self.wait_until(
            &format!("back on {path}"),
            &format!("location.pathname === {path:?} && document.readyState === 'complete'"),
        )
        .await;
    }
}

struct RerunAskOnTop {
    asked: String,
    newer: String,
}

async fn a_one_off_block_run_read_and_asked_to_run_again(
    server: &Server,
    ui: &Ui,
    agent: &Agent,
) -> RerunAskOnTop {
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
    open_detail(ui, server, &asked).await;
    let block = format!("#b-{asked}");
    ui.run_and_wait_for_the_popup(&format!("{block} {RUN_AND_LET_READ}"))
        .await;
    ui.tap_in_the_popup("Back to the block").await;
    ui.wait_to_be_back_on(&format!("/b/{asked}")).await;
    ui.wait_until(
        "the block page listens for changes",
        "document.documentElement.dataset.live === 'open'",
    )
    .await;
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
        &format!("document.querySelector('.rows .r')?.pathname === '/b/{newer}'"),
    )
    .await;
    agent
        .call(
            "rerun_block",
            json!({ "agent": "agent-a", "name": "disk-usage", "why": "to see if it filled up" }),
        )
        .await;
    ui.wait_until(
        "the asked block moves to the top and shows the ask above its last output",
        &format!(
            "document.querySelector('.rows .r')?.pathname === '/b/{asked}' \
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
    let RerunAskOnTop { asked, newer } =
        a_one_off_block_run_read_and_asked_to_run_again(&server, &ui, &agent).await;
    ui.click(&format!("#b-{asked} button[hx-post$='/reject']"))
        .await;
    ui.wait_until("reject returns to the previous order",&format!("location.pathname==='/' && [...document.querySelectorAll('.rows .r')].map(b=>b.pathname).join()==='/b/{newer},/b/{asked}'")).await;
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
    let sessions = server.dir.path().join("sessions/sh");
    for group in ["greetings", "system"] {
        std::fs::create_dir_all(sessions.join(group)).unwrap();
    }
    std::fs::write(
        sessions.join("greetings/hello"),
        "# Says hello\necho hello\n",
    )
    .unwrap();
    std::fs::write(
        sessions.join("system/disk.sh"),
        "# Show free disk space\ndf -h .\n",
    )
    .unwrap();
    std::fs::write(
        sessions.join("uptime.sh"),
        "# Show how long the machine has been up\nuptime\n",
    )
    .unwrap();
    install_forty_lines(&server, FORTY_LINES);
    ui.open(&server.url("/buttons")).await;
    ui.screenshot(&server, "buttons").await;
}

#[tokio::test]
#[ignore]
async fn screenshots_of_not_found() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    ui.open(&server.url("/sessoins")).await;
    ui.screenshot(&server, "not-found").await;
}

#[tokio::test]
#[ignore]
async fn screenshots_of_button_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    install_forty_lines(&server, FORTY_LINES);
    open_forty_lines_and_run(&ui, &server).await;
    ui.wait_until("forty lines", FORTY_LINES_FINISHED).await;
    ui.click("article summary").await;
    ui.screenshot(&server, "button-page").await;
}

const FORTY_LINES: &str = "# Prints forty lines\nfor i in $(seq 1 40); do echo \"line $i\"; done\n";
const FORTY_LINES_FINISHED: &str = "document.querySelector('pre.last-run')?.textContent.includes('line 40') && document.querySelector('article form[action$=\"/run\"]')";

fn install_forty_lines(server: &Server, script: &str) {
    let group = server.dir.path().join("sessions/sh/system");
    std::fs::create_dir_all(&group).unwrap();
    std::fs::write(group.join("lines"), script).unwrap();
}

async fn open_forty_lines_and_run(ui: &Ui, server: &Server) {
    ui.open(&server.url("/buttons")).await;
    ui.click("a[href='/buttons/sh/system/lines']").await;
    ui.wait_until(
        "the button's page",
        "location.pathname === '/buttons/sh/system/lines' && document.querySelector('article form[action$=\"/run\"]')",
    )
    .await;
    let popup = ui
        .run_and_wait_for_the_popup("article form[action$='/run'] button")
        .await;
    assert!(popup.contains("line 40"), "{popup}");
    ui.tap_in_the_popup("Back to lines").await;
    ui.wait_to_be_back_on("/buttons/sh/system/lines").await;
}

const BOX_IS_TEN_LINES_AT_MOST: &str = "(() => { const box = document.querySelector('pre.last-run'); const style = getComputedStyle(box); \
const lines = (box.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom)) / parseFloat(style.lineHeight); \
return lines <= 10.01 && lines > 9.5; })()";
const BOX_SITS_AT_ITS_LAST_LINE: &str = "(() => { const box = document.querySelector('pre.last-run'); \
return box.scrollHeight > box.clientHeight && box.scrollHeight - box.scrollTop - box.clientHeight < 2; })()";

#[tokio::test]
async fn a_button_page_shows_forty_lines_of_output_in_a_box_of_ten_that_opens_at_its_last_line() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    install_forty_lines(&server, FORTY_LINES);
    open_forty_lines_and_run(&ui, &server).await;
    ui.wait_until("forty lines", FORTY_LINES_FINISHED).await;

    ui.open(&server.url("/buttons/sh/system/lines")).await;

    assert!(ui.eval::<bool>(BOX_IS_TEN_LINES_AT_MOST).await);
    ui.wait_until("the box at its last line", BOX_SITS_AT_ITS_LAST_LINE)
        .await;
}

#[tokio::test]
#[ignore]
async fn screenshots_of_blocks_and_detail() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    create_bash_session(&ui, &server, "dev").await;

    a_one_off_block_run_read_and_asked_to_run_again(&server, &ui, &agent).await;
    ui.screenshot(&server, "block-rerun").await;
    let id = agent
        .propose_one_off(
            "printf 'queued: %s\\n' 12",
            &Explained {
                name: "queue-depth",
                description: "Prints the number of queued jobs.",
                why: "Check whether the worker has caught up.",
            },
        )
        .await;
    open_detail(&ui, &server, &id).await;
    ui.screenshot(&server, "block-proposed").await;
    ui.run_and_wait_for_the_popup(".block button.primary").await;
    open_detail(&ui, &server, &id).await;
    ui.wait_until(
        "read decision",
        "document.querySelector('.block button[hx-post$=\"/release\"]')",
    )
    .await;
    ui.screenshot(&server, "block-read").await;
    ui.click(".block button[hx-post$='/release']").await;
    ui.wait_until(
        "released",
        "document.querySelector('.block .state')?.innerText === 'ran · agent read'",
    )
    .await;
    ui.screenshot(&server, "block-released").await;
    ui.open(&server.url("/")).await;
    ui.screenshot(&server, "queue").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_menu_more() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    blocks_and_a_button_to_find(&ui, &server, &agent).await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/")).await;

    ui.click(".tabbar .more > button.tab").await;
    ui.wait_until(
        "the More sheet opened",
        "!document.querySelector('.scrim').hidden",
    )
    .await;
    ui.screenshot_on_a_phone(&server, "menu-more").await;
}

async fn blocks_and_a_button_to_find(ui: &Ui, server: &Server, agent: &Agent) -> String {
    create_bash_session(ui, server, "sh").await;
    let folder = server.dir.path().join("sessions/sh/links");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("t3-pairing-link"),
        "# Prints the pairing link\necho link\n",
    )
    .unwrap();
    std::fs::write(folder.join("hello"), "# Says hello\necho hello\n").unwrap();
    agent
        .propose("app-log-tail", "tail -n 5 /dev/null", "to see the log")
        .await;
    let pin_status = agent
        .propose("pin-status", "git --version", "to see the pin")
        .await;
    agent.propose("pods", "echo pods", "to list pods").await;
    pin_status
}

async fn open_the_finder_with_ctrl_k_and_type(ui: &Ui, server: &Server, typed: &str) {
    ui.open(&server.url("/")).await;
    ui.press_ctrl_k().await;
    ui.wait_until(
        "the finder has its rows and its field focused",
        "document.activeElement === document.querySelector('#finder input') \
         && document.querySelectorAll('#finder a.r').length > 0",
    )
    .await;
    ui.type_into("#finder input", typed).await;
}

#[tokio::test]
async fn ctrl_k_opens_the_finder_and_enter_opens_the_block_whose_name_starts_with_the_letters() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    let pin_status = blocks_and_a_button_to_find(&ui, &server, &agent).await;

    open_the_finder_with_ctrl_k_and_type(&ui, &server, "pi").await;
    ui.wait_until(
        "three names match pi",
        "document.querySelectorAll('#finder a.r').length === 3",
    )
    .await;
    let rows: Vec<String> = ui
        .eval("[...document.querySelectorAll('#finder a.r')].map((row) => row.innerHTML)")
        .await;
    assert_eq!(
        rows,
        [
            "<b><mark>pi</mark>n-status</b><span class=\"to\">→ sh</span><span class=\"kindof\">block</span>",
            "<b>a<mark>p</mark>p-log-ta<mark>i</mark>l</b><span class=\"to\">→ sh</span><span class=\"kindof\">block</span>",
            "<b>t3-<mark>p</mark>a<mark>i</mark>ring-link</b><span class=\"to\">→ sh</span><span class=\"kindof\">button</span>",
        ]
    );
    ui.press("#finder input", "Enter").await;
    ui.wait_until(
        "the pin-status block page opened",
        &format!("location.pathname === '/b/{pin_status}' && !document.querySelector('#finder')"),
    )
    .await;
}

#[tokio::test]
async fn find_says_so_when_no_name_matches() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    blocks_and_a_button_to_find(&ui, &server, &agent).await;

    open_the_finder_with_ctrl_k_and_type(&ui, &server, "zz").await;
    ui.wait_until(
        "the finder says nothing matched",
        "document.querySelector('#finder .none')?.innerText === 'No block or button is named like \"zz\".'",
    )
    .await;
    ui.press("#finder input", "Escape").await;
    ui.wait_until("the finder closed", "!document.querySelector('#finder')")
        .await;
}

#[tokio::test]
async fn find_in_the_nav_picks_a_button_and_lands_on_its_place_on_buttons() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    blocks_and_a_button_to_find(&ui, &server, &agent).await;
    on_a_desktop(&ui).await;
    ui.open(&server.url("/sessions")).await;

    ui.click("header nav a.finder").await;
    ui.click("#finder a.r[href='/buttons#button-sh~links~hello']")
        .await;
    ui.wait_until(
        "the hello button is the target on Buttons",
        "location.pathname === '/buttons' && document.querySelector('article:target')?.id === 'button-sh~links~hello'",
    )
    .await;
}

#[tokio::test]
async fn find_lands_on_a_button_without_a_group_whose_run_leads_back_to_buttons() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    blocks_and_a_button_to_find(&ui, &server, &agent).await;
    std::fs::write(
        server.dir.path().join("sessions/sh/countdown.sh"),
        "# Counts down\nfor n in 3 2 1; do echo $n; sleep 0.3; done; echo liftoff\n",
    )
    .unwrap();
    on_a_desktop(&ui).await;
    ui.open(&server.url("/sessions")).await;

    ui.click("header nav a.finder").await;
    ui.click("#finder a.r[href='/buttons#button-sh~countdown']")
        .await;
    ui.wait_until(
        "the countdown button is the target on Buttons",
        "location.pathname === '/buttons' && document.querySelector('article:target')?.id === 'button-sh~countdown'",
    )
    .await;
    assert!(
        ui.eval::<bool>(
            "document.querySelector('h2 + .rows > article:first-child')?.id === 'button-sh~countdown' && document.querySelector('h3')?.textContent === 'links'"
        )
        .await
    );
    ui.run_and_wait_for_the_popup("form[action='/buttons/sh/countdown/run'] button")
        .await;
    ui.tap_in_the_popup("Back to countdown").await;
    ui.wait_to_be_back_on("/buttons").await;
    ui.wait_until(
        "the countdown row offers Run again",
        "document.querySelector(\"[id='button-sh~countdown'] form[action='/buttons/sh/countdown/run']\")",
    )
    .await;
    ui.click("a[href='/buttons/sh/countdown']").await;
    ui.wait_until(
        "the countdown page shows its output",
        "document.querySelector('pre.last-run')?.textContent.includes('liftoff')",
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn screenshots_of_finder() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    blocks_and_a_button_to_find(&ui, &server, &agent).await;

    open_the_finder_with_ctrl_k_and_type(&ui, &server, "pi").await;
    ui.wait_until(
        "three names match pi",
        "document.querySelectorAll('#finder a.r').length === 3",
    )
    .await;
    ui.screenshot(&server, "finder").await;
}

async fn open_stopped_button(ui: &Ui, server: &Server) {
    ui.open(&server.url("/new-session")).await;
    ui.submit("#new form[action=\"/sessions\"]", &[("name", "sh")])
        .await;
    ui.wait_until(
        "session saved",
        "document.querySelector('form[action=\"/sessions/sh/start\"]')",
    )
    .await;
    let folder = server.dir.path().join("sessions/sh/tools");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("login"), "# Check access to the test account\nprintf 'Password: '; read -rs pass; echo; echo \"${#pass} characters\"; printf 'Code: '; read -rs code; echo; echo complete").unwrap();
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(768, 1024, 1.0, false))
        .await
        .unwrap();
    ui.open(&server.url("/buttons/sh/tools/login")).await;
    ui.eval::<bool>("window.neverReloaded = true").await;
    ui.click("article button.primary").await;
    ui.wait_until("start confirmation", "document.querySelector('.stopped')")
        .await;
}

#[tokio::test]
#[ignore]
async fn screenshots_of_tablet_button_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (server, ui) = signed_in().await;
    open_stopped_button(&ui, &server).await;
    ui.screenshot_at(&server, "button-page-stopped", 768, 1024)
        .await;
    ui.click("button[hx-post$='/start-and-run']").await;
    ui.wait_for_the_terminal_page().await;
    ui.open(&server.url("/buttons/sh/tools/login")).await;
    ui.wait_until(
        "the running button offers its terminal",
        "document.querySelector('article form[action=\"/sessions/sh/terminal\"] button.primary')",
    )
    .await;
    ui.screenshot_at(&server, "button-page-running", 768, 1024)
        .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_button_ended() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (server, ui) = signed_in().await;
    open_stopped_button(&ui, &server).await;
    std::fs::write(
        server.dir.path().join("sessions/sh/setup"),
        "tmux set status off\nPS1='$ '\nclear\n",
    )
    .unwrap();
    ui.click("button[hx-post$='/start-and-run']").await;
    answer_the_login_prompts_in_the_terminal(&ui).await;
    ui.wait_for_the_popup().await;
    ui.screenshot_at(&server, "terminal-button-ended", 768, 1024)
        .await;
}

async fn answer_the_login_prompts_in_the_terminal(ui: &Ui) {
    ui.wait_for_the_terminal_page().await;
    for (prompt, answer) in [("Password:", "fake-password"), ("Code:", "fake-code")] {
        ui.wait_until(
            prompt,
            &format!(
                "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.includes({prompt:?}))"
            ),
        )
        .await;
        type_into_the_terminal(&ui.page, answer).await;
    }
}

#[tokio::test]
async fn tablet_button_runs_in_the_terminal_takes_two_answers_there_and_its_popup_leads_back() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (server, ui) = signed_in().await;
    open_stopped_button(&ui, &server).await;
    ui.click("article button.no").await;
    ui.wait_until("cancel", "!document.querySelector('.stopped')")
        .await;
    ui.click("article button.primary").await;
    ui.click("button[hx-post$='/start-and-run']").await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the running line names the button",
        "document.getElementById('running-line')?.innerText === 'Button login is running here: what you type goes into its output.'",
    )
    .await;
    answer_the_login_prompts_in_the_terminal(&ui).await;
    let popup = ui.wait_for_the_popup().await;
    assert!(popup.contains("13 characters"), "{popup}");
    assert!(popup.contains("complete"), "{popup}");
    assert!(!popup.contains("fake-"), "{popup}");
    assert!(
        ui.eval::<bool>("document.activeElement?.innerText === 'Back to login'")
            .await
    );

    ui.tap_in_the_popup("Back to login").await;
    ui.wait_to_be_back_on("/buttons/sh/tools/login").await;
    assert!(ui.text("pre.last-run").await.contains("complete"));
    ui.click("article button.primary").await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the running line shows",
        "document.getElementById('banner')?.hidden === false",
    )
    .await;
    ui.click("#interrupt").await;
    ui.wait_for_the_popup().await;
    ui.tap_in_the_popup("Back to login").await;
    ui.wait_to_be_back_on("/buttons/sh/tools/login").await;
    ui.wait_until(
        "the button offers Run again",
        "document.querySelector('article form[action$=\"/run\"] button.primary')",
    )
    .await;
}

const CLIPBOARD_ASKS: &str = "!document.getElementById('clipboard-ask').hidden";
const CLIPBOARD_ASKS_NOTHING: &str = "document.getElementById('clipboard-ask').hidden";
const TERMINAL_CONNECTED: &str =
    "document.getElementById('terminal').dataset.state === 'connected'";
const COUNT_CLIPBOARD_READS: &str = "(() => { window.reads = 0; \
     const read = navigator.clipboard.readText.bind(navigator.clipboard); \
     navigator.clipboard.readText = () => { window.reads += 1; return read(); }; return true; })()";
const KEEP_WRITES_ON_THE_PAGE: &str = "(() => { window.written = undefined; \
     navigator.clipboard.writeText = async text => { window.written = text; }; return true; })()";
const CLIPBOARD_ASKS_TO_COPY: &str = "!document.getElementById('clipboard-copy').hidden";
const CLIPBOARD_ASKS_NO_COPY: &str = "document.getElementById('clipboard-copy').hidden";
const REFUSE_WRITES_OUTSIDE_A_TAP: &str = "(() => { window.written = undefined; \
     navigator.clipboard.writeText = async text => { \
       if (window.event?.type !== 'click') throw new DOMException('Write permission denied.', 'NotAllowedError'); \
       window.written = text; }; return true; })()";
const REFUSE_WRITES_A_SECOND_LATER: &str = "(() => { window.written = undefined; \
     window.attempts = 0; window.refused = false; \
     navigator.clipboard.writeText = () => { window.attempts += 1; \
       return new Promise((_, reject) => setTimeout(() => { \
         reject(new DOMException('Write permission denied.', 'NotAllowedError')); \
         setTimeout(() => { window.refused = true; }, 0); }, 1000)); }; return true; })()";
const REFUSE_WRITES_BY_POLICY: &str = "(() => { window.written = undefined; \
     navigator.clipboard.writeText = async () => { \
       throw new DOMException('Blocked by policy.', 'SecurityError'); }; return true; })()";

async fn grant_the_clipboard(ui: &Ui, server: &Server) {
    for permission in ["clipboard-read", "clipboard-write"] {
        let grant = SetPermissionParams::builder()
            .permission(PermissionDescriptor::new(permission))
            .setting(PermissionSetting::Granted)
            .origin(server.base.clone())
            .build()
            .unwrap();
        ui.browser.execute(grant).await.unwrap();
    }
}

async fn open_the_terminal_with_its_clipboard(ui: &Ui, server: &Server, session: &str) {
    grant_the_clipboard(ui, server).await;
    ui.page
        .execute(SetFocusEmulationEnabledParams::new(true))
        .await
        .unwrap();
    ui.open(&server.url(&format!("/sessions/{session}/terminal")))
        .await;
    ui.wait_until("the terminal connected", TERMINAL_CONNECTED)
        .await;
}

fn ai_dev_in_session(server: &Server, session: &str, command: &str) -> tokio::process::Command {
    let mut ai_dev = tokio::process::Command::new(env!("CARGO_BIN_EXE_ai-dev"));
    ai_dev
        .arg(command)
        .env_clear()
        .env("AI_DEV_HOME", server.dir.path())
        .env("AI_DEV_SESSION", session)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    ai_dev
}

fn ai_dev_copy(
    server: &Server,
    session: &str,
    text: &str,
) -> tokio::task::JoinHandle<std::process::Output> {
    use tokio::io::AsyncWriteExt;
    let mut copy = ai_dev_in_session(server, session, "copy").spawn().unwrap();
    let mut stdin = copy.stdin.take().unwrap();
    let text = text.to_string();
    tokio::spawn(async move {
        stdin.write_all(text.as_bytes()).await.unwrap();
        drop(stdin);
        copy.wait_with_output().await.unwrap()
    })
}

fn ai_dev_paste(server: &Server, session: &str) -> tokio::task::JoinHandle<std::process::Output> {
    let mut paste = ai_dev_in_session(server, session, "paste");
    paste.stdin(Stdio::null());
    tokio::spawn(async move { paste.output().await.unwrap() })
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

async fn type_into_the_terminal(page: &Page, typed: &str) {
    page.bring_to_front().await.unwrap();
    page.find_element(".xterm")
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    let keyboard = page.find_element(".xterm-helper-textarea").await.unwrap();
    keyboard.type_str(typed).await.unwrap();
    keyboard.press_key("Enter").await.unwrap();
}

fn a_row_reads(text: &str) -> String {
    format!(
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.split('│')[0].trim() === {text:?})"
    )
}

#[tokio::test]
async fn ai_dev_copy_puts_its_stdin_on_the_clipboard_of_the_open_terminal_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;

    let copy = ai_dev_copy(&server, "sh", "copied in emacs").await.unwrap();

    assert!(copy.status.success(), "{}", stderr_of(&copy));
    let clipboard: String = ui.eval("navigator.clipboard.readText()").await;
    assert_eq!(clipboard, "copied in emacs");
}

#[tokio::test]
async fn ai_dev_paste_prints_the_page_clipboard_after_allow_once() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui
        .eval("navigator.clipboard.writeText('copied in another app').then(() => true)")
        .await;

    let paste = ai_dev_paste(&server, "sh");
    ui.wait_until("the page asks to read the clipboard", CLIPBOARD_ASKS)
        .await;
    assert_eq!(
        ui.text("#clipboard-ask span").await,
        "A program in this session asks to read this device's clipboard."
    );
    assert_eq!(ui.text("#clipboard-deny").await, "Deny");
    assert_eq!(ui.text("#clipboard-allow").await, "Allow once");
    ui.click("#clipboard-allow").await;
    let pasted = paste.await.unwrap();

    assert!(pasted.status.success(), "{}", stderr_of(&pasted));
    assert_eq!(
        String::from_utf8_lossy(&pasted.stdout),
        "copied in another app"
    );
    ui.wait_until("the bar went away", CLIPBOARD_ASKS_NOTHING)
        .await;
}

#[tokio::test]
async fn deny_fails_ai_dev_paste_and_reads_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(COUNT_CLIPBOARD_READS).await;

    let paste = ai_dev_paste(&server, "sh");
    ui.wait_until("the page asks to read the clipboard", CLIPBOARD_ASKS)
        .await;
    ui.click("#clipboard-deny").await;
    let pasted = paste.await.unwrap();

    assert_eq!(pasted.status.code(), Some(1));
    assert_eq!(
        stderr_of(&pasted),
        "ai-dev paste: the clipboard read was denied\n"
    );
    assert!(pasted.stdout.is_empty());
    let reads: u64 = ui.eval("window.reads").await;
    assert_eq!(reads, 0);
    ui.wait_until("the bar went away", CLIPBOARD_ASKS_NOTHING)
        .await;
}

#[tokio::test]
async fn enter_typed_while_the_bar_is_up_goes_to_the_terminal_and_allows_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(COUNT_CLIPBOARD_READS).await;
    let paste = ai_dev_paste(&server, "sh");
    ui.wait_until("the page asks to read the clipboard", CLIPBOARD_ASKS)
        .await;

    type_into_the_terminal(&ui.page, "echo typed-under-the-bar").await;

    ui.wait_until(
        "the shell ran what was typed",
        &a_row_reads("typed-under-the-bar"),
    )
    .await;
    assert!(ui.eval::<bool>(CLIPBOARD_ASKS).await, "the bar went away");
    let reads: u64 = ui.eval("window.reads").await;
    assert_eq!(reads, 0);
    assert!(!paste.is_finished(), "the paste ended before an answer");
    ui.click("#clipboard-deny").await;
    assert_eq!(paste.await.unwrap().status.code(), Some(1));
}

#[tokio::test]
async fn a_copy_the_browser_refuses_waits_for_a_tap_on_copy() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_OUTSIDE_A_TAP).await;

    let copy = ai_dev_copy(&server, "sh", "copied without a tap");
    ui.wait_until("the page asks for a tap to copy", CLIPBOARD_ASKS_TO_COPY)
        .await;
    assert_eq!(
        ui.text("#clipboard-copy span").await,
        "A program in this session copied text. Tap Copy to put it on this device's clipboard."
    );
    assert_eq!(ui.text("#clipboard-dismiss").await, "Dismiss");
    assert_eq!(ui.text("#clipboard-copy-now").await, "Copy");
    assert_eq!(written_on(&ui.page).await, "nothing");
    assert!(!copy.is_finished(), "the copy ended before the tap");
    ui.click("#clipboard-copy-now").await;
    let copied = copy.await.unwrap();

    assert!(copied.status.success(), "{}", stderr_of(&copied));
    assert_eq!(written_on(&ui.page).await, "copied without a tap");
    ui.wait_until("the copy bar went away", CLIPBOARD_ASKS_NO_COPY)
        .await;
}

#[tokio::test]
async fn dismiss_fails_ai_dev_copy_and_copies_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_OUTSIDE_A_TAP).await;

    let copy = ai_dev_copy(&server, "sh", "never copied");
    ui.wait_until("the page asks for a tap to copy", CLIPBOARD_ASKS_TO_COPY)
        .await;
    ui.click("#clipboard-dismiss").await;
    let copied = copy.await.unwrap();

    assert_eq!(copied.status.code(), Some(1));
    assert_eq!(stderr_of(&copied), "ai-dev copy: the copy was dismissed\n");
    assert_eq!(written_on(&ui.page).await, "nothing");
    ui.wait_until("the copy bar went away", CLIPBOARD_ASKS_NO_COPY)
        .await;
}

#[tokio::test]
async fn a_newer_copy_takes_the_place_of_one_waiting_for_a_tap() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_OUTSIDE_A_TAP).await;
    let first = ai_dev_copy(&server, "sh", "the first copy");
    ui.wait_until("the page asks for a tap to copy", CLIPBOARD_ASKS_TO_COPY)
        .await;

    let second = ai_dev_copy(&server, "sh", "the second copy");
    let replaced = first.await.unwrap();
    ui.click("#clipboard-copy-now").await;
    let copied = second.await.unwrap();

    assert_eq!(replaced.status.code(), Some(1));
    assert_eq!(
        stderr_of(&replaced),
        "ai-dev copy: a newer copy took its place before Copy was tapped\n"
    );
    assert!(copied.status.success(), "{}", stderr_of(&copied));
    assert_eq!(written_on(&ui.page).await, "the second copy");
}

#[tokio::test]
async fn a_copy_accepted_at_once_takes_the_place_of_one_waiting_for_a_tap() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_OUTSIDE_A_TAP).await;
    let first = ai_dev_copy(&server, "sh", "the first copy");
    ui.wait_until("the page asks for a tap to copy", CLIPBOARD_ASKS_TO_COPY)
        .await;
    let _: bool = ui.eval(KEEP_WRITES_ON_THE_PAGE).await;

    let second = ai_dev_copy(&server, "sh", "the second copy").await.unwrap();
    let replaced = first.await.unwrap();

    assert!(second.status.success(), "{}", stderr_of(&second));
    assert_eq!(
        stderr_of(&replaced),
        "ai-dev copy: a newer copy took its place before Copy was tapped\n"
    );
    assert_eq!(written_on(&ui.page).await, "the second copy");
    ui.wait_until("the copy bar went away", CLIPBOARD_ASKS_NO_COPY)
        .await;
}

#[tokio::test]
async fn a_copy_whose_caller_left_before_the_refusal_asks_for_no_tap() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_A_SECOND_LATER).await;
    let mut copy = ai_dev_in_session(&server, "sh", "copy").spawn().unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = copy.stdin.take().unwrap();
        stdin
            .write_all(b"copied by a caller that left")
            .await
            .unwrap();
    }
    ui.wait_until("the page tried to write", "window.attempts === 1")
        .await;

    copy.kill().await.unwrap();
    ui.wait_until("the browser refused the write", "window.refused")
        .await;

    assert!(
        ui.eval::<bool>(CLIPBOARD_ASKS_NO_COPY).await,
        "the page asks for a tap nobody waits for"
    );
}

#[tokio::test]
async fn a_copy_the_browser_refuses_for_another_reason_fails_at_once() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let _: bool = ui.eval(REFUSE_WRITES_BY_POLICY).await;

    let copied = ai_dev_copy(&server, "sh", "never copied").await.unwrap();

    assert_eq!(
        stderr_of(&copied),
        "ai-dev copy: the browser refused the clipboard: Blocked by policy.\n"
    );
    assert!(ui.eval::<bool>(CLIPBOARD_ASKS_NO_COPY).await);
}

#[tokio::test]
async fn ai_dev_paste_without_an_open_terminal_page_fails_at_once() {
    let server = Server::start();
    let started = Instant::now();

    let pasted = ai_dev_paste(&server, "sh").await.unwrap();

    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(pasted.status.code(), Some(1));
    assert_eq!(
        stderr_of(&pasted),
        "ai-dev paste: no terminal page is open on session sh\n"
    );
}

#[tokio::test]
async fn of_two_pages_the_one_typed_in_last_gets_the_copy() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    let other = ui
        .open_in_another_tab(&server.url("/sessions/sh/terminal"))
        .await;
    wait_on(&other, "the second terminal connected", TERMINAL_CONNECTED).await;
    for page in [&ui.page, &other] {
        let _: bool = page
            .evaluate(KEEP_WRITES_ON_THE_PAGE)
            .await
            .unwrap()
            .into_value()
            .unwrap();
    }

    for (typed_in, text) in [
        (&ui.page, "to-the-first-page"),
        (&other, "to-the-second-page"),
    ] {
        type_into_the_terminal(typed_in, &format!("echo typed-{text}")).await;
        wait_on(
            typed_in,
            "the shell ran what was typed",
            &a_row_reads(&format!("typed-{text}")),
        )
        .await;
        let copy = ai_dev_copy(&server, "sh", text).await.unwrap();
        assert!(copy.status.success(), "{}", stderr_of(&copy));
    }

    assert_eq!(written_on(&ui.page).await, "to-the-first-page");
    assert_eq!(written_on(&other).await, "to-the-second-page");
    assert_eq!(ui.policy_violations().await, Vec::<String>::new());
}

async fn written_on(page: &Page) -> String {
    page.evaluate("window.written ?? 'nothing'")
        .await
        .unwrap()
        .into_value()
        .unwrap()
}

#[tokio::test]
async fn a_session_has_its_name_in_ai_dev_session() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until("the terminal connected", TERMINAL_CONNECTED)
        .await;

    type_into_the_terminal(&ui.page, "echo \"[$AI_DEV_SESSION]\"").await;

    ui.wait_until("the session's name in brackets", &a_row_reads("[sh]"))
        .await;
}

#[tokio::test]
async fn a_session_names_itself_to_pinentry() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    type_into_the_terminal(&ui.page, "echo \"$PINENTRY_USER_DATA\"").await;

    ui.wait_until("ai-dev: and the session's name", &a_row_reads("ai-dev:sh"))
        .await;
}

const A_QUESTION_SHOWS: &str = "!document.getElementById('question').hidden";
const NO_QUESTION_SHOWS: &str = "document.getElementById('question').hidden";
const WHO_ASKS: &str = "document.querySelector('#question span').firstChild.textContent";
const BUTTONS_OF_THE_QUESTION: &str = "[...document.querySelectorAll('#question button')]\
     .filter(button => button.offsetParent !== null).map(button => button.textContent)";

fn ai_dev_asks(
    server: &Server,
    session: &str,
    command: &[&str],
) -> tokio::task::JoinHandle<std::process::Output> {
    let mut ask = ai_dev_in_session(server, session, command[0]);
    ask.args(&command[1..]).stdin(Stdio::null());
    tokio::spawn(async move { ask.output().await.unwrap() })
}

async fn open_the_terminal(ui: &Ui, server: &Server, session: &str) {
    ui.open(&server.url(&format!("/sessions/{session}/terminal")))
        .await;
    ui.wait_until("the terminal connected", TERMINAL_CONNECTED)
        .await;
}

#[tokio::test]
async fn ai_dev_confirm_ends_with_0_on_yes_and_1_on_no() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    let yes = ai_dev_asks(&server, "sh", &["confirm", "Deploy 1.4.0 to production?"]);
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    assert_eq!(
        ui.eval::<String>(WHO_ASKS).await,
        "A program in this session asks:"
    );
    assert_eq!(
        ui.text("#question-text").await,
        "Deploy 1.4.0 to production?"
    );
    assert_eq!(
        ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
        ["No", "Yes"]
    );
    ui.click("#question-yes").await;
    let yes = yes.await.unwrap();
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;

    let no = ai_dev_asks(&server, "sh", &["confirm", "Deploy 1.4.0 to production?"]);
    ui.wait_until("the page asks again", A_QUESTION_SHOWS).await;
    ui.click("#question-no").await;
    let no = no.await.unwrap();

    assert_eq!(yes.status.code(), Some(0), "{}", stderr_of(&yes));
    assert_eq!(no.status.code(), Some(1), "{}", stderr_of(&no));
    assert_eq!(stderr_of(&no), "");
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;
}

#[tokio::test]
async fn ai_dev_choose_prints_the_choice_tapped_and_ends_with_1_on_dismiss() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let choose = ["choose", "Deploy where?", "test", "staging", "production"];

    let picked = ai_dev_asks(&server, "sh", &choose);
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    assert_eq!(ui.text("#question-text").await, "Deploy where?");
    assert_eq!(
        ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
        ["Dismiss", "test", "staging", "production"]
    );
    ui.click("#question-picks [data-pick=\"staging\"]").await;
    let picked = picked.await.unwrap();
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;

    let dismissed = ai_dev_asks(&server, "sh", &choose);
    ui.wait_until("the page asks again", A_QUESTION_SHOWS).await;
    ui.click("#question-dismiss").await;
    let dismissed = dismissed.await.unwrap();

    assert_eq!(picked.status.code(), Some(0), "{}", stderr_of(&picked));
    assert_eq!(String::from_utf8_lossy(&picked.stdout), "staging\n");
    assert_eq!(dismissed.status.code(), Some(1));
    assert!(dismissed.stdout.is_empty());
}

#[tokio::test]
async fn ai_dev_confirm_with_no_page_open_shows_its_bar_on_the_next_terminal_page() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;

    let confirmed = ai_dev_asks(&server, "sh", &["confirm", "Deploy 1.4.0 to production?"]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!confirmed.is_finished(), "{:?}", confirmed.await);
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    ui.click("#question-yes").await;
    let confirmed = confirmed.await.unwrap();

    assert_eq!(
        confirmed.status.code(),
        Some(0),
        "{}",
        stderr_of(&confirmed)
    );
}

#[tokio::test]
async fn ai_dev_confirm_with_passkey_ends_with_0_once_the_passkey_check_passed() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    let confirmed = ai_dev_asks(
        &server,
        "sh",
        &["confirm", "--passkey", "Drop the staging database?"],
    );
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    assert_eq!(
        ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
        ["No", "Confirm with passkey"]
    );
    ui.click("#question-passkey").await;
    let confirmed = confirmed.await.unwrap();

    assert_eq!(
        confirmed.status.code(),
        Some(0),
        "{}",
        stderr_of(&confirmed)
    );
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;
}

#[tokio::test]
async fn ai_dev_confirm_with_passkey_ends_with_2_when_the_browser_refuses_the_check() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let _: bool = ui
        .eval(
            "(() => { navigator.credentials.get = async () => { \
             throw new DOMException('The operation either timed out or was not allowed.', 'NotAllowedError'); }; \
             return true; })()",
        )
        .await;

    let confirmed = ai_dev_asks(
        &server,
        "sh",
        &["confirm", "--passkey", "Drop the staging database?"],
    );
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    ui.click("#question-passkey").await;
    let confirmed = confirmed.await.unwrap();

    assert_eq!(confirmed.status.code(), Some(2));
    assert_eq!(
        stderr_of(&confirmed),
        "ai-dev confirm: the passkey check failed\n"
    );
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;
}

#[tokio::test]
async fn a_second_question_while_one_waits_ends_with_2_at_once() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let first = ai_dev_asks(&server, "sh", &["confirm", "Deploy 1.4.0 to production?"]);
    ui.wait_until("the page asks the first question", A_QUESTION_SHOWS)
        .await;

    let second = ai_dev_asks(
        &server,
        "sh",
        &["choose", "Deploy where?", "test", "staging"],
    )
    .await
    .unwrap();

    assert_eq!(second.status.code(), Some(2));
    assert_eq!(
        stderr_of(&second),
        "ai-dev choose: another question is waiting for its answer\n"
    );
    assert_eq!(
        ui.text("#question-text").await,
        "Deploy 1.4.0 to production?"
    );
    ui.click("#question-no").await;
    assert_eq!(first.await.unwrap().status.code(), Some(1));
}

#[tokio::test]
async fn stopping_ai_dev_confirm_takes_its_bar_away() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let mut confirm = ai_dev_in_session(&server, "sh", "confirm");
    let mut confirm = confirm
        .arg("Deploy 1.4.0 to production?")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;

    confirm.kill().await.unwrap();

    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;
}

#[tokio::test]
async fn a_question_outside_its_limits_ends_with_2_before_any_bar_shows() {
    let server = Server::start();
    let nine_choices = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    let mut choose = vec!["choose", "Deploy where?"];
    choose.extend(nine_choices);

    let asked = ai_dev_asks(&server, "sh", &choose).await.unwrap();

    assert_eq!(asked.status.code(), Some(2));
    assert_eq!(
        stderr_of(&asked),
        "ai-dev choose: a pick has two to eight choices\n"
    );
}

#[tokio::test]
async fn ai_dev_confirm_with_passkey_and_no_text_asks_nothing() {
    let server = Server::start();

    let asked = ai_dev_asks(&server, "sh", &["confirm", "--passkey"])
        .await
        .unwrap();

    assert_eq!(asked.status.code(), Some(2));
    assert_eq!(
        stderr_of(&asked),
        "ai-dev confirm: usage: ai-dev serve | enroll | copy | paste \
         | confirm [--passkey] TEXT | choose TEXT CHOICE... \
         | pinentry [--otherwise PROGRAM] [ARGS]\n"
    );
}

#[tokio::test]
async fn ai_dev_confirm_outside_a_session_ends_with_2() {
    let mut confirm = tokio::process::Command::new(env!("CARGO_BIN_EXE_ai-dev"));
    let confirm = confirm
        .args(["confirm", "Deploy?"])
        .env_clear()
        .output()
        .await
        .unwrap();

    assert_eq!(confirm.status.code(), Some(2));
    assert_eq!(
        stderr_of(&confirm),
        "ai-dev confirm: AI_DEV_SESSION is not set, run it inside an ai-dev session\n"
    );
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_clipboard_ask() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(1280, 900, 1.0, false))
        .await
        .unwrap();
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    type_into_the_terminal(&ui.page, "tmux set status off; PS1='$ '; clear").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    let paste = ai_dev_paste(&server, "sh");
    ui.wait_until("the page asks to read the clipboard", CLIPBOARD_ASKS)
        .await;

    ui.screenshot(&server, "terminal-clipboard-ask").await;

    ui.click("#clipboard-deny").await;
    paste.await.unwrap();
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_clipboard_copy() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(1280, 900, 1.0, false))
        .await
        .unwrap();
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    type_into_the_terminal(&ui.page, "tmux set status off; PS1='$ '; clear").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    let _: bool = ui.eval(REFUSE_WRITES_OUTSIDE_A_TAP).await;
    let copy = ai_dev_copy(&server, "sh", "copied without a tap");
    ui.wait_until("the page asks for a tap to copy", CLIPBOARD_ASKS_TO_COPY)
        .await;

    ui.screenshot(&server, "terminal-clipboard-copy").await;

    ui.click("#clipboard-dismiss").await;
    copy.await.unwrap();
}

const PHONE: (i64, i64) = (412, 860);
const PHONE_HEIGHT_ABOVE_ITS_KEYBOARD: i64 = 430;

async fn screenshot_of_a_question_at_phone_width(screen: &str, command: &[&str]) {
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0, PHONE.1, 1.0, false,
        ))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    type_into_the_terminal(&ui.page, "tmux set status off; PS1='$ '; clear").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    let asked = ai_dev_asks(&server, "sh", command);
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;

    ui.screenshot_at(&server, screen, PHONE.0, PHONE.1).await;

    asked.abort();
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_confirm() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_a_question_at_phone_width(
        "terminal-confirm",
        &["confirm", "Deploy 1.4.0 to production?"],
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_confirm_passkey() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_a_question_at_phone_width(
        "terminal-confirm-passkey",
        &["confirm", "--passkey", "Drop the staging database?"],
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_choose() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_a_question_at_phone_width(
        "terminal-choose",
        &["choose", "Deploy where?", "test", "staging", "production"],
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_block_question() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let id = Agent::of(&server)
        .propose("migrate", "sleep 60", "The release needs the new columns.")
        .await;
    open_detail(&ui, &server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    let asked = ai_dev_asks(&server, "sh", &["confirm", "Run the migration?"]);
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;

    open_detail(&ui, &server, &id).await;
    ui.wait_until(
        "the block says a question waits",
        "!!document.querySelector('.block .why.question')",
    )
    .await;
    ui.screenshot(&server, "block-question").await;

    asked.abort();
}

async fn run_sign_release_into_its_prompt(ui: &Ui, server: &Server) {
    create_bash_session(ui, server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(1280, 900, 1.0, false))
        .await
        .unwrap();
    ui.open(&server.url("/sessions/sh/terminal")).await;
    ui.wait_until("the terminal connected", TERMINAL_CONNECTED)
        .await;
    type_into_the_terminal(&ui.page, "tmux set status off; PS1='$ '; clear").await;
    let id = Agent::of(server)
        .propose(
            "sign-release",
            "printf 'Enter passphrase for key: '; read -rs passphrase; echo; echo 'signed the release commit'",
            "The tag needs a signed commit.",
        )
        .await;
    open_detail(ui, server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the passphrase prompt",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.includes('Enter passphrase'))",
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_block_running() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    run_sign_release_into_its_prompt(&ui, &server).await;

    ui.screenshot(&server, "terminal-block-running").await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_block_ended() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    run_sign_release_into_its_prompt(&ui, &server).await;
    type_into_the_terminal(&ui.page, "example passphrase").await;
    ui.wait_for_the_popup().await;

    ui.screenshot(&server, "terminal-block-ended").await;
}

fn output_box_shows_twenty_lines_at_most(output: &str) -> String {
    format!(
        "(() => {{ const box = document.querySelector({output:?}); const style = getComputedStyle(box); \
const lines = (box.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom)) / parseFloat(style.lineHeight); \
return lines <= 20.01 && lines > 19.5 && box.scrollHeight > box.clientHeight; }})()"
    )
}

fn sits_in_the_window(button: &str) -> String {
    format!(
        "(() => {{ const box = document.querySelector({button:?})?.getBoundingClientRect(); \
return !!box && box.top >= 0 && box.bottom <= innerHeight; }})()"
    )
}

#[tokio::test]
async fn two_thousand_lines_of_output_scroll_in_a_box_that_keeps_the_decision_in_reach() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    let id = agent
        .propose("count", "seq 2000", "to see two thousand lines")
        .await;
    open_detail(&ui, &server, &id).await;
    let block = format!("#b-{id}");

    let popup = ui
        .run_and_wait_for_the_popup(&format!("{block} button.primary"))
        .await;
    assert!(popup.contains("2000"), "{popup}");
    ui.wait_until(
        "the popup's output in a box of twenty lines",
        &output_box_shows_twenty_lines_at_most("#ended pre.out"),
    )
    .await;
    ui.wait_until(
        "Let agent read in the window",
        &sits_in_the_window("#ended button.ok"),
    )
    .await;

    open_detail(&ui, &server, &id).await;
    let _: bool = ui
        .eval(&format!(
            "(() => {{ document.querySelector('{block} details[data-fold=output]').open = true; \
             document.querySelector('{block} .actions.decide button.ok').scrollIntoView({{ block: 'end' }}); return true; }})()"
        ))
        .await;
    ui.wait_until(
        "the block's output in a box of twenty lines",
        &output_box_shows_twenty_lines_at_most(&format!("{block} pre.out")),
    )
    .await;
    let output_bottom_to_decision: f64 = ui
        .eval(&format!(
            "document.querySelector('{block} .actions.decide button.ok').getBoundingClientRect().top - \
             document.querySelector('{block} pre.out').getBoundingClientRect().bottom"
        ))
        .await;
    assert!(
        output_bottom_to_decision < 100.0,
        "Let agent read sits {output_bottom_to_decision}px below the output"
    );
}

async fn on_a_desktop(ui: &Ui) {
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(1280, 900, 1.0, false))
        .await
        .unwrap();
}

async fn on_a_phone(ui: &Ui) {
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(390, 844, 2.0, true))
        .await
        .unwrap();
}

#[tokio::test]
async fn on_a_phone_more_opens_a_sheet_with_profiles_and_sign_out_that_escape_and_the_scrim_close()
{
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/buttons")).await;
    let sheet_shows = "getComputedStyle(document.querySelector('.tabbar .sheet')).display !== 'none' \
         && !document.querySelector('.scrim').hidden";
    let sheet_hidden = "getComputedStyle(document.querySelector('.tabbar .sheet')).display === 'none' \
         && document.querySelector('.scrim').hidden";

    ui.click(".tabbar .more > button.tab").await;
    ui.wait_until("the More sheet opened", sheet_shows).await;
    assert_eq!(
        ui.text(".tabbar .sheet")
            .await
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["Profiles", "Sign", "out"]
    );
    ui.press(".tabbar .more > button.tab", "Escape").await;
    ui.wait_until("Escape closed the More sheet", sheet_hidden)
        .await;

    ui.click(".tabbar .more > button.tab").await;
    ui.wait_until("the More sheet opened again", sheet_shows)
        .await;
    ui.eval::<bool>("(document.querySelector('.scrim').click(), true)")
        .await;
    ui.wait_until("the scrim closed the More sheet", sheet_hidden)
        .await;
}

#[tokio::test]
async fn on_a_phone_the_find_tab_opens_the_finder() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/buttons")).await;

    ui.click(".tabbar a.tab[href='#find']").await;

    ui.wait_until(
        "the finder opened with its field focused",
        "document.activeElement === document.querySelector('#finder input')",
    )
    .await;
}

#[tokio::test]
async fn a_pressed_button_of_a_plain_form_shows_a_spinner_and_its_working_word_and_the_bar_at_the_top()
 {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    ui.open(&server.url("/profiles")).await;

    let pressed: Value = ui
        .eval(
            "(() => { addEventListener('submit', (event) => event.preventDefault()); \
             const form = document.querySelector('form[action=\"/profiles\"]'); \
             form.querySelector('[name=name]').value = 'prod'; \
             const button = form.querySelector('button'); \
             form.requestSubmit(button); \
             return { label: button.innerHTML, disabled: button.disabled, \
                      navigating: document.documentElement.classList.contains('is-navigating') }; })()",
        )
        .await;

    assert_eq!(
        pressed,
        serde_json::json!({
            "label": "<span class=\"spin\"></span>Creating…",
            "disabled": true,
            "navigating": true,
        })
    );
}

#[tokio::test]
async fn ran_starts_folded_on_a_phone_and_a_group_unfolded_stays_open_after_the_list_is_redrawn() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    ui.open(&server.url("/buttons")).await;
    let redraw = "(() => { \
         const groups = '<div id=\"groups\"><details class=\"grp\" data-group=\"asks\" open><summary>Asks to run</summary></details>\
<details class=\"grp\" data-group=\"ran\" open><summary>Ran</summary></details></div>'; \
         if (!document.getElementById('groups')) document.querySelector('main').insertAdjacentHTML('beforeend', '<div id=\"groups\"></div>'); \
         htmx.swap('#groups', groups, { swapStyle: 'outerHTML' }); return true; })()";
    let ran = "document.querySelector('details.grp[data-group=ran]')";

    ui.eval::<bool>(redraw).await;
    ui.wait_until(
        "Ran folded and Asks to run open",
        &format!(
            "{ran}.open === false && document.querySelector('details.grp[data-group=asks]').open"
        ),
    )
    .await;

    ui.click("details.grp[data-group=ran] > summary").await;
    ui.wait_until("Ran unfolded", &format!("{ran}.open")).await;
    ui.eval::<bool>(redraw).await;
    ui.wait_until(
        "Ran stays open after the redraw",
        &format!("{ran}.open === true"),
    )
    .await;
}

const THE_PASSPHRASE_BAR_SHOWS: &str = "!document.getElementById('passphrase').hidden";
const NO_PASSPHRASE_BAR_SHOWS: &str = "document.getElementById('passphrase').hidden";
const WHO_ASKS_FOR_THE_PASSPHRASE: &str =
    "document.querySelector('#passphrase span').firstChild.textContent";
const THE_PASSPHRASE_FIELD_HAS_THE_KEYBOARD: &str =
    "document.activeElement === document.getElementById('passphrase-field')";
const THE_TERMINAL_HAS_THE_KEYBOARD: &str =
    "document.activeElement === document.querySelector('.xterm-helper-textarea')";
const NOTHING_HAS_THE_KEYBOARD: &str = "document.activeElement === document.body";
const UNLOCK_THE_KEY: &str = "SETDESC Please enter the passphrase to unlock the OpenPGP secret key:%0A\
%22Dev Owner <owner@example.com>%22%0A255-bit EDDSA key, ID 1A2B3C4D5E6F7081,%0Acreated 2025-03-02.\n\
SETPROMPT Passphrase:\n";
const DELETE_THE_KEY: &str = "SETDESC Do you really want to delete the key identified by keygrip%0A  \
0123456789ABCDEF0123456789ABCDEF01234567%0A  %22Dev Owner <owner@example.com>%22?\n\
SETOK Delete key\nSETNOTOK No\n";

struct GpgPrompt {
    pinentry: tokio::process::Child,
    commands: tokio::process::ChildStdin,
}

impl GpgPrompt {
    async fn start(server: &Server, session: &str, commands: &str) -> GpgPrompt {
        let mut pinentry = ai_dev_in_session(server, session, "pinentry")
            .env_remove("AI_DEV_SESSION")
            .env("PINENTRY_USER_DATA", format!("ai-dev:{session}"))
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut prompt = GpgPrompt {
            commands: pinentry.stdin.take().unwrap(),
            pinentry,
        };
        prompt.send(commands).await;
        prompt
    }

    async fn send(&mut self, commands: &str) {
        use tokio::io::AsyncWriteExt;
        self.commands.write_all(commands.as_bytes()).await.unwrap();
    }

    async fn last_response_of(mut self) -> String {
        self.send("BYE\n").await;
        let output = tokio::time::timeout(WAIT, self.pinentry.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        let responses = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<&str> = responses.lines().collect();
        let [.., answer, "OK closing connection"] = lines.as_slice() else {
            panic!("{responses}");
        };
        match lines.as_slice() {
            [.., data, "OK", _] if data.starts_with("D ") => data.to_string(),
            _ => answer.to_string(),
        }
    }
}

impl Ui {
    async fn wait_for_the_passphrase_bar(&self) {
        self.wait_until("the page asks for the passphrase", THE_PASSPHRASE_BAR_SHOWS)
            .await;
    }

    async fn type_the_passphrase(&self, passphrase: &str) {
        self.page
            .find_element("#passphrase-field")
            .await
            .unwrap()
            .type_str(passphrase)
            .await
            .unwrap();
    }

    async fn value_of_the_passphrase_field(&self) -> String {
        self.eval("document.getElementById('passphrase-field').value")
            .await
    }
}

fn files_containing(folder: &std::path::Path, text: &str) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| match path.metadata() {
            Ok(found) if found.is_dir() => files_containing(&path, text),
            Ok(found) if found.is_file() => {
                let content = std::fs::read(&path).unwrap();
                let holds_it = String::from_utf8_lossy(&content).contains(text);
                holds_it.then_some(path).into_iter().collect()
            }
            _ => Vec::new(),
        })
        .collect()
}

#[tokio::test]
async fn gpgs_passphrase_prompt_shows_its_text_in_the_bar_and_gets_what_is_typed_there() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    let prompt = GpgPrompt::start(&server, "sh", &format!("{UNLOCK_THE_KEY}GETPIN\n")).await;
    ui.wait_for_the_passphrase_bar().await;
    assert_eq!(
        ui.eval::<String>(WHO_ASKS_FOR_THE_PASSPHRASE).await,
        "A program in this session asks for a passphrase:"
    );
    assert_eq!(
        ui.text("#passphrase-text").await,
        "Please enter the passphrase to unlock the OpenPGP secret key:\n\
         \"Dev Owner <owner@example.com>\"\n\
         255-bit EDDSA key, ID 1A2B3C4D5E6F7081,\n\
         created 2025-03-02."
    );
    assert_eq!(ui.text("#passphrase-error").await, "");
    assert!(ui.eval::<bool>(THE_PASSPHRASE_FIELD_HAS_THE_KEYBOARD).await);
    ui.type_the_passphrase("correct horse%battery").await;
    ui.press("#passphrase-field", "Enter").await;
    let answer = prompt.last_response_of().await;
    ui.wait_until("the bar went away", NO_PASSPHRASE_BAR_SHOWS)
        .await;

    assert_eq!(answer, "D correct horse%25battery");
    assert!(ui.eval::<bool>(THE_TERMINAL_HAS_THE_KEYBOARD).await);
    assert_eq!(ui.value_of_the_passphrase_field().await, "");
    type_into_the_terminal(&ui.page, "echo typed after").await;
    ui.wait_until("the terminal takes keys again", &a_row_reads("typed after"))
        .await;
    assert_eq!(
        files_containing(server.dir.path(), "correct horse"),
        Vec::<PathBuf>::new()
    );
    assert_ne!(
        files_containing(server.dir.path(), "typed after"),
        Vec::<PathBuf>::new()
    );
}

#[tokio::test]
async fn a_wrong_passphrase_shows_gpgs_error_in_the_next_bar_only() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    let mut prompt = GpgPrompt::start(
        &server,
        "sh",
        "SETERROR Bad Passphrase (try 2 of 3)\nGETPIN\n",
    )
    .await;
    ui.wait_for_the_passphrase_bar().await;
    assert_eq!(
        ui.text("#passphrase-error").await,
        "Bad Passphrase (try 2 of 3)"
    );
    ui.type_the_passphrase("wrong").await;
    ui.click("#passphrase-ok").await;
    ui.wait_until("the bar went away", NO_PASSPHRASE_BAR_SHOWS)
        .await;

    prompt.send("GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    assert_eq!(ui.text("#passphrase-error").await, "");
    assert_eq!(ui.value_of_the_passphrase_field().await, "");
    ui.type_the_passphrase("right").await;
    ui.click("#passphrase-ok").await;

    assert_eq!(prompt.last_response_of().await, "D right");
}

#[tokio::test]
async fn cancel_and_esc_end_gpgs_prompt_as_cancelled() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    let cancelled = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("half typed").await;
    ui.click("#passphrase-cancel").await;
    let cancelled = cancelled.last_response_of().await;
    ui.wait_until("the bar went away", NO_PASSPHRASE_BAR_SHOWS)
        .await;
    assert_eq!(ui.value_of_the_passphrase_field().await, "");

    let escaped = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.press("#passphrase-field", "Escape").await;
    let escaped = escaped.last_response_of().await;

    assert_eq!(cancelled, "ERR 83886179 Operation cancelled");
    assert_eq!(escaped, "ERR 83886179 Operation cancelled");
    assert!(ui.eval::<bool>(THE_TERMINAL_HAS_THE_KEYBOARD).await);
}

#[tokio::test]
async fn gpgs_yes_or_no_shows_its_own_labels_and_each_button_has_its_answer() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;

    for (button, expected) in [
        ("#question-yes", "OK"),
        ("#question-no", "ERR 83886194 Not confirmed"),
        ("#question-dismiss", "ERR 83886179 Operation cancelled"),
    ] {
        let prompt = GpgPrompt::start(&server, "sh", &format!("{DELETE_THE_KEY}CONFIRM\n")).await;
        ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
            .await;
        assert_eq!(
            ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
            ["No", "Cancel", "Delete key"]
        );
        ui.click(button).await;

        assert_eq!(prompt.last_response_of().await, expected, "{button}");
        ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;
    }

    let notice = GpgPrompt::start(&server, "sh", "SETDESC Card removed.\nMESSAGE\n").await;
    ui.wait_until("the page shows the notice", A_QUESTION_SHOWS)
        .await;
    assert_eq!(
        ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
        ["OK"]
    );
    ui.click("#question-yes").await;
    assert_eq!(notice.last_response_of().await, "OK");
    ui.wait_until("the bar went away", NO_QUESTION_SHOWS).await;

    let confirm = ai_dev_asks(&server, "sh", &["confirm", "Deploy?"]);
    ui.wait_until("the page asks the question", A_QUESTION_SHOWS)
        .await;
    assert_eq!(
        ui.eval::<Vec<String>>(BUTTONS_OF_THE_QUESTION).await,
        ["No", "Yes"]
    );
    ui.click("#question-yes").await;
    assert_eq!(confirm.await.unwrap().status.code(), Some(0));
}

#[tokio::test]
async fn a_text_of_many_lines_leaves_the_first_line_of_the_bar_in_view() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0, PHONE.1, 1.0, false,
        ))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    let _: bool = ui
        .eval(&format!(
            "(() => {{ Object.defineProperty(visualViewport, 'height', {{ value: {PHONE_HEIGHT_ABOVE_ITS_KEYBOARD} }}); \
             visualViewport.dispatchEvent(new Event('resize')); return true; }})()"
        ))
        .await;

    let _prompt = GpgPrompt::start(
        &server,
        "sh",
        &format!(
            "SETDESC {}\nSETERROR {}\nGETPIN\n",
            "line%0A".repeat(190),
            "wrong ".repeat(33)
        ),
    )
    .await;
    ui.wait_for_the_passphrase_bar().await;

    assert!(
        ui.eval::<bool>(
            "(() => { const top = selector => document.querySelector(selector).getBoundingClientRect().top; \
             return top('#passphrase span') >= top('#screen'); })()"
        )
        .await
    );
}

#[tokio::test]
async fn a_block_whose_passphrase_came_through_the_bar_waits_for_let_agent_read() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let agent = Agent::of(&server);
    create_bash_session(&ui, &server, "sh").await;
    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=ask&read_policy=auto&idle_minutes=30",
    )
    .await;
    let asks_for_a_passphrase = format!(
        "printf 'GETPIN\\nBYE\\n' | {} pinentry",
        env!("CARGO_BIN_EXE_ai-dev")
    );
    let name = "decrypt";
    let id = agent
        .propose(name, &asks_for_a_passphrase, "to decrypt")
        .await;
    open_detail(&ui, &server, &id).await;

    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("correct horse").await;
    ui.press("#passphrase-field", "Enter").await;
    let popup = ui.wait_for_the_popup().await;

    assert!(
        popup.contains("You typed into this block, so the agent reads it only after you allow it."),
        "{popup}"
    );
    let read = agent.call("read_block", json!({ "name": name })).await;
    assert_eq!(
        read["output"], "finished, waiting for the owner to release the output",
        "{read}"
    );
}

#[tokio::test]
async fn a_block_that_ends_while_a_passphrase_is_typed_leaves_the_keyboard_with_the_field() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let id = Agent::of(&server)
        .propose("short", "sleep 3", "to end meanwhile")
        .await;
    open_detail(&ui, &server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the block runs",
        "document.getElementById('running-line')?.innerText.includes('Block short')",
    )
    .await;
    let prompt = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("correct ").await;
    ui.wait_until(
        "the block ended",
        "document.getElementById('banner').hidden",
    )
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    assert!(!ui.eval::<bool>(POPUP_SHOWS).await);
    assert!(ui.eval::<bool>(THE_PASSPHRASE_FIELD_HAS_THE_KEYBOARD).await);
    ui.type_the_passphrase("horse").await;
    ui.press("#passphrase-field", "Enter").await;

    assert_eq!(prompt.last_response_of().await, "D correct horse");
    assert!(ui.wait_for_the_popup().await.contains("Let agent read"));
}

#[tokio::test]
async fn the_key_row_types_into_the_passphrase_and_its_esc_cancels() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.set_the_key_row_to("on").await;

    let typed = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("correct").await;
    ui.click("[data-key=\"-\"]").await;
    assert!(ui.eval::<bool>(THE_PASSPHRASE_FIELD_HAS_THE_KEYBOARD).await);
    ui.type_the_passphrase("horse").await;
    ui.click("#passphrase-ok").await;
    assert_eq!(typed.last_response_of().await, "D correct-horse");
    ui.wait_until("the bar went away", NO_PASSPHRASE_BAR_SHOWS)
        .await;

    let cancelled = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.click("[data-key=\"esc\"]").await;
    assert_eq!(
        cancelled.last_response_of().await,
        "ERR 83886179 Operation cancelled"
    );
}

#[tokio::test]
async fn stopping_gpgs_prompt_empties_the_field_and_keeps_the_keyboard_off_until_a_tap() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let mut prompt = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("half typed").await;

    prompt.pinentry.kill().await.unwrap();

    ui.wait_until("the bar went away", NO_PASSPHRASE_BAR_SHOWS)
        .await;
    assert_eq!(ui.value_of_the_passphrase_field().await, "");
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
    ui.click("#screen").await;
    assert!(ui.eval::<bool>(THE_TERMINAL_HAS_THE_KEYBOARD).await);
}

#[tokio::test]
async fn the_popup_of_a_block_that_ends_with_its_gpg_leaves_the_keyboard_off() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let id = Agent::of(&server)
        .propose("short", "sleep 3", "to end after its gpg")
        .await;
    open_detail(&ui, &server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the block runs",
        "document.getElementById('running-line')?.innerText.includes('Block short')",
    )
    .await;
    let mut prompt = GpgPrompt::start(&server, "sh", "GETPIN\n").await;
    ui.wait_for_the_passphrase_bar().await;
    ui.type_the_passphrase("half typed").await;

    prompt.pinentry.kill().await.unwrap();

    ui.wait_for_the_popup().await;
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
}

async fn screenshot_of_gpgs_prompt_at_phone_width(screen: &str, commands: &str, shows: &str) {
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0, PHONE.1, 1.0, false,
        ))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    type_into_the_terminal(&ui.page, "tmux set status off; PS1='$ '; clear").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    let _prompt = GpgPrompt::start(&server, "sh", commands).await;
    ui.wait_until("the page asks", shows).await;

    ui.screenshot_at(&server, screen, PHONE.0, PHONE.1).await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_passphrase() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_gpgs_prompt_at_phone_width(
        "terminal-passphrase",
        &format!("{UNLOCK_THE_KEY}GETPIN\n"),
        THE_PASSPHRASE_BAR_SHOWS,
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_passphrase_wrong() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_gpgs_prompt_at_phone_width(
        "terminal-passphrase-wrong",
        &format!("{UNLOCK_THE_KEY}SETERROR Bad Passphrase (try 2 of 3)\nGETPIN\n"),
        THE_PASSPHRASE_BAR_SHOWS,
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_gpg_confirm() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    screenshot_of_gpgs_prompt_at_phone_width(
        "terminal-gpg-confirm",
        &format!("{DELETE_THE_KEY}CONFIRM\n"),
        A_QUESTION_SHOWS,
    )
    .await;
}

const NOTCH: f64 = 120.0;
const FIRST_ROW_NUMBER: &str =
    "parseInt(document.querySelector('.xterm-rows > div').textContent, 10)";
const PRINT_200_LINES: &str = "seq 1 200";
const LONGER_THAN_A_HOLD: Duration = Duration::from_millis(700);
const COPY_SHOWS: &str = "!document.getElementById('selection').hidden";
const NOTHING_IS_SELECTED: &str = "document.getElementById('selection').hidden";

struct Place {
    first_letter: (f64, f64),
    last_letter: (f64, f64),
}

#[derive(Debug, Default, serde::Serialize)]
struct LiftEveryFinger {
    r#type: TouchEnd,
    #[serde(rename = "touchPoints")]
    touch_points: [TouchPoint; 0],
}

#[derive(Debug, Default, serde::Serialize)]
enum TouchEnd {
    #[default]
    #[serde(rename = "touchEnd")]
    TouchEnd,
}

impl Method for LiftEveryFinger {
    fn identifier(&self) -> MethodId {
        DispatchTouchEventParams::IDENTIFIER.into()
    }
}

impl BrowserCommand for LiftEveryFinger {
    type Response = DispatchTouchEventReturns;
}

fn two_fingers(x: f64, y: f64) -> [(f64, f64); 2] {
    [(x - 30.0, y), (x + 30.0, y)]
}

async fn open_the_terminal_over_200_lines(ui: &Ui, server: &Server) {
    create_bash_session(ui, server, "sh").await;
    open_the_terminal(ui, server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    type_into_the_terminal(&ui.page, PRINT_200_LINES).await;
    ui.wait_until("200 lines printed", &a_row_reads("200"))
        .await;
    ui.wait_until("the prompt after the lines", A_PROMPT_IS_THE_LAST_LINE)
        .await;
}

const A_PROMPT_IS_THE_LAST_LINE: &str = "(() => { \
     const written = [...document.querySelectorAll('.xterm-rows > div')].slice(0, -1) \
       .map(row => row.textContent.trim()).filter(Boolean); \
     return written.at(-1).endsWith('$'); })()";

async fn last_line_of_the_pane(server: &Server) -> String {
    tmux(server, &["capture-pane", "-p", "-t", "=sh:"])
        .await
        .lines()
        .last()
        .unwrap_or_default()
        .trim_end()
        .to_string()
}

impl Ui {
    async fn middle_of_the_terminal(&self) -> (f64, f64) {
        self.eval(
            "(() => { const box = document.querySelector('.xterm-screen').getBoundingClientRect(); \
             return [box.left + box.width / 2, box.top + box.height / 2]; })()",
        )
        .await
    }

    async fn turn_the_wheel(&self, delta: f64) {
        let (x, y) = self.middle_of_the_terminal().await;
        self.page
            .execute(
                DispatchMouseEventParams::builder()
                    .r#type(DispatchMouseEventType::MouseWheel)
                    .x(x)
                    .y(y)
                    .delta_x(0.0)
                    .delta_y(delta)
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap();
    }

    async fn touch(&self, kind: DispatchTouchEventType, x: f64, y: f64) {
        self.touch_with_fingers(kind, &[(x, y)]).await;
    }

    async fn touch_with_fingers(&self, kind: DispatchTouchEventType, fingers: &[(f64, f64)]) {
        let points = fingers.iter().enumerate().map(|(id, (x, y))| {
            TouchPoint::builder()
                .x(*x)
                .y(*y)
                .id(id as f64)
                .build()
                .unwrap()
        });
        self.page
            .execute(
                DispatchTouchEventParams::builder()
                    .r#type(kind)
                    .touch_points(points)
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap();
    }

    async fn drag_two_fingers(&self, pixels: f64) {
        const MOVES: usize = 10;
        let (x, middle) = self.middle_of_the_terminal().await;
        let start = middle - pixels / 2.0;
        self.touch_with_fingers(DispatchTouchEventType::TouchStart, &two_fingers(x, start))
            .await;
        for step in 1..=MOVES {
            let y = start + pixels * step as f64 / MOVES as f64;
            self.touch_with_fingers(DispatchTouchEventType::TouchMove, &two_fingers(x, y))
                .await;
        }
        self.lift_every_finger().await;
    }

    async fn drag_one_finger(&self, from: (f64, f64), to: (f64, f64)) {
        const MOVES: usize = 10;
        self.touch(DispatchTouchEventType::TouchStart, from.0, from.1)
            .await;
        for step in 1..=MOVES {
            let moved = step as f64 / MOVES as f64;
            let x = from.0 + (to.0 - from.0) * moved;
            let y = from.1 + (to.1 - from.1) * moved;
            self.touch(DispatchTouchEventType::TouchMove, x, y).await;
        }
        self.lift_every_finger().await;
    }

    async fn that_meet(&self, ids: &[&str]) -> Vec<String> {
        self.eval(&format!(
            "(() => {{ const ids = {ids:?}; \
             const box = id => document.getElementById(id).getBoundingClientRect(); \
             const meet = (one, other) => one.left < other.right && other.left < one.right \
               && one.top < other.bottom && other.top < one.bottom; \
             return ids.flatMap((id, at) => ids.slice(at + 1) \
               .filter(other => meet(box(id), box(other))).map(other => `${{id}} over ${{other}}`)); }})()",
        ))
        .await
    }

    async fn hold_a_finger(&self, (x, y): (f64, f64)) {
        self.touch(DispatchTouchEventType::TouchStart, x, y).await;
        tokio::time::sleep(LONGER_THAN_A_HOLD).await;
        self.lift_every_finger().await;
    }

    async fn tap(&self, (x, y): (f64, f64)) {
        self.touch(DispatchTouchEventType::TouchStart, x, y).await;
        self.lift_every_finger().await;
    }

    async fn lift_every_finger(&self) {
        self.page.execute(LiftEveryFinger::default()).await.unwrap();
    }

    async fn middle_of(&self, selector: &str) -> (f64, f64) {
        self.eval(&format!(
            "(() => {{ const box = document.querySelector({selector:?}).getBoundingClientRect(); \
             return [box.left + box.width / 2, box.top + box.height / 2]; }})()"
        ))
        .await
    }

    async fn place_of(&self, word: &str, line: &str) -> Place {
        let (first_letter, last_letter, y) = self
            .eval(&format!(
                "(() => {{ const row = [...document.querySelectorAll('.xterm-rows > div')] \
                   .find(row => row.textContent.trim() === {line:?}); \
                 const letters = row.textContent; \
                 const spans = [...row.querySelectorAll('span')].map(span => span.getBoundingClientRect()); \
                 const box = spans[0]; \
                 const width = (spans.at(-1).right - box.left) / letters.length; \
                 const first = letters.indexOf({word:?}); \
                 const middleOf = letter => box.left + (letter + .5) * width; \
                 return [middleOf(first), middleOf(first + {word:?}.length - 1), box.top + box.height / 2]; }})()"
            ))
            .await;
        Place {
            first_letter: (first_letter, y),
            last_letter: (last_letter, y),
        }
    }

    async fn select_with_the_mouse(&self, word: Place) {
        const MORE_THAN_HALF_OF_THE_LETTER: f64 = 2.0;
        let (x, y) = word.last_letter;
        self.press_drag_and_release_the_mouse(
            word.first_letter,
            (x + MORE_THAN_HALF_OF_THE_LETTER, y),
        )
        .await;
    }

    async fn take_the_selected_text(&self) -> String {
        self.eval(
            "(() => { const copy = new ClipboardEvent('copy', { clipboardData: new DataTransfer(), bubbles: true }); \
             document.querySelector('.xterm').dispatchEvent(copy); \
             return copy.clipboardData.getData('text/plain'); })()",
        )
        .await
    }

    async fn let_go_of_the_keyboard(&self) {
        let _: bool = self
            .eval("(() => { document.activeElement.blur(); return true; })()")
            .await;
    }

    async fn press_drag_and_release_the_mouse(&self, from: (f64, f64), to: (f64, f64)) {
        self.use_the_mouse(DispatchMouseEventType::MousePressed, from, 1)
            .await;
        self.use_the_mouse(DispatchMouseEventType::MouseMoved, to, 1)
            .await;
        self.use_the_mouse(DispatchMouseEventType::MouseReleased, to, 1)
            .await;
    }

    async fn use_the_mouse(&self, kind: DispatchMouseEventType, (x, y): (f64, f64), clicks: i64) {
        self.page
            .execute(
                DispatchMouseEventParams::builder()
                    .r#type(kind)
                    .x(x)
                    .y(y)
                    .button(MouseButton::Left)
                    .buttons(1)
                    .click_count(clicks)
                    .build()
                    .unwrap(),
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_wheel_turn_shows_older_lines_and_leaves_the_prompt_empty() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;

    ui.turn_the_wheel(-NOTCH).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let prompt = last_line_of_the_pane(&server).await;
    assert!(prompt.ends_with('$'), "the prompt line reads {prompt:?}");
    ui.wait_until(
        "older lines show",
        &format!("{FIRST_ROW_NUMBER} < {first_row}"),
    )
    .await;

    ui.turn_the_wheel(10.0 * NOTCH).await;
    wait_for_the_pane(&server, "#{pane_in_mode}", "0").await;
}

#[tokio::test]
async fn a_key_right_after_a_wheel_turn_ends_on_the_newest_line() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_200_lines(&ui, &server).await;

    let _: bool = ui
        .eval(
            "(() => { const wheel = () => document.querySelector('.xterm').dispatchEvent( \
               new WheelEvent('wheel', { deltaMode: 1, deltaY: -3, bubbles: true, cancelable: true })); \
             wheel(); wheel(); \
             document.querySelector('#keys [data-key=\"~\"]').click(); return true; })()",
        )
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let prompt = last_line_of_the_pane(&server).await;
    assert!(prompt.ends_with("$ ~"), "the prompt line reads {prompt:?}");
    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn a_key_stops_a_wheel_that_glides_on() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;

    let _: bool = ui
        .eval(
            "(async () => { const glide = async () => { for (let turn = 0; turn < 20; turn++) { \
               document.querySelector('.xterm').dispatchEvent( \
                 new WheelEvent('wheel', { deltaMode: 1, deltaY: -1, bubbles: true, cancelable: true })); \
               await new Promise(done => setTimeout(done, 16)); } }; \
             await glide(); \
             document.querySelector('#keys [data-key=\"~\"]').click(); \
             await glide(); return true; })()",
        )
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");

    ui.turn_the_wheel(-120.0).await;
    ui.wait_until(
        "a new turn of the wheel shows older lines",
        &format!("{FIRST_ROW_NUMBER} < {first_row}"),
    )
    .await;
}

#[tokio::test]
async fn a_wheel_turn_with_no_history_keeps_new_lines_showing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    type_into_the_terminal(&ui.page, "echo early; sleep 3; echo late").await;
    ui.wait_until("the first line", &a_row_reads("early")).await;
    assert_eq!(pane_of(&server, "sh", "#{history_size}").await, "0");

    ui.turn_the_wheel(-NOTCH).await;

    ui.wait_until("the line printed after the turn", &a_row_reads("late"))
        .await;
}

#[tokio::test]
async fn a_drag_of_two_fingers_shows_older_lines() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;

    ui.drag_two_fingers(200.0).await;

    ui.wait_until(
        "older lines show",
        &format!("{FIRST_ROW_NUMBER} < {first_row}"),
    )
    .await;
}

#[tokio::test]
async fn a_finger_put_down_elsewhere_starts_a_drag_of_its_own() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;

    let _: bool = ui
        .eval(
            "(() => { const target = document.querySelector('.xterm'); \
             const send = (type, ...heights) => { \
               const touches = heights.flatMap(clientY => [0, 1].map(identifier => \
                 new Touch({ identifier, target, clientX: 100 + 60 * identifier, clientY }))); \
               target.dispatchEvent(new TouchEvent(type, { \
                 touches, changedTouches: touches, bubbles: true, cancelable: true })); }; \
             send('touchstart', 100); send('touchmove', 101); send('touchend'); \
             send('touchstart', 500); send('touchmove', 501); send('touchend'); return true; })()",
        )
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn a_thumb_on_the_key_row_is_no_second_finger() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    ui.set_the_key_row_to("on").await;
    let (from, to) = (
        ui.place_of("190", "190").await,
        ui.place_of("192", "192").await,
    );
    let thumb: (f64, f64) = ui
        .eval(
            "(() => { const box = document.querySelector('#keys').getBoundingClientRect(); \
             return [box.left + 2, box.top + 2]; })()",
        )
        .await;

    ui.touch_with_fingers(DispatchTouchEventType::TouchStart, &[thumb])
        .await;
    ui.touch_with_fingers(
        DispatchTouchEventType::TouchStart,
        &[thumb, from.first_letter],
    )
    .await;
    ui.touch_with_fingers(DispatchTouchEventType::TouchMove, &[thumb, to.last_letter])
        .await;
    ui.lift_every_finger().await;

    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "190\n191\n192");
    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn a_fast_finger_drag_stays_the_pages() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let _: bool = ui
        .eval(
            "(() => { window.cancelable = []; \
             document.addEventListener('touchmove', event => window.cancelable.push(event.cancelable), true); \
             return true; })()",
        )
        .await;

    let (x, middle) = ui.middle_of_the_terminal().await;
    let start = middle - 200.0;
    ui.touch_with_fingers(DispatchTouchEventType::TouchStart, &two_fingers(x, start))
        .await;
    let sideways_within_a_row = (x + 30.0, start + 5.0);
    let then_down = [100.0, 200.0, 300.0, 400.0].map(|moved| (x + 30.0, start + moved));
    for (x, y) in std::iter::once(sideways_within_a_row).chain(then_down) {
        ui.touch_with_fingers(DispatchTouchEventType::TouchMove, &two_fingers(x, y))
            .await;
    }

    ui.wait_until(
        "the page got the moves of the fingers",
        "window.cancelable.length > 4",
    )
    .await;
    let cancelable: Vec<bool> = ui.eval("window.cancelable").await;
    assert!(!cancelable.contains(&false), "{cancelable:?}");
}

#[tokio::test]
async fn a_wheel_and_two_fingers_scroll_less() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    let lines = server.dir.path().join("lines");
    std::fs::write(
        &lines,
        (1..=200).map(|n| format!("{n}\n")).collect::<String>(),
    )
    .unwrap();
    type_into_the_terminal(
        &ui.page,
        &format!("LESS= {} {}", on_path("less").display(), lines.display()),
    )
    .await;
    ui.wait_until("less opened", &format!("{FIRST_ROW_NUMBER} === 1"))
        .await;

    ui.turn_the_wheel(NOTCH).await;
    ui.wait_until("the wheel moved less", &format!("{FIRST_ROW_NUMBER} > 1"))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let after_the_wheel: i64 = ui.eval(FIRST_ROW_NUMBER).await;
    ui.drag_two_fingers(-200.0).await;

    ui.wait_until(
        "the fingers moved less",
        &format!("{FIRST_ROW_NUMBER} > {after_the_wheel}"),
    )
    .await;
}

#[tokio::test]
async fn a_wheel_turn_over_a_running_block_stays_out_of_its_output() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let id = Agent::of(&server)
        .propose("counts", "echo start; sleep 4; echo end", "to wait")
        .await;
    open_detail(&ui, &server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until("the block started", &a_row_reads("start"))
        .await;

    for _ in 0..3 {
        ui.turn_the_wheel(-NOTCH).await;
    }
    ui.wait_for_the_popup().await;

    assert_eq!(ui.text("#ended pre.out").await.trim(), "start\nend");
}

#[tokio::test]
async fn a_mouse_drag_still_selects_in_the_browser() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    type_into_the_terminal(&ui.page, "echo select''-me").await;
    ui.wait_until("the line to select", &a_row_reads("select-me"))
        .await;
    let word = ui.place_of("select-me", "select-me").await;

    ui.select_with_the_mouse(word).await;

    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "select-me");
}

const WHEEL_REPORTS: &str =
    "(document.querySelector('.xterm-rows').textContent.match(/\\^\\[\\[<64;/g) ?? []).length";

const MOUSE_REPORTS: &str =
    "(document.querySelector('.xterm-rows').textContent.match(/\\^\\[\\[</g) ?? []).length";

#[tokio::test]
async fn a_program_that_reads_the_mouse_gets_the_wheel() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    type_into_the_terminal(
        &ui.page,
        "clear; printf '\\e[?1000h\\e[?1006h'; echo reads; cat -v",
    )
    .await;
    ui.wait_until("the program reads the mouse", &a_row_reads("reads"))
        .await;

    ui.turn_the_wheel(-NOTCH).await;
    ui.wait_until("the program got the wheel", &format!("{WHEEL_REPORTS} > 0"))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let from_the_wheel: u32 = ui.eval(WHEEL_REPORTS).await;
    ui.drag_two_fingers(100.0).await;

    ui.wait_until(
        "the program got the fingers as a wheel",
        &format!("{WHEEL_REPORTS} > {from_the_wheel}"),
    )
    .await;
    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");
}

#[tokio::test]
async fn a_restart_leaves_no_session_scrolled() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut server, ui) = signed_in().await;
    for session in ["sh", "folderless"] {
        create_bash_session(&ui, &server, session).await;
        tmux(&server, &["copy-mode", "-t", &format!("={session}:")]).await;
        assert_eq!(pane_of(&server, session, "#{pane_in_mode}").await, "1");
    }
    std::fs::remove_dir_all(server.dir.path().join("sessions/folderless")).unwrap();

    server.restart();

    for session in ["sh", "folderless"] {
        assert_eq!(
            pane_of(&server, session, "#{pane_in_mode}").await,
            "0",
            "{session} stayed scrolled"
        );
    }
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_scrolled() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0, PHONE.1, 1.0, false,
        ))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    type_into_the_terminal(
        &ui.page,
        &format!("tmux set status off; PS1='$ '; clear; {PRINT_200_LINES}"),
    )
    .await;
    ui.wait_until("200 lines printed", &a_row_reads("200"))
        .await;

    ui.drag_two_fingers(300.0).await;
    wait_for_the_pane(&server, "#{pane_in_mode}", "1").await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    ui.screenshot_at(&server, "terminal-scrolled", PHONE.0, PHONE.1)
        .await;
}

const NO_VIEW_BAR_SHOWS: &str = "document.getElementById('view-bar').hidden";
const THE_KEY_ROW_SHOWS: &str =
    "document.getElementById('keys').getBoundingClientRect().height > 0";
const NO_KEY_ROW_SHOWS: &str =
    "document.getElementById('keys').getBoundingClientRect().height === 0";
const THE_NAME_ROW_SHOWS: &str =
    "document.querySelector('.thead').getBoundingClientRect().height > 0";
const NO_NAME_ROW_SHOWS: &str =
    "document.querySelector('.thead').getBoundingClientRect().height === 0";
const THE_BROWSER_IS_FULL: &str = "document.fullscreenElement === document.documentElement";
const THE_BROWSER_IS_NOT_FULL: &str = "document.fullscreenElement === null";
const FULL_SCREEN_IS_BLUE: &str =
    "document.getElementById('full-screen').classList.contains('primary')";
const RECORD_SIZES_SENT: &str = "(() => { window.sizes = []; \
     const send = WebSocket.prototype.send; \
     WebSocket.prototype.send = function (data) { \
       if (typeof data === 'string' && JSON.parse(data).resize) window.sizes.push(data); \
       return send.call(this, data); }; return true; })()";
const LONGER_THAN_A_RESIZE_SETTLES: Duration = Duration::from_millis(500);

const KEY_ROW_SETTINGS: usize = 3;
const PHONE_SCREEN: (i64, i64) = (390, 844);
const TABLET_SCREEN: (i64, i64) = (1280, 800);

impl Ui {
    async fn has_no_touch_screen(&self) {
        self.page
            .execute(SetTouchEmulationEnabledParams::new(false))
            .await
            .unwrap();
        self.wait_until("no touch screen", "navigator.maxTouchPoints === 0")
            .await;
    }

    async fn show_a_window_of(&self, window: (i64, i64), screen: (i64, i64)) {
        let mut metrics = SetDeviceMetricsOverrideParams::new(window.0, window.1, 2.0, true);
        metrics.screen_width = Some(screen.0);
        metrics.screen_height = Some(screen.1);
        self.page.execute(metrics).await.unwrap();
        self.wait_until(
            &format!("a window of {window:?}"),
            &format!(
                "visualViewport.width === {} && visualViewport.height === {}",
                window.0, window.1
            ),
        )
        .await;
        tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    }

    async fn set_the_key_row_to(&self, setting: &str) {
        self.click("#view").await;
        for _ in 0..KEY_ROW_SETTINGS {
            if self.text("#keys-setting").await != format!("Keys {setting}") {
                self.click("#keys-setting").await;
            }
        }
        assert_eq!(self.text("#keys-setting").await, format!("Keys {setting}"));
        self.click("#view").await;
        self.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
            .await;
    }

    async fn make_the_text_larger_by(&self, steps: usize) {
        self.click("#view").await;
        for _ in 0..steps {
            self.click("#larger-text").await;
        }
        self.click("#view").await;
        self.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
            .await;
    }

    async fn go_full_screen(&self) {
        self.click("#view").await;
        self.click("#full-screen").await;
        self.wait_until("the browser is full", THE_BROWSER_IS_FULL)
            .await;
    }
}

#[tokio::test]
async fn the_key_row_comes_and_goes_with_the_keyboard() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    open_the_terminal(&ui, &server, "sh").await;
    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);

    ui.show_a_window_of((390, 544), PHONE_SCREEN).await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);

    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);

    ui.show_a_window_of((390, 794), PHONE_SCREEN).await;
    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);
}

#[tokio::test]
async fn turning_the_phone_with_the_keyboard_open_keeps_the_key_row() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 544), PHONE_SCREEN).await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);

    ui.show_a_window_of((844, 190), (844, 390)).await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);

    ui.show_a_window_of((844, 390), (844, 390)).await;
    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);
}

#[tokio::test]
async fn leaving_full_screen_on_a_tablet_shows_no_key_row() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((1280, 800), TABLET_SCREEN).await;
    open_the_terminal(&ui, &server, "sh").await;

    ui.show_a_window_of((1280, 624), TABLET_SCREEN).await;

    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);
}

#[tokio::test]
async fn the_key_row_set_to_on_or_off_stays_so_after_a_reload() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    open_the_terminal(&ui, &server, "sh").await;

    ui.set_the_key_row_to("on").await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);
    open_the_terminal(&ui, &server, "sh").await;
    assert!(ui.eval::<bool>(THE_KEY_ROW_SHOWS).await);

    ui.set_the_key_row_to("off").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 544), PHONE_SCREEN).await;
    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);
}

async fn columns_of_the_window(server: &Server) -> u64 {
    pane_of(server, "sh", "#{window_width}")
        .await
        .parse()
        .unwrap()
}

#[tokio::test]
async fn a_larger_text_gives_the_session_fewer_columns_and_stays_after_a_reload() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    let at_13 = columns_of_the_window(&server).await;

    ui.make_the_text_larger_by(7).await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    let at_20 = columns_of_the_window(&server).await;
    assert!(at_20 < at_13, "{at_20} columns at 20, {at_13} at 13");

    open_the_terminal(&ui, &server, "sh").await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    assert_eq!(columns_of_the_window(&server).await, at_20);
    ui.click("#view").await;
    assert_eq!(ui.text("#text-size").await, "20");
}

#[tokio::test]
async fn two_fingers_scroll_a_line_per_row_at_another_text_size() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.make_the_text_larger_by(7).await;
    type_into_the_terminal(&ui.page, PRINT_200_LINES).await;
    ui.wait_until("200 lines printed", &a_row_reads("200"))
        .await;
    let row: f64 = ui
        .eval("document.querySelector('.xterm-rows > div').getBoundingClientRect().height")
        .await;

    ui.drag_two_fingers(row * 5.5).await;

    wait_for_the_pane(&server, "#{scroll_position}", "5").await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    assert_eq!(pane_of(&server, "sh", "#{scroll_position}").await, "5");
}

#[tokio::test]
async fn opening_view_sends_no_size_and_keeps_the_focus() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    let _: bool = ui.eval(RECORD_SIZES_SENT).await;
    ui.click(".xterm").await;

    ui.click("#view").await;
    ui.wait_until(
        "the bar shows",
        "!document.getElementById('view-bar').hidden",
    )
    .await;
    assert!(ui.eval::<bool>(THE_TERMINAL_HAS_THE_KEYBOARD).await);
    ui.click("#view").await;
    ui.wait_until(
        "the bar went away",
        "document.getElementById('view-bar').hidden",
    )
    .await;
    assert!(ui.eval::<bool>(THE_TERMINAL_HAS_THE_KEYBOARD).await);

    let _: bool = ui
        .eval("(() => { document.activeElement.blur(); return true; })()")
        .await;
    ui.click("#view").await;
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    assert_eq!(ui.eval::<Vec<String>>("window.sizes").await, [""; 0]);

    ui.click(".xterm").await;
    ui.wait_until(
        "a tap on the terminal closed the bar",
        "document.getElementById('view-bar').hidden",
    )
    .await;
}

#[tokio::test]
async fn on_a_computer_a_shorter_window_shows_no_key_row() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.has_no_touch_screen().await;
    on_a_desktop(&ui).await;
    open_the_terminal(&ui, &server, "sh").await;

    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(1280, 500, 1.0, false))
        .await
        .unwrap();
    ui.wait_until("the shorter window", "visualViewport.height === 500")
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;

    assert!(ui.eval::<bool>(NO_KEY_ROW_SHOWS).await);
}

#[tokio::test]
async fn ctrl_is_released_when_the_key_row_goes_away() {
    const CTRL_IS_ON: &str = "document.querySelector('[data-key=ctrl]').classList.contains('on')";
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    open_the_terminal(&ui, &server, "sh").await;

    ui.show_a_window_of((390, 544), PHONE_SCREEN).await;
    ui.click("[data-key=ctrl]").await;
    assert!(ui.eval::<bool>(CTRL_IS_ON).await);
    ui.show_a_window_of((390, 844), PHONE_SCREEN).await;
    assert!(!ui.eval::<bool>(CTRL_IS_ON).await);

    ui.set_the_key_row_to("on").await;
    ui.click("[data-key=ctrl]").await;
    assert!(ui.eval::<bool>(CTRL_IS_ON).await);
    ui.set_the_key_row_to("off").await;
    assert!(!ui.eval::<bool>(CTRL_IS_ON).await);
}

#[tokio::test]
async fn in_full_screen_the_dots_close_the_bar_and_leave_the_keyboard_closed() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.go_full_screen().await;
    let _: bool = ui
        .eval("(() => { document.activeElement.blur(); return true; })()")
        .await;

    ui.click("#dots").await;
    assert!(!ui.eval::<bool>(NO_VIEW_BAR_SHOWS).await);
    ui.click("#dots").await;

    assert!(ui.eval::<bool>(NO_VIEW_BAR_SHOWS).await);
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
}

#[tokio::test]
async fn on_a_narrow_phone_every_button_of_the_view_bar_is_in_the_window() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.show_a_window_of((320, 640), (320, 640)).await;
    open_the_terminal(&ui, &server, "sh").await;

    ui.click("#view").await;

    assert!(
        ui.eval::<bool>(
            "[...document.querySelectorAll('#view-bar button')]\
             .every(button => button.getBoundingClientRect().right <= innerWidth \
               && button.scrollWidth <= button.clientWidth)"
        )
        .await
    );
}

#[tokio::test]
async fn a_tap_below_the_last_row_closes_the_view_bar() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.click("#view").await;
    assert!(!ui.eval::<bool>(NO_VIEW_BAR_SHOWS).await);

    let _: bool = ui
        .eval("(() => { document.getElementById('screen').click(); return true; })()")
        .await;

    assert!(ui.eval::<bool>(NO_VIEW_BAR_SHOWS).await);
}

#[tokio::test]
async fn full_screen_hides_the_name_row_and_the_dots_lead_back() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    assert!(ui.eval::<bool>(THE_NAME_ROW_SHOWS).await);

    ui.go_full_screen().await;
    assert!(ui.eval::<bool>(NO_NAME_ROW_SHOWS).await);

    ui.click("#dots").await;
    assert!(ui.eval::<bool>(FULL_SCREEN_IS_BLUE).await);
    ui.click("#full-screen").await;
    ui.wait_until("the browser left full screen", THE_BROWSER_IS_NOT_FULL)
        .await;
    assert!(ui.eval::<bool>(THE_NAME_ROW_SHOWS).await);
}

#[tokio::test]
async fn when_the_browser_leaves_full_screen_the_name_row_stays_hidden_and_a_tap_fills_it_again() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.go_full_screen().await;

    let _: bool = ui.eval("document.exitFullscreen().then(() => true)").await;
    ui.wait_until(
        "the button is no longer blue",
        &format!("!{FULL_SCREEN_IS_BLUE}"),
    )
    .await;
    assert!(ui.eval::<bool>(NO_NAME_ROW_SHOWS).await);

    ui.click("#dots").await;
    ui.click("#full-screen").await;
    ui.wait_until("the browser is full again", THE_BROWSER_IS_FULL)
        .await;
    ui.wait_until("the button is blue again", FULL_SCREEN_IS_BLUE)
        .await;
    assert!(ui.eval::<bool>(NO_NAME_ROW_SHOWS).await);
}

#[tokio::test]
async fn where_the_browser_refuses_full_screen_the_dots_still_lead_back() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    let _: bool = ui
        .eval(
            "(() => { document.documentElement.requestFullscreen = \
             () => Promise.reject(new TypeError('refused')); return true; })()",
        )
        .await;

    ui.click("#view").await;
    ui.click("#full-screen").await;
    ui.wait_until("the button is blue", FULL_SCREEN_IS_BLUE)
        .await;
    assert!(ui.eval::<bool>(NO_NAME_ROW_SHOWS).await);

    ui.click("#dots").await;
    ui.click("#full-screen").await;
    ui.wait_until("the name row is back", THE_NAME_ROW_SHOWS)
        .await;
}

#[tokio::test]
async fn a_block_that_ends_in_full_screen_shows_its_popup() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    let id = Agent::of(&server)
        .propose("ask", "read -r answer; echo \"got $answer\"", "Asks once.")
        .await;
    open_detail(&ui, &server, &id).await;
    ui.click(&format!("#b-{id} button.primary")).await;
    ui.wait_for_the_terminal_page().await;
    ui.wait_until(
        "the running line",
        "!document.getElementById('banner').hidden",
    )
    .await;
    ui.go_full_screen().await;

    type_into_the_terminal(&ui.page, "yes").await;

    assert!(ui.wait_for_the_popup().await.contains("got yes"));
    assert!(ui.eval::<bool>(THE_BROWSER_IS_FULL).await);
    assert!(
        ui.eval::<bool>(
            "(() => { const popup = document.querySelector('#ended button'); \
             const box = popup.getBoundingClientRect(); \
             return popup.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)); })()"
        )
        .await,
        "something covers the popup"
    );
}

#[tokio::test]
async fn a_dropped_connection_leaves_full_screen() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.go_full_screen().await;

    server.restart();

    ui.wait_until(
        "the page says the connection dropped",
        "!document.getElementById('disconnected').hidden",
    )
    .await;
    ui.wait_until("the browser left full screen", THE_BROWSER_IS_NOT_FULL)
        .await;
    assert!(ui.eval::<bool>(THE_NAME_ROW_SHOWS).await);
}

async fn open_the_terminal_over_a_test_run_on_a_phone(ui: &Ui, server: &Server) {
    create_bash_session(ui, server, "sh").await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0, PHONE.1, 1.0, false,
        ))
        .await
        .unwrap();
    open_the_terminal(ui, server, "sh").await;
    type_into_the_terminal(
        &ui.page,
        "tmux set status off; PS1='$ '; clear; seq -f 'test block_%g_ends ... ok' 1 60",
    )
    .await;
    ui.wait_until(
        "the lines printed",
        &a_row_reads("test block_60_ends ... ok"),
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_keyboard() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_a_test_run_on_a_phone(&ui, &server).await;
    ui.page
        .execute(SetDeviceMetricsOverrideParams::new(
            PHONE.0,
            PHONE_HEIGHT_ABOVE_ITS_KEYBOARD,
            1.0,
            false,
        ))
        .await
        .unwrap();
    ui.wait_until("the key row shows", THE_KEY_ROW_SHOWS).await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;

    ui.screenshot_at(
        &server,
        "terminal-keyboard",
        PHONE.0,
        PHONE_HEIGHT_ABOVE_ITS_KEYBOARD,
    )
    .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_view() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_a_test_run_on_a_phone(&ui, &server).await;
    ui.click("#view").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;

    ui.screenshot_at(&server, "terminal-view", PHONE.0, PHONE.1)
        .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_full_screen() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_a_test_run_on_a_phone(&ui, &server).await;
    ui.go_full_screen().await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;

    ui.screenshot_at(&server, "terminal-full-screen", PHONE.0, PHONE.1)
        .await;
}

async fn open_the_terminal_on_a_phone_over(ui: &Ui, server: &Server, line: &str) {
    on_a_phone(ui).await;
    create_bash_session(ui, server, "sh").await;
    open_the_terminal(ui, server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    print_and_let_go_of_the_keyboard(ui, line).await;
}

async fn print_and_let_go_of_the_keyboard(ui: &Ui, line: &str) {
    type_into_the_terminal(&ui.page, &format!("clear; echo {line}")).await;
    ui.wait_until("the line printed", &a_row_reads(line)).await;
    ui.let_go_of_the_keyboard().await;
}

async fn select_by_holding(ui: &Ui, word: &str, line: &str) {
    ui.hold_a_finger(ui.place_of(word, line).await.first_letter)
        .await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;
}

#[tokio::test]
async fn one_finger_selects_and_scrolls_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;
    let (from, to) = (
        ui.place_of("190", "190").await,
        ui.place_of("192", "192").await,
    );

    ui.drag_one_finger(from.first_letter, to.last_letter).await;

    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "190\n191\n192");
    assert_eq!(pane_of(&server, "sh", "#{pane_in_mode}").await, "0");
    assert_eq!(ui.eval::<i64>(FIRST_ROW_NUMBER).await, first_row);
}

#[tokio::test]
async fn a_finger_held_on_a_word_selects_it_and_opens_no_keyboard() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "see src/static/terminal.js there";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;

    select_by_holding(&ui, "terminal", line).await;

    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
    assert_eq!(ui.take_the_selected_text().await, "src/static/terminal.js");
}

#[tokio::test]
async fn an_address_over_two_rows_is_one_word_to_a_held_finger() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_on_a_phone_over(&ui, &server, "ready").await;
    let address = format!("https://example.test/{}/end", "long/".repeat(12));
    type_into_the_terminal(&ui.page, &format!("clear; echo {address}; echo printed")).await;
    ui.wait_until("the address printed", &a_row_reads("printed"))
        .await;
    let last_row_of_the_address: String = ui
        .eval(
            "(() => { const rows = [...document.querySelectorAll('.xterm-rows > div')].map(row => row.textContent.trim()); \
             return rows[rows.indexOf('printed') - 1]; })()",
        )
        .await;
    assert!(last_row_of_the_address.len() < address.len());

    select_by_holding(&ui, "end", &last_row_of_the_address).await;

    assert_eq!(ui.take_the_selected_text().await, address);
}

#[tokio::test]
async fn a_handle_moves_its_end_and_keeps_the_other() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "first second third fourth";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;
    let (second, third) = (
        ui.place_of("second", line).await,
        ui.place_of("third", line).await,
    );

    select_by_holding(&ui, "second", line).await;
    let (x, y) = ui.middle_of("#selection-end").await;
    let to_the_right = third.last_letter.0 - second.last_letter.0;
    ui.drag_one_finger((x, y), (x + to_the_right, y)).await;
    assert_eq!(ui.take_the_selected_text().await, "second third");

    select_by_holding(&ui, "second", line).await;
    let (x, y) = ui.middle_of("#selection-start").await;
    ui.drag_one_finger((x, y), (1.0, y)).await;
    assert_eq!(ui.take_the_selected_text().await, "first second");

    select_by_holding(&ui, "second", line).await;
    let (x, y) = ui.middle_of("#selection-end").await;
    ui.drag_one_finger((x, y), (389.0, y)).await;
    assert_eq!(ui.take_the_selected_text().await, "second third fourth");
}

#[tokio::test]
async fn copy_puts_the_selection_on_the_clipboard_and_clears_it() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "copy this-word please";
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal_with_its_clipboard(&ui, &server, "sh").await;
    print_and_let_go_of_the_keyboard(&ui, line).await;
    select_by_holding(&ui, "this-word", line).await;

    ui.tap(ui.middle_of("#copy-selection").await).await;

    ui.wait_until("nothing is selected", NOTHING_IS_SELECTED)
        .await;
    let clipboard: String = ui.eval("navigator.clipboard.readText()").await;
    assert_eq!(clipboard, "this-word");
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);
}

#[tokio::test]
async fn a_copy_of_the_selection_the_browser_refuses_shows_the_reason_and_keeps_the_text_selected()
{
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "copy this-word please";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;
    let _: bool = ui.eval(REFUSE_WRITES_BY_POLICY).await;
    select_by_holding(&ui, "this-word", line).await;

    ui.tap(ui.middle_of("#copy-selection").await).await;

    ui.wait_until(
        "the button shows the reason",
        "document.getElementById('copy-selection').textContent === 'Blocked by policy.'",
    )
    .await;
    assert_eq!(ui.take_the_selected_text().await, "this-word");
}

#[tokio::test]
async fn output_waits_while_text_is_selected_and_shows_after_a_tap() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_on_a_phone_over(&ui, &server, "early").await;
    select_by_holding(&ui, "early", "early").await;

    tmux(
        &server,
        &["send-keys", "-t", "=sh:", "echo la''te", "Enter"],
    )
    .await;
    let deadline = Instant::now() + WAIT;
    while !tmux(&server, &["capture-pane", "-p", "-t", "=sh:"])
        .await
        .lines()
        .any(|line| line.trim() == "late")
    {
        assert!(Instant::now() < deadline, "the session printed nothing");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!ui.eval::<bool>(&a_row_reads("late")).await);

    ui.tap(ui.middle_of_the_terminal().await).await;

    ui.wait_until("the line that waited", &a_row_reads("late"))
        .await;
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
    assert!(ui.eval::<bool>(NOTHING_HAS_THE_KEYBOARD).await);

    ui.tap(ui.middle_of_the_terminal().await).await;
    ui.wait_until(
        "the next tap opens the keyboard",
        THE_TERMINAL_HAS_THE_KEYBOARD,
    )
    .await;
}

const KEEP_THE_SOCKET: &str = "window.WebSocket = class extends WebSocket { \
     constructor(...address) { super(...address); window.theSocket = this; } }";

#[tokio::test]
async fn more_than_a_megabyte_of_waiting_output_ends_the_selection() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    ui.page
        .evaluate_on_new_document(KEEP_THE_SOCKET)
        .await
        .unwrap();
    open_the_terminal_on_a_phone_over(&ui, &server, "early").await;
    select_by_holding(&ui, "early", "early").await;

    let _: bool = ui
        .eval(
            "(() => { const send = bytes => window.theSocket.onmessage({ data: new ArrayBuffer(bytes) }); \
             send(1 << 20); window.stillSelected = !document.getElementById('selection').hidden; \
             send(1); return true; })()",
        )
        .await;

    assert!(ui.eval::<bool>("window.stillSelected").await);
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
}

#[tokio::test]
async fn a_key_of_the_key_row_clears_the_selection() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_on_a_phone_over(&ui, &server, "early").await;
    ui.set_the_key_row_to("on").await;
    select_by_holding(&ui, "early", "early").await;

    ui.tap(ui.middle_of("[data-key=\"~\"]").await).await;

    ui.wait_until("nothing is selected", NOTHING_IS_SELECTED)
        .await;
    ui.wait_until(
        "the key reached the prompt",
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ ~'))",
    )
    .await;
}

#[tokio::test]
async fn two_fingers_on_a_selection_clear_it_and_scroll() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;
    select_by_holding(&ui, "190", "190").await;

    ui.drag_two_fingers(200.0).await;

    ui.wait_until(
        "older lines show",
        &format!("{FIRST_ROW_NUMBER} < {first_row}"),
    )
    .await;
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
}

#[tokio::test]
async fn one_finger_selects_in_a_program_that_reads_the_mouse() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_on_a_phone_over(&ui, &server, "ready").await;
    type_into_the_terminal(
        &ui.page,
        "clear; printf '\\e[?1000h\\e[?1006h'; echo reads; cat -v",
    )
    .await;
    ui.wait_until("the program reads the mouse", &a_row_reads("reads"))
        .await;
    let word = ui.place_of("reads", "reads").await;

    ui.drag_one_finger(word.first_letter, word.last_letter)
        .await;

    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "reads");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(ui.eval::<u32>(MOUSE_REPORTS).await, 0);

    ui.tap(ui.middle_of_the_terminal().await).await;
    ui.wait_until("the program got the tap", &format!("{MOUSE_REPORTS} > 0"))
        .await;
}

#[tokio::test]
async fn a_new_size_waits_while_text_is_selected() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.post_from_the_page(
        "/sessions/sh/settings",
        "run_policy=auto&read_policy=ask&idle_minutes=30",
    )
    .await;
    on_a_phone(&ui).await;
    open_the_terminal(&ui, &server, "sh").await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    print_and_let_go_of_the_keyboard(&ui, "early").await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    let before = window_height(&server).await;
    select_by_holding(&ui, "early", "early").await;

    Agent::of(&server)
        .propose("waits", "sleep 30", "to wait")
        .await;
    ui.wait_until(
        "the running line",
        "!document.getElementById('banner').hidden",
    )
    .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    assert_eq!(window_height(&server).await, before);

    ui.tap(ui.middle_of_the_terminal().await).await;
    let deadline = Instant::now() + WAIT;
    while window_height(&server).await >= before {
        assert!(
            Instant::now() < deadline,
            "the session stayed {before} rows"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_letter_after_a_mouse_selection_on_android_erases_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(ANDROID_CHROME))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    type_two_letters_under_a_line_to_select(&ui).await;
    let word = ui.place_of("select-me", "select-me").await;

    ui.select_with_the_mouse(word).await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;
    compose(&ui, &["c"]).await;

    ui.wait_until("the letter after the two", &a_prompt_reads("abc"))
        .await;
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
}

#[tokio::test]
async fn a_finger_that_trembles_after_a_hold_keeps_the_word() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "see this-word there";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;
    let (x, y) = ui.place_of("this-word", line).await.first_letter;
    let near_the_next_row = y + 5.0;

    ui.touch(DispatchTouchEventType::TouchStart, x, near_the_next_row)
        .await;
    tokio::time::sleep(LONGER_THAN_A_HOLD).await;
    let trembles = format!(
        "(() => {{ const target = document.querySelector('.xterm-screen'); \
         const finger = new Touch({{ identifier: 0, target, clientX: {x}, clientY: {near_the_next_row} + 8 }}); \
         target.dispatchEvent(new TouchEvent('touchmove', {{ touches: [finger], changedTouches: [finger], bubbles: true, cancelable: true }})); }})()"
    );
    ui.page.evaluate(trembles).await.unwrap();
    ui.lift_every_finger().await;

    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "this-word");
}

#[tokio::test]
async fn on_the_last_row_copy_leaves_the_handles_free() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    type_into_the_terminal(
        &ui.page,
        "tmux set status off; PS1='word '; clear; seq 1 200",
    )
    .await;
    ui.wait_until("the prompt on the last row", &a_row_reads("word"))
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;

    select_by_holding(&ui, "word", "word").await;

    let tools = ["copy-selection", "selection-start", "selection-end"];
    assert_eq!(ui.that_meet(&tools).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_finger_lifted_from_a_bar_leaves_the_finger_that_selects() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "see this-word there";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;
    let (x, y) = ui.place_of("this-word", line).await.first_letter;
    ui.touch(DispatchTouchEventType::TouchStart, x, y).await;
    ui.wait_until("the word is selected", COPY_SHOWS).await;

    let the_tap_counts: bool = ui
        .eval(
            "(() => { const yes = document.getElementById('question-yes'); \
             const resting = new Touch({ identifier: 0, target: document.querySelector('.xterm'), clientX: 1, clientY: 1 }); \
             const tapping = new Touch({ identifier: 1, target: yes, clientX: 1, clientY: 1 }); \
             yes.dispatchEvent(new TouchEvent('touchstart', { touches: [resting, tapping], changedTouches: [tapping], bubbles: true, cancelable: true })); \
             return yes.dispatchEvent(new TouchEvent('touchend', { touches: [resting], changedTouches: [tapping], bubbles: true, cancelable: true })); })()",
        )
        .await;

    assert!(the_tap_counts);
    assert!(
        ui.eval::<bool>("document.getElementById('screen').classList.contains('selecting')")
            .await
    );
    ui.lift_every_finger().await;
    assert_eq!(ui.take_the_selected_text().await, "this-word");
}

#[tokio::test]
async fn a_copy_key_copies_what_a_finger_selected_while_nothing_has_the_keyboard() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    let line = "copy this-word please";
    open_the_terminal_on_a_phone_over(&ui, &server, line).await;
    select_by_holding(&ui, "this-word", line).await;

    let copied: String = ui
        .eval(
            "(() => { const copy = new ClipboardEvent('copy', { clipboardData: new DataTransfer(), bubbles: true }); \
             document.activeElement.dispatchEvent(copy); \
             return copy.clipboardData.getData('text/plain'); })()",
        )
        .await;

    assert_eq!(copied, "this-word");
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
}

#[tokio::test]
async fn a_double_click_beside_the_text_selects_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    open_the_terminal(&ui, &server, "sh").await;
    type_into_the_terminal(&ui.page, "clear; echo early").await;
    ui.wait_until("the line", &a_row_reads("early")).await;
    let blank = ui.middle_of_the_terminal().await;

    for clicks in [1, 2] {
        ui.use_the_mouse(DispatchMouseEventType::MousePressed, blank, clicks)
            .await;
        ui.use_the_mouse(DispatchMouseEventType::MouseReleased, blank, clicks)
            .await;
    }

    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
    type_into_the_terminal(&ui.page, "echo la''te").await;
    ui.wait_until("output goes on", &a_row_reads("late")).await;
}

#[tokio::test]
async fn a_wheel_turn_clears_the_selection_only_when_it_scrolls() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    let word = ui.place_of("190", "190").await;
    ui.select_with_the_mouse(word).await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;

    ui.turn_the_wheel(-1.0).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(ui.eval::<bool>(COPY_SHOWS).await);

    ui.turn_the_wheel(-NOTCH).await;
    ui.wait_until("nothing is selected", NOTHING_IS_SELECTED)
        .await;
}

#[tokio::test]
async fn a_letter_after_a_mouse_drag_back_to_its_start_on_android_erases_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    create_bash_session(&ui, &server, "sh").await;
    ui.page
        .execute(SetUserAgentOverrideParams::new(ANDROID_CHROME))
        .await
        .unwrap();
    open_the_terminal(&ui, &server, "sh").await;
    type_two_letters_under_a_line_to_select(&ui).await;
    let word = ui.place_of("select-me", "select-me").await;

    ui.use_the_mouse(DispatchMouseEventType::MousePressed, word.first_letter, 1)
        .await;
    for to in [word.last_letter, word.first_letter] {
        ui.use_the_mouse(DispatchMouseEventType::MouseMoved, to, 1)
            .await;
    }
    ui.use_the_mouse(DispatchMouseEventType::MouseReleased, word.first_letter, 1)
        .await;
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);
    compose(&ui, &["c"]).await;

    ui.wait_until("the letter after the two", &a_prompt_reads("abc"))
        .await;
}

#[tokio::test]
async fn in_desktop_site_mode_the_first_letter_after_a_mouse_selection_erases_nothing() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_with_a_desktop_user_agent(&ui, &server).await;
    type_into_the_terminal(&ui.page, "clear; echo select''-me").await;
    ui.wait_until("the line to select", &a_row_reads("select-me"))
        .await;
    ui.page
        .find_element(".xterm-helper-textarea")
        .await
        .unwrap()
        .type_str("ab")
        .await
        .unwrap();
    ui.wait_until("two letters at the prompt", &a_prompt_reads("ab"))
        .await;
    ui.select_with_the_mouse(ui.place_of("select-me", "select-me").await)
        .await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;

    input_method_keydown(&ui, "Unidentified").await;
    compose(&ui, &["c"]).await;

    ui.wait_until("the letter after the two", &a_prompt_reads("abc"))
        .await;
}

async fn type_two_letters_under_a_line_to_select(ui: &Ui) {
    type_into_the_terminal(&ui.page, "clear; echo select''-me").await;
    ui.wait_until("the line to select", &a_row_reads("select-me"))
        .await;
    compose(ui, &["a", "ab"]).await;
    ui.page.execute(InsertTextParams::new("ab")).await.unwrap();
    ui.wait_until("two letters at the prompt", &a_prompt_reads("ab"))
        .await;
}

fn a_prompt_reads(typed: &str) -> String {
    format!(
        "[...document.querySelectorAll('.xterm-rows > div')].some(row => row.textContent.trimEnd().endsWith('$ {typed}'))"
    )
}

#[tokio::test]
async fn in_full_screen_one_finger_selects_two_scroll_and_the_dots_clear_the_selection() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    ui.go_full_screen().await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    let first_row: i64 = ui.eval(FIRST_ROW_NUMBER).await;
    let (from, to) = (
        ui.place_of("190", "190").await,
        ui.place_of("192", "192").await,
    );

    ui.drag_one_finger(from.first_letter, to.last_letter).await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;
    assert_eq!(ui.take_the_selected_text().await, "190\n191\n192");

    select_by_holding(&ui, "190", "190").await;
    ui.tap(ui.middle_of("#dots").await).await;
    ui.wait_until("the bar shows", &format!("!{NO_VIEW_BAR_SHOWS}"))
        .await;
    assert!(ui.eval::<bool>(NOTHING_IS_SELECTED).await);

    select_by_holding(&ui, "190", "190").await;
    assert!(ui.eval::<bool>(NO_VIEW_BAR_SHOWS).await);

    ui.drag_two_fingers(200.0).await;
    ui.wait_until(
        "older lines show",
        &format!("{FIRST_ROW_NUMBER} < {first_row}"),
    )
    .await;
    assert!(ui.eval::<bool>(THE_BROWSER_IS_FULL).await);
}

#[tokio::test]
async fn in_full_screen_a_selection_at_the_top_right_leaves_the_dots_free() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    on_a_phone(&ui).await;
    open_the_terminal_over_200_lines(&ui, &server).await;
    ui.go_full_screen().await;
    ui.wait_until("the rows fill their box", ROWS_FILL_THEIR_BOX)
        .await;
    tokio::time::sleep(LONGER_THAN_A_RESIZE_SETTLES).await;
    type_into_the_terminal(
        &ui.page,
        "clear; for i in $(seq 9); do printf \"%${COLUMNS}s\\n\" | tr ' ' x; done",
    )
    .await;
    ui.wait_until(
        "the rows of letters",
        "document.querySelectorAll('.xterm-rows > div')[8].textContent.startsWith('xxx')",
    )
    .await;
    let row_height: f64 = ui
        .eval("document.querySelector('.xterm-rows > div').getBoundingClientRect().height")
        .await;
    let first_row: f64 = ui
        .eval("document.querySelector('.xterm-rows > div').getBoundingClientRect().top")
        .await;

    let mut covered = Vec::new();
    for row in 0..8 {
        for from in [20.0, 250.0, 340.0] {
            let y = first_row + (f64::from(row) + 0.5) * row_height;
            ui.drag_one_finger((from, y), (389.0, y)).await;
            ui.wait_until("Copy shows", COPY_SHOWS).await;
            let tools = ["dots", "copy-selection", "selection-start", "selection-end"];
            for tools in ui.that_meet(&tools).await {
                covered.push(format!("{tools} in row {row} from {from}"));
            }
        }
    }
    assert_eq!(covered, Vec::<String>::new());

    ui.drag_one_finger((20.0, first_row + 1.0), (389.0, first_row + 1.0))
        .await;
    ui.tap(ui.middle_of("#dots").await).await;
    ui.wait_until("the bar shows", &format!("!{NO_VIEW_BAR_SHOWS}"))
        .await;
}

#[tokio::test]
#[ignore = "rewrites screenshots/; run with --ignored after a screen changes"]
async fn screenshots_of_terminal_selected() {
    let _one = ONE_BROWSER_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (server, ui) = signed_in().await;
    open_the_terminal_over_a_test_run_on_a_phone(&ui, &server).await;
    let (from, to) = (
        ui.place_of("block_40_ends", "test block_40_ends ... ok")
            .await,
        ui.place_of("block_43_ends", "test block_43_ends ... ok")
            .await,
    );
    ui.drag_one_finger(from.first_letter, to.last_letter).await;
    ui.wait_until("Copy shows", COPY_SHOWS).await;

    ui.screenshot_at(&server, "terminal-selected", PHONE.0, PHONE.1)
        .await;
}
