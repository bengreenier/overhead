//! Probe an ACP agent and print everything it sends.
//!
//! Used to check our assumptions about the Claude ACP adapter against live
//! output before building on them. Costs a few real (small) Claude turns.
//!
//! ```sh
//! ./scripts/fetch-claude-acp.sh
//! cargo run -p overhead_app --example acp_probe -- \
//!     target/agents/claude-agent-acp/v0.113.0/claude-agent-acp
//! ```
//!
//! Set `CLAUDE_CODE_EXECUTABLE` to choose the `claude` the adapter runs
//! (defaults to the one on PATH).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, ClientSessionCapabilities, ContentBlock, CursorId, ForkSessionRequest,
    InitializeRequest, NewSessionRequest, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionCursorsCapabilities, SessionNotification, SessionUpdate,
    SubagentCapabilities, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};

fn short(text: impl std::fmt::Debug, max: usize) -> String {
    let s = format!("{text:?}");
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s
    }
}

fn update_kind(update: &SessionUpdate) -> String {
    let s = format!("{update:?}");
    s.split(['(', ' ', '{']).next().unwrap_or("?").to_string()
}

fn text(prompt: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text(TextContent::new(prompt))]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = std::env::args()
        .nth(1)
        .ok_or("usage: acp_probe <path to claude-agent-acp>")?;
    let claude = std::env::var("CLAUDE_CODE_EXECUTABLE")
        .unwrap_or_else(|_| which("claude").unwrap_or_else(|| "claude".into()));

    // A throwaway workspace so the agent can't touch anything real.
    let cwd = std::env::temp_dir().join(format!("acp-probe-{}", std::process::id()));
    std::fs::create_dir_all(&cwd)?;
    std::fs::write(cwd.join("README.md"), "# probe\n")?;
    eprintln!("== cwd {}", cwd.display());
    eprintln!("== claude {claude}");

    let cursors: Arc<Mutex<Vec<CursorId>>> = Arc::default();
    let cursors_in = cursors.clone();

    let agent = AcpAgent::new(AcpAgentConfig::new(adapter).env("CLAUDE_CODE_EXECUTABLE", claude));

    futures::executor::block_on(
        Client
            .v1()
            .name("overhead-probe")
            .on_receive_notification(
                async move |n: SessionNotification, _cx| {
                    let kind = update_kind(&n.update);
                    if let SessionUpdate::CursorUpdate(c) = &n.update {
                        cursors_in.lock().unwrap().push(c.cursor_id.clone());
                    }
                    let sid = n.session_id.to_string();
                    println!(
                        "  [{}] {kind}: {}",
                        &sid[..sid.len().min(8)],
                        short(&n.update, 220)
                    );
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |req: RequestPermissionRequest, responder, _cx| {
                    println!("  PERMISSION tool_call={}", short(&req.tool_call, 300));
                    for o in &req.options {
                        println!("    option {:?} {:?} {}", o.kind, o.name, o.option_id);
                    }
                    // Deny: the probe must not change anything.
                    let reject = req
                        .options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::RejectOnce)
                        .map(|o| o.option_id.clone());
                    responder.respond(RequestPermissionResponse::new(match reject {
                        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
                        None => RequestPermissionOutcome::Cancelled,
                    }))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async |cx: ConnectionTo<Agent>| {
                let init = cx
                    .send_request(
                        InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                            ClientCapabilities::new()
                                .session(ClientSessionCapabilities::new().cursors(SessionCursorsCapabilities::new()))
                                .subagents(SubagentCapabilities::new()),
                        ),
                    )
                    .block_task()
                    .await?;
                println!("== initialize: agent={:?}", init.agent_info);
                println!("   capabilities: {}", short(&init.agent_capabilities, 1200));
                println!("   auth methods: {}", short(&init.auth_methods, 400));

                let session = cx
                    .send_request(NewSessionRequest::new(cwd.clone()))
                    .block_task()
                    .await?;
                let sid = session.session_id.clone();
                println!("== session/new: {sid}");
                println!("   modes: {}", short(&session.modes, 400));
                println!("   config: {}", short(&session.config_options, 800));

                println!("== prompt 1 (text only)");
                let r = cx
                    .send_request(PromptRequest::new(sid.clone(), text("Reply with exactly the word: pong")))
                    .block_task()
                    .await?;
                println!("   stop: {:?}", r.stop_reason);

                println!("== prompt 2 (should ask permission to write; probe denies)");
                let r = cx
                    .send_request(PromptRequest::new(
                        sid.clone(),
                        text("Create a file named hello.txt containing 'hi'. If you are not allowed, say so in one sentence."),
                    ))
                    .block_task()
                    .await?;
                println!("   stop: {:?}", r.stop_reason);

                let cursor = cursors.lock().unwrap().last().cloned();
                println!("== cursors seen: {:?}", cursors.lock().unwrap());

                let mut fork = ForkSessionRequest::new(sid.clone(), cwd.clone());
                if let Some(cursor) = &cursor {
                    fork = fork.cursor_id(cursor.clone());
                }
                let forked = cx.send_request(fork).block_task().await?;
                println!("== session/fork at {cursor:?}: {}", forked.session_id);

                println!("== prompt 3 (in fork: does it remember prompt 1 but not 2?)");
                let r = cx
                    .send_request(PromptRequest::new(
                        forked.session_id.clone(),
                        text("In one short sentence: what was my first message, and did I ask you to create a file?"),
                    ))
                    .block_task()
                    .await?;
                println!("   stop: {:?}", r.stop_reason);
                Ok(())
            }),
    )?;
    Ok(())
}

fn which(name: &str) -> Option<String> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|p: PathBuf| p.join(name))
            .find(|p| p.is_file())
            .map(|p| p.display().to_string())
    })
}
