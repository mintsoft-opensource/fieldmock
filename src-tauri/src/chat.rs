use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::{Poll, type_name};
use serde::Serialize;
use tokio::sync::Mutex;

/// 기기의 포트로 접속한 클라이언트들. 대화 탭마다 하나씩 연결을 가진다.
#[derive(Default)]
pub struct Chats {
    last: AtomicU32,
    open: std::sync::Mutex<HashMap<u32, Arc<Mutex<Poll>>>>,
}

/// 서버의 맵에 있는 항목 하나. 읽기 명령이 되고, 쓸 수 있으면 쓰기 명령도 된다.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    name: String,
    address: String,
    description: String,
    unit: String,
    data_type: String,
    /// 명령 항목처럼 쓰기만 되는 것은 거짓이다
    readable: bool,
    writable: bool,
    /// 쓸 수 있는 영역이지만 맵에서 읽기 전용으로 둔 항목
    locked: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    id: u32,
    commands: Vec<Command>,
    link: Link,
    failure: Option<Reason>,
}

/// 양쪽 소켓의 주소. 직렬 포트면 둘 다 이쪽 포트다. 접속하지 못했으면 `from` 이 없다.
#[derive(Serialize)]
pub struct Link {
    from: Option<String>,
    to: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    /// 보낸 요청과 받은 응답
    frames: Vec<(String, String)>,
    value: Option<String>,
    took_ms: f64,
    failure: Option<Reason>,
    link: Link,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Reason {
    Exception {
        code: u16,
    },
    /// HTTP 의 405, CoAP 의 4.05 처럼 그대로 보일 코드
    Status {
        code: String,
    },
    Timeout,
    Unmapped,
    WrongType,
    Refused {
        detail: String,
    },
}

impl From<Failure> for Reason {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Exception(code) => Reason::Exception { code },
            Failure::Status(code) => Reason::Status { code },
            Failure::Timeout => Reason::Timeout,
            Failure::Unmapped => Reason::Unmapped,
            Failure::WrongType => Reason::WrongType,
            Failure::Io(error) => Reason::Refused { detail: error.to_string() },
        }
    }
}

impl Chats {
    pub async fn open(&self, folder: &Path, device: &str, port: Option<&str>) -> Result<Opened, String> {
        let mut poll = Poll::open(folder, device, port)?;
        let failure = poll.client.connect().await.err().map(Reason::from);
        let (commands, link) = (commands(&poll), link(&poll));
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        self.open.lock().unwrap().insert(id, Arc::new(Mutex::new(poll)));
        Ok(Opened {
            id,
            commands,
            link,
            failure,
        })
    }

    /// 앱에서 맵을 고쳐 저장하면 보낼 수 있는 명령도 바뀐다
    pub async fn commands(&self, folder: &Path, id: u32) -> Result<Vec<Command>, String> {
        let poll = self.get(id)?;
        let mut poll = poll.lock().await;
        poll.reload(folder)?;
        Ok(commands(&poll))
    }

    /// 명령 하나를 보낸다. 값이 있으면 쓰고 없으면 읽는다.
    pub async fn send(&self, folder: &Path, id: u32, name: &str, value: Option<&str>) -> Result<Reply, String> {
        let poll = self.get(id)?;
        let mut poll = poll.lock().await;
        poll.reload(folder)?;
        let index = poll
            .points()
            .iter()
            .position(|point| point.name == name)
            .ok_or_else(|| format!("no point named {name}"))?;
        let result = match value {
            Some(_) if !poll.writable(&poll.points()[index]) => return Err(format!("{name} is read-only")),
            Some(value) => {
                let raw = poll.encode(index, value)?;
                poll.write(index, raw).await
            }
            None => poll.read(index).await,
        };
        let frames = poll.frames.iter().map(|(sent, received)| (hex(sent), hex(received))).collect();
        let (value, took, failure) = match result {
            Ok(reading) => (Some(reading.value.to_string()), reading.took.as_secs_f64() * 1000.0, None),
            Err(failure) => (None, 0.0, Some(failure.into())),
        };
        Ok(Reply {
            frames,
            value,
            took_ms: took,
            failure,
            link: link(&poll),
        })
    }

