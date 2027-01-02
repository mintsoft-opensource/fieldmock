use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value as Json, json};
use tauri::ipc::Channel;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;

use crate::ai::{Choice, Event};
use crate::clis::{Launch, Tools, folders};
use crate::family::Family;

/// 사용자가 고른 답. 고르지 않았으면 거절한 것이다.
#[derive(Deserialize)]
pub struct Answer {
    pub id: String,
    pub option: Option<String>,
}

enum Fault {
    /// CLI 가 돌려준 오류
    Refused(i64, String),
    Closed,
}

/// Agent Client Protocol 로 대화 중인 CLI. 대화가 이어지는 동안 켜 둔다.
pub struct Agent {
    pub tool: String,
    pub workspace: PathBuf,
    family: Family,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    errors: Arc<Mutex<String>>,
    last: u64,
    session: String,
    logins: Vec<Choice>,
    /// 아직 답하지 않은 허락 요청
    asking: Vec<Json>,
}

const AUTH_REQUIRED: i64 = -32000;

impl Agent {
    pub fn start(tool: &str, launch: &Launch, desk: &Path, workspace: &Path) -> Result<Self, String> {
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .current_dir(desk)
            .env("PATH", std::env::join_paths(folders()).map_err(|error| error.to_string())?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut family = Family::spawn(&mut command).map_err(|error| format!("cannot start {tool}: {error}"))?;
        let errors = Arc::new(Mutex::new(String::new()));
        let (mut stream, kept) = (family.child.stderr.take().expect("piped"), errors.clone());
        tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while let Ok(read @ 1..) = stream.read(&mut buffer).await {
                let mut kept = kept.lock().unwrap();
                kept.push_str(&String::from_utf8_lossy(&buffer[..read]));
                // 끝난 이유는 마지막에 있다
                let extra = kept.len().saturating_sub(8192);
                if let Some(at) = (extra..kept.len()).find(|at| kept.is_char_boundary(*at)) {
                    kept.drain(..at);
                }
            }
        });
        Ok(Agent {
            tool: tool.into(),
            workspace: workspace.into(),
            input: family.child.stdin.take().expect("piped"),
            lines: BufReader::new(family.child.stdout.take().expect("piped")).lines(),
            family,
            errors,
            last: 0,
            session: String::new(),
            logins: Vec::new(),
            asking: Vec::new(),
        })
    }

    pub fn is_open(&mut self) -> bool {
        !self.session.is_empty() && self.family.is_running()
    }

    /// 대화를 연다. 로그인이 필요하면 방법을 알리고 false 를 돌려준다.
    pub async fn open(
        &mut self,
        desk: &Path,
        tools: &Tools<'_>,
        login: Option<&str>,
        events: &Channel<Event>,
        answers: &mut UnboundedReceiver<Answer>,
    ) -> Result<bool, String> {
        let hello = json!({
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
            "clientInfo": {"name": "fieldmock", "title": "FieldMock", "version": env!("CARGO_PKG_VERSION")},
        });
        let about = self.ask("initialize", hello, events, answers).await;
        let about = about.map_err(|fault| self.explain(fault))?;
        self.logins = about["authMethods"]
            .as_array()
            .into_iter()
            .flatten()
            // 터미널에서만 되는 방법은 터미널에서 한다
            .filter(|method| method["type"].is_null() || method["type"] == "agent")
            .filter_map(|method| {
                Some(Choice {
                    id: method["id"].as_str()?.into(),
                    name: method["name"].as_str().unwrap_or_default().into(),
                })
            })
            .collect();
        if let Some(login) = login {
            let done = self.ask("authenticate", json!({"methodId": login}), events, answers).await;
            if let Err(fault) = done {
                // 다른 방법을 고를 수 있게 한다
                let _ = events.send(Event::Login {
                    reason: self.explain(fault),
                    methods: self.logins.clone(),
                });
                return Ok(false);
            }
        }
        let server = json!({
            "name": "fieldmock",
            "command": tools.executable,
            "args": tools.args(),
            "env": [{"name": "FIELDMOCK_HOME", "value": tools.home}],
        });
        match self
            .ask("session/new", json!({"cwd": desk, "mcpServers": [server]}), events, answers)
            .await
        {
            Ok(session) => {
                self.session = session["sessionId"].as_str().unwrap_or_default().into();
                Ok(true)
            }
            Err(Fault::Refused(AUTH_REQUIRED, reason)) => {
                let _ = events.send(Event::Login {
                    reason,
                    methods: self.logins.clone(),
                });
                Ok(false)
            }
            Err(fault) => Err(self.explain(fault)),
        }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// 말을 걸고 답이 끝날 때까지 기다린다. `stop` 이 울리면 멈추게 하고, 멈추지 않으면 false 를 돌려준다.
    pub async fn say(
        &mut self,
        text: &str,
        stop: &mut watch::Receiver<u64>,
        events: &Channel<Event>,
        answers: &mut UnboundedReceiver<Answer>,
    ) -> Result<bool, String> {
        let prompt = json!({"sessionId": self.session, "prompt": [{"type": "text", "text": text}]});
        let id = self.request("session/prompt", prompt).await.map_err(|fault| self.explain(fault))?;
        let done = tokio::select! {
            done = self.wait(id, events, answers) => Some(done),
            _ = stop.changed() => None,
        };
        let done = match done {
            Some(done) => done,
            None => {
                for asked in std::mem::take(&mut self.asking) {
                    let _ = self
                        .send(json!({"id": asked, "result": {"outcome": {"outcome": "cancelled"}}}))
                        .await;
                }
                let _ = self
                    .send(json!({"method": "session/cancel", "params": {"sessionId": self.session}}))
                    .await;
                match tokio::time::timeout(Duration::from_secs(5), self.wait(id, events, answers)).await {
                    Ok(done) => return Ok(done.is_ok()),
                    Err(_) => return Ok(false),
                }
            }
        };
        match done {
            Ok(_) => Ok(true),
            Err(fault) => Err(self.explain(fault)),
        }
    }

    fn explain(&self, fault: Fault) -> String {
        let reason = match fault {
            Fault::Refused(_, reason) => plain(&reason),
            Fault::Closed => {
                let errors = self.errors.lock().unwrap();
                let last = errors.lines().rev().find(|line| !line.trim().is_empty());
                last.unwrap_or_default().trim().to_string()
            }
        };
        format!("{} stopped: {reason}", self.tool)
    }

    async fn send(&mut self, mut message: Json) -> Result<(), Fault> {
        message["jsonrpc"] = json!("2.0");
        let line = format!("{message}\n");
        self.input.write_all(line.as_bytes()).await.map_err(|_| Fault::Closed)?;
        self.input.flush().await.map_err(|_| Fault::Closed)
    }

    async fn request(&mut self, method: &str, params: Json) -> Result<u64, Fault> {
        self.last += 1;
        self.send(json!({"id": self.last, "method": method, "params": params})).await?;
        Ok(self.last)
    }

    async fn ask(
        &mut self,
        method: &str,
        params: Json,
        events: &Channel<Event>,
        answers: &mut UnboundedReceiver<Answer>,
    ) -> Result<Json, Fault> {
        let id = self.request(method, params).await?;
        self.wait(id, events, answers).await
    }

    /// `id` 의 답이 올 때까지 소식을 전하고 허락 요청을 주고받는다
    async fn wait(&mut self, id: u64, events: &Channel<Event>, answers: &mut UnboundedReceiver<Answer>) -> Result<Json, Fault> {
        loop {
            let line = tokio::select! {
                line = self.lines.next_line() => line.ok().flatten().ok_or(Fault::Closed)?,
                Some(answer) = answers.recv() => {
                    let id = serde_json::from_str::<Json>(&answer.id).unwrap_or_default();
                    if let Some(at) = self.asking.iter().position(|asked| *asked == id) {
                        let asked = self.asking.remove(at);
                        let outcome = match answer.option {
                            Some(option) => json!({"outcome": "selected", "optionId": option}),
                            None => json!({"outcome": "cancelled"}),
                        };
                        self.send(json!({"id": asked, "result": {"outcome": outcome}})).await?;
                    }
                    continue;
                }
            };
            let Ok(message) = serde_json::from_str::<Json>(&line) else {
                continue;
            };
            let method = message["method"].as_str();
            match (method, message.get("id")) {
                (None, Some(answered)) if *answered == json!(id) => {
                    return match message.get("error") {
                        Some(error) => Err(Fault::Refused(
                            error["code"].as_i64().unwrap_or_default(),
                            error["message"].as_str().unwrap_or_default().into(),
                        )),
                        None => Ok(message["result"].clone()),
                    };
                }
                (Some("session/request_permission"), Some(asked)) => {
                    self.asking.push(asked.clone());
                    let _ = events.send(permission(asked, &message["params"]));
                }
                (Some(_), Some(unknown)) => {
                    let error = json!({"code": -32601, "message": "not supported"});
                    self.send(json!({"id": unknown, "error": error})).await?;
                }
                (Some("session/update"), None) => {
                    for event in news(&message["params"]["update"]) {
                        let _ = events.send(event);
                    }
                }
                _ => {}
            }
        }
    }
}

