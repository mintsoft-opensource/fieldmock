use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use tauri::ipc::Channel;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

use crate::acp::{Agent, Answer};
use crate::clis::{self, Chat, Tools};
use crate::family::Family;

/// 고를 수 있는 답이나 로그인 방법
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    /// 이어서 말할 때 넘길 대화 번호
    Session {
        id: String,
    },
    Text {
        text: String,
    },
    /// 앞의 말에 이어지는 조각
    Chunk {
        text: String,
    },
    Step {
        id: String,
        tool: String,
    },
    StepDone {
        id: String,
        failed: bool,
    },
    Failed {
        text: String,
    },
    /// CLI 가 사용자의 허락을 기다린다
    Ask {
        id: String,
        title: String,
        details: String,
        options: Vec<Choice>,
    },
    Login {
        reason: String,
        methods: Vec<Choice>,
    },
}

/// ACP 가 아니라 자기 형식으로 답하는 CLI
#[derive(Clone, Copy, PartialEq)]
enum Direct {
    Claude,
    Codex,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    tool: String,
    prompt: String,
    session: Option<String>,
    /// 로그인이 필요하다고 했을 때 사용자가 고른 방법
    login: Option<String>,
    files: Vec<PathBuf>,
}

/// FieldMock 도구와 첨부 파일 읽기만 쓰게 한다. 다른 MCP 서버와 사용자 설정은 읽지 않는다.
fn arguments(tool: Direct, tools: &Tools, session: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match tool {
        Direct::Claude => {
            out.extend(
                [
                    "-p",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--restricted",
                    "--tools",
                    "Read",
                    "--strict-mcp-config",
                ]
                .map(String::from),
            );
            out.extend(clis::claude(tools));
            out.extend(["--allowedTools", "mcp__fieldmock,Read"].map(String::from));
            if let Some(session) = session {
                out.extend(["--resume".into(), session.into()]);
            }
        }
        Direct::Codex => {
            out.extend(["exec", "--json", "--skip-git-repo-check", "--ignore-user-config", "-s", "read-only"].map(String::from));
            out.extend(["-c", "approval_policy=\"never\""].map(String::from));
            out.extend(clis::codex(tools));
            if let Some(session) = session {
                out.extend(["resume".into(), session.into()]);
            }
            out.push("-".into());
        }
    }
    out
}

fn parse(tool: Direct, line: &str) -> Vec<Event> {
    let Ok(message) = serde_json::from_str::<Json>(line) else {
        return Vec::new();
    };
    let text = |value: &Json| value.as_str().unwrap_or_default().to_string();
    match tool {
        Direct::Claude => match message["type"].as_str() {
            Some("system") if message["subtype"] == "init" => vec![Event::Session {
                id: text(&message["session_id"]),
            }],
            Some("assistant" | "user") => message["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| match part["type"].as_str()? {
                    "text" if message["type"] == "assistant" => Some(Event::Text { text: text(&part["text"]) }),
                    "tool_use" => Some(Event::Step {
                        id: text(&part["id"]),
                        tool: text(&part["name"]).trim_start_matches("mcp__fieldmock__").into(),
                    }),
                    "tool_result" => Some(Event::StepDone {
                        id: text(&part["tool_use_id"]),
                        failed: part["is_error"] == true,
                    }),
                    _ => None,
                })
                .collect(),
            Some("result") if message["is_error"] == true => vec![Event::Failed {
                text: text(&message["result"]),
            }],
            _ => Vec::new(),
        },
        Direct::Codex => {
            let item = &message["item"];
            match (message["type"].as_str(), item["type"].as_str()) {
                (Some("thread.started"), _) => vec![Event::Session {
                    id: text(&message["thread_id"]),
                }],
                (Some("item.completed"), Some("agent_message")) => vec![Event::Text { text: text(&item["text"]) }],
                (Some("item.started"), Some("mcp_tool_call")) => vec![Event::Step {
                    id: text(&item["id"]),
                    tool: text(&item["tool"]),
                }],
                (Some("item.completed"), Some("mcp_tool_call")) => vec![Event::StepDone {
                    id: text(&item["id"]),
                    failed: item["status"] == "failed" || item["result"]["isError"] == true,
                }],
                (Some("turn.failed"), _) => vec![Event::Failed {
                    text: text(&message["error"]["message"]),
                }],
                _ => Vec::new(),
            }
        }
    }
}

