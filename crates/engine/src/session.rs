use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::engine::{Engine, Origin};

const MAX_MESSAGE: u64 = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
    method: String,
    params: Json,
    #[serde(default)]
    app: bool,
}

struct Owned {
    engine: Arc<Engine>,
    control: JoinHandle<()>,
    endpoint: PathBuf,
    _lock: File,
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.control.abort();
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

/// 작업 폴더에 대한 연결. 폴더의 엔진을 직접 소유하거나, 이미 소유한 프로세스에 붙는다.
pub struct Session {
    /// 비어 있으면 앱이 연 폴더를 따라간다
    root: Option<PathBuf>,
    origin: Origin,
    may_own: bool,
    owned: Mutex<Option<Owned>>,
}

impl Session {
    pub fn open(root: &Path, origin: Origin, may_own: bool) -> Result<Self, String> {
        let root = root
            .canonicalize()
            .map_err(|error| format!("cannot open {}: {error}", root.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a folder", root.display()));
        }
        Ok(Session {
            root: Some(root),
            origin,
            may_own,
            owned: Mutex::new(None),
        })
    }

    /// 떠 있는 앱에 붙는다.
    pub fn follow_app() -> Self {
        Session {
            root: None,
            origin: Origin::Tool,
            may_own: false,
            owned: Mutex::new(None),
        }
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub async fn is_owner(&self) -> bool {
        self.owned.lock().await.is_some()
    }

    pub async fn call(&self, method: &str, params: Json) -> Result<Json, String> {
        let root = match &self.root {
            Some(root) => root.clone(),
            None => app_workspace().ok_or("the FieldMock app is not running. Open the app, or pass --workspace <folder>")?,
        };
        let (lock_path, endpoint_path) = paths(&root)?;
        for attempt in 0..20 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if self.may_own
                && let Some(engine) = self.own(&root, &lock_path, &endpoint_path).await?
            {
                return engine.call(method, params, self.origin).await;
            }
            let endpoint = std::fs::read_to_string(&endpoint_path)
                .ok()
                .and_then(|text| serde_json::from_str::<Endpoint>(&text).ok());
            if let Some(endpoint) = endpoint
                && let Ok(stream) = TcpStream::connect(("127.0.0.1", endpoint.port)).await
            {
                let request = Request {
                    token: endpoint.token,
                    method: method.into(),
                    params,
                    app: self.origin == Origin::App,
                };
                return ask(stream, &request).await;
            }
            if !self.may_own {
                break;
            }
        }
        Err(match self.root {
            None => "the FieldMock app is not running. Open the app, or pass --workspace <folder>".into(),
            Some(_) if self.may_own => "another FieldMock process holds this folder but does not answer".into(),
            Some(_) => "nothing is running for this folder. Start it with the app or `fieldmock run <folder> --freeze`".into(),
        })
    }

    async fn own(&self, root: &Path, lock_path: &Path, endpoint_path: &Path) -> Result<Option<Arc<Engine>>, String> {
        let mut owned = self.owned.lock().await;
        if let Some(owned) = owned.as_ref() {
            return Ok(Some(owned.engine.clone()));
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)
            .map_err(|error| error.to_string())?;
        if lock.try_lock().is_err() {
            return Ok(None);
        }
        let engine = Arc::new(Engine::open(root)?);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| error.to_string())?;
        let port = listener.local_addr().map_err(|error| error.to_string())?.port();
        let token = format!("{:032x}{:032x}", rand::random::<u128>(), rand::random::<u128>());
        write_private(
            endpoint_path,
            &json!(Endpoint {
                port,
                token: token.clone()
            })
            .to_string(),
        )?;
        let control = tokio::spawn(control(listener, token, engine.clone()));
        *owned = Some(Owned {
            engine: engine.clone(),
            control,
            endpoint: endpoint_path.into(),
            _lock: lock,
        });
        Ok(Some(engine))
    }

    /// 포트를 모두 닫고 폴더를 놓는다. 다른 프로세스에 붙어 있었다면 편집 중 표시만 거둔다.
    pub async fn close(&self) {
        if self.origin == Origin::App && !self.is_owner().await {
            let visitor = Session {
                root: self.root.clone(),
                origin: Origin::App,
                may_own: false,
                owned: Mutex::new(None),
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), visitor.call("set_dirty", json!({"ids": []}))).await;
        }
        if let Some(owned) = self.owned.lock().await.take() {
            let _ = owned.engine.call("stop_all", json!({}), self.origin).await;
        }
    }
}

async fn control(listener: TcpListener, token: String, engine: Arc<Engine>) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => if let Ok((stream, _)) = accepted {
                let (token, engine) = (token.clone(), engine.clone());
                connections.spawn(async move { let _ = answer(stream, &token, &engine).await; });
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn answer(stream: TcpStream, token: &str, engine: &Engine) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read.take(MAX_MESSAGE)).read_line(&mut line).await?;
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(request) if request.token == token => {
            let origin = if request.app { Origin::App } else { Origin::Tool };
            match engine.call(&request.method, request.params, origin).await {
                Ok(result) => json!({"result": result}),
                Err(error) => json!({"error": error}),
            }
        }
        _ => json!({"error": "refused"}),
    };
    write.write_all(format!("{reply}\n").as_bytes()).await
}

async fn ask(mut stream: TcpStream, request: &Request) -> Result<Json, String> {
    let io = |error: std::io::Error| format!("lost the connection to FieldMock: {error}");
    stream.write_all(format!("{}\n", json!(request)).as_bytes()).await.map_err(io)?;
    let mut text = String::new();
    BufReader::new(stream.take(MAX_MESSAGE)).read_line(&mut text).await.map_err(io)?;
    let mut reply: Json = serde_json::from_str(&text).map_err(|_| "lost the connection to FieldMock".to_string())?;
    match reply.get("error").and_then(Json::as_str) {
        Some(error) => Err(error.into()),
        None => Ok(reply["result"].take()),
    }
}

/// 토큰과 최근 폴더를 두는 곳. 작업 폴더에 두면 Git 에 올라갈 수 있어 따로 둔다.
pub fn home() -> Result<PathBuf, String> {
    let home = match std::env::var_os("FIELDMOCK_HOME") {
        Some(path) => PathBuf::from(path),
        None => std::env::home_dir().ok_or("cannot find the home folder")?.join(".fieldmock"),
    };
    std::fs::create_dir_all(home.join("engines")).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700));
    }
    Ok(home)
}

fn paths(root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let base = home()?
        .join("engines")
        .join(crate::workspace::digest(root.as_os_str().as_encoded_bytes()));
    Ok((base.with_extension("lock"), base.with_extension("json")))
}

pub fn app_workspace() -> Option<PathBuf> {
    let text = std::fs::read_to_string(home().ok()?.join("app.json")).ok()?;
    let value: Json = serde_json::from_str(&text).ok()?;
    PathBuf::from(value["workspace"].as_str()?).canonicalize().ok()
}

pub fn remember_app_workspace(root: &Path) -> Result<(), String> {
    write_private(&home()?.join("app.json"), &json!({"workspace": root}).to_string())
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options
        .open(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&temporary, path));
    result.map_err(|error| format!("cannot write {}: {error}", path.display()))
}