/// 서비스의 오류를 JSON 째로 돌려주는 CLI 가 있어 그 안의 문구를 꺼낸다
fn plain(reason: &str) -> String {
    let inner = serde_json::from_str::<Json>(reason).ok();
    match inner
        .as_ref()
        .and_then(|error| error["error"]["message"].as_str().or(error["message"].as_str()))
    {
        Some(message) => plain(message),
        None => reason.trim().into(),
    }
}

fn permission(id: &Json, params: &Json) -> Event {
    let call = &params["toolCall"];
    let input = &call["rawInput"];
    let options = params["options"].as_array().into_iter().flatten().filter_map(|option| {
        Some(Choice {
            id: option["optionId"].as_str()?.into(),
            name: option["name"].as_str().unwrap_or_default().into(),
        })
    });
    Event::Ask {
        id: id.to_string(),
        title: call["title"].as_str().unwrap_or_default().into(),
        details: if input.is_null() { String::new() } else { input.to_string() },
        options: options.collect(),
    }
}

fn news(update: &Json) -> Vec<Event> {
    let id = || update["toolCallId"].as_str().unwrap_or_default().to_string();
    let done = match update["status"].as_str() {
        Some("completed") => Some(Event::StepDone { id: id(), failed: false }),
        Some("failed") => Some(Event::StepDone { id: id(), failed: true }),
        _ => None,
    };
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => update["content"]["text"]
            .as_str()
            .map(|text| Event::Chunk { text: text.into() })
            .into_iter()
            .collect(),
        Some("tool_call") => {
            let step = Event::Step {
                id: id(),
                tool: update["title"].as_str().unwrap_or_default().into(),
            };
            std::iter::once(step).chain(done).collect()
        }
        Some("tool_call_update") => done.into_iter().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_a_service_error() {
        let inner = json!({"error": {"code": 400, "message": "bad key"}}).to_string();
        assert_eq!(plain(&json!({"error": {"message": inner}}).to_string()), "bad key");
        assert_eq!(plain("no login\n"), "no login");
    }

    #[test]
    fn reads_updates() {
        let chunk = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        assert_eq!(news(&chunk), [Event::Chunk { text: "hi".into() }]);
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "list_maps", "status": "completed"});
        let step = Event::Step {
            id: "c1".into(),
            tool: "list_maps".into(),
        };
        let done = Event::StepDone {
            id: "c1".into(),
            failed: false,
        };
        assert_eq!(news(&call), [step, done]);
        assert!(news(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress"})).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn talks_asks_and_offers_a_login() {
        // 로그인 전에는 거절하고, 허락을 구한 뒤 고른 답을 그대로 말하는 가짜 CLI
        let script = r#"
import json, sys
ready = False
def send(m): print(json.dumps({"jsonrpc": "2.0", **m}), flush=True)
for line in sys.stdin:
    m = json.loads(line); method = m.get("method")
    if method == "initialize": send({"id": m["id"], "result": {"authMethods": [{"id": "key", "name": "Key"}, {"id": "tty", "name": "T", "type": "terminal"}]}})
    elif method == "authenticate": ready = True; send({"id": m["id"], "result": {}})
    elif method == "session/new":
        if ready: assert m["params"]["mcpServers"][0]["name"] == "fieldmock"; send({"id": m["id"], "result": {"sessionId": "s1"}})
        else: send({"id": m["id"], "error": {"code": -32000, "message": "login"}})
    elif method == "session/prompt":
        prompt = m["id"]
        send({"id": "p1", "method": "session/request_permission", "params": {"toolCall": {"title": "write", "rawInput": {"a": 1}}, "options": [{"optionId": "yes", "name": "Allow"}]}})
    elif m.get("id") == "p1":
        send({"method": "session/update", "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"text": m["result"]["outcome"]["optionId"]}}}})
        send({"id": prompt, "result": {"stopReason": "end_turn"}})
"#;
        let launch = Launch {
            program: "/usr/bin/env".into(),
            args: ["python3", "-c", script].map(String::from).into(),
        };
        let folder = std::env::temp_dir();
        let tools = Tools {
            executable: Path::new("/x/fieldmock"),
            home: &folder,
            workspace: &folder,
        };
        let (tell, heard) = std::sync::mpsc::channel();
        let (send, mut answers) = tokio::sync::mpsc::unbounded_channel();
        let events = Channel::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Json(text) = body {
                let event: Json = serde_json::from_str(&text).unwrap();
                if event["kind"] == "ask" {
                    let answer = json!({"id": event["id"], "option": event["options"][0]["id"]});
                    let _ = send.send(serde_json::from_value(answer).unwrap());
                }
                let _ = tell.send(event);
            }
            Ok(())
        });
        let mut agent = Agent::start("fake", &launch, &folder, &folder).unwrap();
        assert!(!agent.open(&folder, &tools, None, &events, &mut answers).await.unwrap());
        assert_eq!(heard.recv().unwrap()["methods"], json!([{"id": "key", "name": "Key"}]));

        let mut agent = Agent::start("fake", &launch, &folder, &folder).unwrap();
        assert!(agent.open(&folder, &tools, Some("key"), &events, &mut answers).await.unwrap());
        assert!(agent.is_open());
        assert!(agent.say("hi", &mut watch::channel(0).1, &events, &mut answers).await.unwrap());
        assert_eq!(heard.recv().unwrap()["details"], r#"{"a":1}"#);
        assert_eq!(heard.recv().unwrap(), json!({"kind": "chunk", "text": "yes"}));
    }
}