    pub fn close(&self, id: u32) {
        self.open.lock().unwrap().remove(&id);
    }

    fn get(&self, id: u32) -> Result<Arc<Mutex<Poll>>, String> {
        self.open
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| "the client is closed".into())
    }
}

fn commands(poll: &Poll) -> Vec<Command> {
    poll.points()
        .iter()
        .map(|point| Command {
            name: point.name.clone(),
            address: poll.address(point),
            description: point.description.clone(),
            unit: point.unit.clone(),
            data_type: type_name(point.data_type).to_string(),
            readable: poll.readable(point),
            writable: poll.writable(point),
            locked: poll.unlockable(point) && !poll.writable(point),
        })
        .collect()
}

fn link(poll: &Poll) -> Link {
    Link {
        from: poll.client.local().map(String::from),
        to: poll.place(),
    }
}

/// 화면에 보일 바이트 수. HTTP 문서 하나가 몇 MB 일 때도 있다
const SHOWN: usize = 4096;

fn hex(bytes: &[u8]) -> String {
    let mut shown: Vec<String> = bytes.iter().take(SHOWN).map(|byte| format!("{byte:02X}")).collect();
    if bytes.len() > SHOWN {
        shown.push("…".into());
    }
    shown.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldmock_engine::{Engine, Origin};
    use serde_json::json;

    #[tokio::test]
    async fn sends_one_command_at_a_time() {
        let folder = tempfile::tempdir().unwrap();
        fieldmock_engine::sample::create(folder.path()).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let engine = Engine::open(folder.path()).unwrap();
        let device = json!({"id": "chat", "name": "Chat", "map": "power-meter", "port": port});
        engine
            .call("save_device", json!({"create": true, "device": device}), Origin::App)
            .await
            .unwrap();

        let chats = Chats::default();
        let opened = chats.open(folder.path(), "chat", None).await.unwrap();
        assert!(matches!(opened.failure, Some(Reason::Refused { .. })) && opened.link.from.is_none());

        engine.call("start_device", json!({"id": "chat"}), Origin::App).await.unwrap();
        let id = opened.id;
        let command = opened
            .commands
            .iter()
            .find(|command| command.writable)
            .expect("the sample has a writable point");
        let wrote = chats.send(folder.path(), id, &command.name, Some("1")).await.unwrap();
        assert_eq!((wrote.failure.is_none(), wrote.frames.len()), (true, 1));
        assert!(wrote.link.from.is_some());
        let read = chats.send(folder.path(), id, &command.name, None).await.unwrap();
        assert!(read.value.is_some() && !read.frames[0].1.is_empty());

        let fixed = opened.commands.iter().find(|command| !command.writable).unwrap();
        assert!(chats.send(folder.path(), id, &fixed.name, Some("1")).await.is_err());
        // 코일은 화면의 0·1 버튼으로 쓴다
        assert!(chats.send(folder.path(), id, "relay", Some("1")).await.unwrap().failure.is_none());

        // 맵에서 허용하면 같은 연결로 여러 레지스터짜리 값도 쓴다
        let locked = opened.commands.iter().find(|command| command.name == "power").unwrap();
        assert!(locked.locked && !locked.writable);
        let mut map = engine.call("get_map", json!({"id": "power-meter"}), Origin::App).await.unwrap()["map"].take();
        for point in map["points"].as_array_mut().unwrap() {
            point["access"] = json!("rw");
        }
        engine.call("save_map", json!({"map": map}), Origin::App).await.unwrap();
        for (name, value) in [("current", "12.5"), ("power", "-70000"), ("energy", "123456.78")] {
            let wrote = chats.send(folder.path(), id, name, Some(value)).await.unwrap();
            assert!(wrote.failure.is_none(), "{name}");
            let read = chats.send(folder.path(), id, name, None).await.unwrap();
            assert_eq!(read.value.as_deref(), Some(value));
        }
        chats.close(id);
        assert!(chats.send(folder.path(), id, &command.name, None).await.is_err());
    }
}