/// 시킨 일이 끝날 때까지 기다린다. `stop` 이 울리면 바로 끝낸다. `agent` 는 켜 둔 ACP 대화다.
pub async fn run(
    request: Request,
    executable: &Path,
    workspace: &Path,
    stop: &mut watch::Receiver<u64>,
    events: &Channel<Event>,
    agent: &mut Option<Agent>,
    answers: &mut UnboundedReceiver<Answer>,
) -> Result<(), String> {
    // 첨부는 이 폴더에 풀어 둔다. AI 는 파일을 이 안에서만 찾으면 된다
    let home = fieldmock_engine::home()?;
    let desk = home.join("ai");
    let tools = Tools {
        executable,
        home: &home,
        workspace,
    };
    if request.session.is_none() {
        *agent = None;
        // 새 대화에는 지난 대화의 첨부 사본이 필요 없다
        let _ = std::fs::remove_dir_all(&desk);
    }
    std::fs::create_dir_all(&desk).map_err(|error| error.to_string())?;
    let mut prompt = request.prompt;
    if !request.files.is_empty() {
        let (root, files) = (desk.clone(), request.files);
        // 큰 압축을 푸는 동안 화면이 멈추지 않게 한다
        let watching = stop.clone();
        let stopped = move || watching.has_changed().unwrap_or(true);
        let placed = tokio::task::spawn_blocking(move || crate::attach::place(&root, &files, &stopped)).await;
        if stop.has_changed().unwrap_or(true) {
            return Ok(());
        }
        prompt.push_str(&placed.map_err(|_| "cannot read the attachments".to_string())??);
    }
    let tool = match clis::chat(&request.tool) {
        Chat::Claude => Direct::Claude,
        Chat::Codex => Direct::Codex,
        _ => {
            let kept = agent
                .take()
                .filter(|agent| agent.tool == request.tool && agent.workspace == workspace)
                .and_then(|mut agent| agent.is_open().then_some(agent));
            let mut open = match kept {
                Some(kept) => kept,
                None => {
                    let mut new = Agent::start(&request.tool, &clis::acp(&request.tool, tools.home)?, &desk, workspace)?;
                    let opened = tokio::select! {
                        opened = new.open(&desk, &tools, request.login.as_deref(), events, answers) => opened?,
                        _ = stop.changed() => return Ok(()),
                    };
                    if !opened {
                        return Ok(());
                    }
                    let _ = events.send(Event::Session { id: new.session().into() });
                    new
                }
            };
            if open.say(&prompt, stop, events, answers).await? {
                *agent = Some(open);
            }
            return Ok(());
        }
    };
    *agent = None;
    let name = request.tool.as_str();
    let program = clis::program(name)?;
    let mut command = Command::new(&program);
    command
        .args(arguments(tool, &tools, request.session.as_deref()))
        .current_dir(&desk)
        .env("PATH", std::env::join_paths(clis::folders()).map_err(|error| error.to_string())?)
        .env_remove("CLAUDECODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut family = Family::spawn(&mut command).map_err(|error| format!("cannot start {name}: {error}"))?;
    let child = &mut family.child;
    let (mut input, output, mut errors) = (
        child.stdin.take().expect("piped"),
        child.stdout.take().expect("piped"),
        child.stderr.take().expect("piped"),
    );
    let complaint = tokio::spawn(async move {
        // 윈도우의 명령 껍데기는 UTF-8 이 아닌 글자로 말하기도 한다
        let mut text = Vec::new();
        let _ = errors.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    });
    let work = async {
        let _ = input.write_all(prompt.as_bytes()).await;
        drop(input);
        let mut told = false;
        let mut lines = BufReader::new(output).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            for event in parse(tool, &line) {
                told |= matches!(event, Event::Failed { .. });
                let _ = events.send(event);
            }
        }
        (family.wait().await, told)
    };
    let (status, told) = tokio::select! {
        done = work => done,
        _ = stop.changed() => return Ok(()),
    };
    if told || status.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    // 자손이 출력을 쥐고 있으면 끝나지 않을 수 있다
    let complaint = tokio::time::timeout(Duration::from_secs(1), complaint).await;
    let complaint = complaint.ok().and_then(Result::ok).unwrap_or_default();
    let last = complaint.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
    Err(format!("{name} stopped: {last}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_claude_events() {
        let call = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"mcp__fieldmock__list_maps","input":{}}]}}"#;
        assert_eq!(
            parse(Direct::Claude, call),
            [
                Event::Text { text: "hi".into() },
                Event::Step {
                    id: "t1".into(),
                    tool: "list_maps".into()
                }
            ]
        );
        let result = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true},{"type":"text","text":"x"}]}}"#;
        assert_eq!(
            parse(Direct::Claude, result),
            [Event::StepDone {
                id: "t1".into(),
                failed: true
            }]
        );
        assert!(parse(Direct::Claude, "not json").is_empty());
    }

    #[test]
    fn reads_codex_events() {
        let start = r#"{"type":"item.started","item":{"id":"i3","type":"mcp_tool_call","server":"fieldmock","tool":"read_points"}}"#;
        assert_eq!(
            parse(Direct::Codex, start),
            [Event::Step {
                id: "i3".into(),
                tool: "read_points".into()
            }]
        );
        let failed = r#"{"type":"turn.failed","error":{"message":"no login"}}"#;
        assert_eq!(parse(Direct::Codex, failed), [Event::Failed { text: "no login".into() }]);
    }

    #[test]
    fn allows_only_fieldmock() {
        let tools = Tools {
            executable: Path::new("/x/fieldmock"),
            home: Path::new("/h"),
            workspace: Path::new("/a b/plant"),
        };
        let claude = arguments(Direct::Claude, &tools, Some("s1"));
        for wanted in ["--strict-mcp-config", "--restricted", "mcp__fieldmock,Read", "s1"] {
            assert!(claude.iter().any(|argument| argument == wanted), "{wanted}");
        }
        let codex = arguments(Direct::Codex, &tools, Some("s1"));
        assert_eq!(codex[codex.len() - 3..], ["resume", "s1", "-"]);
    }
}
