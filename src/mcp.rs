use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::{Core, Explanation};
use crate::model::*;

const PAGE_CHARS: usize = 20_000;

#[derive(Clone)]
pub struct Mcp {
    core: Arc<Core>,
}

impl Mcp {
    pub fn new(core: Arc<Core>) -> Self {
        Mcp { core }
    }
}

fn reply(result: Result<Value, String>) -> String {
    match result {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_default(),
        Err(error) => json!({ "error": error }).to_string(),
    }
}

#[derive(Deserialize, JsonSchema)]
struct VariablesArgs {
    session: String,
}

#[derive(Deserialize, JsonSchema)]
struct ProposeBlockArgs {
    /// Your name, shown on the block; a-z, 0-9, - and _
    agent: String,
    /// A saved session from list_sessions
    session: String,
    /// Code to type into the session; use {{name}} for variables from list_variables
    code: String,
    /// Short name of this block, used once among the kept blocks; a-z, 0-9, - and _, at most 40 characters
    name: String,
    /// What the code does, one sentence in plain words
    description: String,
    /// What you want to learn from this block and why, one sentence the owner reads before running it
    why: String,
}

#[derive(Deserialize, JsonSchema)]
struct ReadBlockArgs {
    /// Seconds to wait for the run and the read decision, up to 240. Omit for an immediate read.
    wait_seconds: Option<u64>,
    /// The name given to propose_block
    name: String,
    /// Output page, from 1
    page: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct RerunBlockArgs {
    /// Your name, shown on the ask; a-z, 0-9, - and _
    agent: String,
    /// The name of a kept block that has run
    name: String,
    /// Why it should run again, one sentence the owner reads before running it
    why: String,
}

#[tool_router]
impl Mcp {
    #[tool(
        description = "List sessions (terminals) blocks can run in, with their run and read policies."
    )]
    async fn list_sessions(&self) -> String {
        let sessions: Vec<Value> = self
            .core
            .sessions()
            .await
            .into_iter()
            .filter(|listed| listed.folder.is_some())
            .map(|listed| {
                json!({
                    "name": listed.name,
                    "running": listed.running,
                    "run_policy": listed.settings.run_policy,
                    "read_policy": listed.settings.read_policy,
                    "idle_timeout_secs": listed.settings.idle_timeout_secs,
                })
            })
            .collect();
        reply(Ok(json!({ "sessions": sessions })))
    }

    #[tool(
        description = "List variables usable as {{name}} in blocks. Secret values are never shown; the tool fills them in when the block runs."
    )]
    async fn list_variables(&self, Parameters(args): Parameters<VariablesArgs>) -> String {
        let set = self.core.session_variables(&args.session);
        reply(set.map(|set| {
            let variables: Vec<Value> = set
                .into_iter()
                .map(|(name, variable)| {
                    if variable.secret {
                        json!({ "name": name, "secret": true })
                    } else {
                        json!({ "name": name, "secret": false, "value": variable.value })
                    }
                })
                .collect();
            json!({ "variables": variables })
        }))
    }

    #[tool(
        description = "Propose a named block in a saved session. Send the owner its link for approval. Only the last 100 blocks are kept."
    )]
    async fn propose_block(&self, Parameters(args): Parameters<ProposeBlockArgs>) -> String {
        reply(
            self.core
                .propose_block(
                    &args.session,
                    &args.code,
                    &args.agent,
                    &Explanation {
                        name: &args.name,
                        description: &args.description,
                        why: &args.why,
                    },
                )
                .map(|block| self.block_view(&block, 1)),
        )
    }

    #[tool(
        description = "Read a block by name. Set wait_seconds to wait up to 240 seconds for a run and read decision. Only released output is returned, in pages. A block that ran gives the columns of the terminal it ran in, so a line as wide as that may have been cut to fit."
    )]
    async fn read_block(&self, Parameters(args): Parameters<ReadBlockArgs>) -> String {
        let seconds = args.wait_seconds.unwrap_or_default();
        reply(Ok(match self.core.read_block(&args.name, seconds).await {
            Some(block) => {
                let mut view = self.block_view(&block, args.page.unwrap_or(1));
                if seconds > 0 && block.state == BlockState::Pending {
                    view["output"] = json!("waiting for the owner to run the block");
                }
                view
            }
            None => removed(&args.name),
        }))
    }

    #[tool(
        description = "Ask the owner to run a kept block again, by its name, instead of proposing a twin. The ask shows above the block with your why; read it again with read_block after the owner says it ran. A block the owner rejected cannot run again: propose a new one, under the same name if you like."
    )]
    async fn rerun_block(&self, Parameters(args): Parameters<RerunBlockArgs>) -> String {
        reply(
            self.core
                .ask_to_rerun_one_off(&args.name, &args.agent, &args.why)
                .map(|block| self.block_view(&block, 1)),
        )
    }
}

fn removed(name: &str) -> Value {
    json!({
        "name": name,
        "state": "removed",
        "output": format!("the owner removed this block, or it dropped as the oldest of the last {ONE_OFF_KEPT}"),
    })
}

impl Mcp {
    fn block_view(&self, block: &Block, page: usize) -> Value {
        if block.state == BlockState::Deleted {
            return json!({ "block_id": block.id, "state": block.state, "output": "the owner deleted this block" });
        }
        let mut view = json!({
            "block_id": block.id,
            "link": self.core.block_link(block),
            "session": block.session,
            "state": block.state,
            "name": block.name,
            "description": block.description,
            "why": block.why,
            "code": block.code,
        });
        if let Some(original) = &block.proposed_code {
            view["edited_by_owner_from"] = json!(original);
        }
        if let Some(ask) = &block.rerun_ask {
            view["asked_to_run_again"] = json!({ "by": ask.by, "why": ask.why });
        }
        if let Some(note) = &block.note {
            view["note"] = json!(note);
        }
        if let (true, Some(columns)) = (block.state.has_ended(), block.columns) {
            view["columns"] = json!(columns);
        }
        if block.typed_into {
            view["owner_typed_into_the_terminal"] = json!(
                "the owner typed into the terminal while this block ran; what was typed may show in the output"
            );
        }
        view["output"] = match (block.state, block.read, &block.output) {
            (BlockState::Queued | BlockState::Running, _, _) => Value::Null,
            (_, ReadDecision::Released, Some(output)) => paged(output, page),
            (_, ReadDecision::Hidden, Some(_)) => json!("the owner kept the output hidden"),
            (_, _, Some(_)) => json!("finished, waiting for the owner to release the output"),
            (_, _, None) => Value::Null,
        };
        view
    }
}

fn paged(output: &str, page: usize) -> Value {
    let chars: Vec<char> = output.chars().collect();
    let pages = chars.len().div_ceil(PAGE_CHARS).max(1);
    let page = page.clamp(1, pages);
    let text: String = chars
        .iter()
        .skip((page - 1) * PAGE_CHARS)
        .take(PAGE_CHARS)
        .collect();
    json!({ "page": page, "pages": pages, "text": text })
}

#[tool_handler]
impl ServerHandler for Mcp {}
