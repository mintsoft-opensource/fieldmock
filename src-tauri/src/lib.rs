mod acp;
mod ai;
mod attach;
mod chat;
mod clis;
mod family;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use fieldmock_engine::{Origin, Session, app_workspace, remember_app_workspace, sample};
use serde::Serialize;
use serde_json::Value as Json;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::{Mutex, RwLock, mpsc, watch};

#[derive(Default)]
struct App {
    session: RwLock<Option<Arc<Session>>>,
    /// AI 는 한 번에 하나만 일한다. ACP 대화는 다음 말까지 켜 둔다.
    ai: Mutex<Option<acp::Agent>>,
    ai_answers: std::sync::Mutex<Option<mpsc::UnboundedSender<acp::Answer>>>,
    /// 멈추라고 할 때마다 오르는 수. 일이 시작된 뒤에 오른 것은 언제 보아도 놓치지 않는다
    ai_stop: watch::Sender<u64>,
    chats: chat::Chats,
}

impl App {
    async fn folder(&self) -> Option<PathBuf> {
        let session = self.session.read().await;
        session.as_ref()?.root().map(Path::to_path_buf)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    workspace: Option<PathBuf>,
    executable: PathBuf,
    version: &'static str,
}

#[tauri::command]
async fn call(app: State<'_, App>, method: String, params: Json) -> Result<Json, String> {
    let session = app.session.read().await.clone().ok_or("no folder is open")?;
    session.call(&method, params).await
}

#[tauri::command]
async fn app_info(app: State<'_, App>) -> Result<Info, String> {
    Ok(Info {
        workspace: app.folder().await,
        executable: executable(),
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// AppImage 안의 경로는 실행할 때마다 바뀌므로 AppImage 파일 자체를 알려준다.
fn executable() -> PathBuf {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_default()
}

/// 폴더를 골라 연다. 취소하면 null 을 돌려준다.
#[tauri::command]
async fn choose_workspace(handle: AppHandle, app: State<'_, App>) -> Result<Option<PathBuf>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    handle.dialog().file().pick_folder(move |folder| {
        let _ = send.send(folder);
    });
    let Some(folder) = receive.await.ok().flatten() else {
        return Ok(None);
    };
    let folder = folder.into_path().map_err(|error| error.to_string())?;
    open(&app, &folder).await.map(Some)
}

/// 기기의 포트로 접속한다. 맵의 항목이 보낼 수 있는 명령이다.
#[tauri::command]
async fn chat_open(app: State<'_, App>, device: String, port: Option<String>) -> Result<chat::Opened, String> {
    let folder = app.folder().await.ok_or("no folder is open")?;
    app.chats.open(&folder, &device, port.as_deref()).await
}

#[tauri::command]
async fn chat_commands(app: State<'_, App>, id: u32) -> Result<Vec<chat::Command>, String> {
    let folder = app.folder().await.ok_or("no folder is open")?;
    app.chats.commands(&folder, id).await
}

#[tauri::command]
async fn chat_send(app: State<'_, App>, id: u32, point: String, value: Option<String>) -> Result<chat::Reply, String> {
    let folder = app.folder().await.ok_or("no folder is open")?;
    app.chats.send(&folder, id, &point, value.as_deref()).await
}

#[tauri::command]
async fn chat_close(app: State<'_, App>, id: u32) -> Result<(), String> {
    app.chats.close(id);
    Ok(())
}

/// 셸에 PATH 를 물어 시간이 걸릴 수 있어 화면을 막지 않는 곳에서 찾는다
#[tauri::command]
async fn ai_clis() -> Result<Vec<clis::Cli>, String> {
    let home = fieldmock_engine::home()?;
    tauri::async_runtime::spawn_blocking(move || clis::list(&home))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn ai_cli_save(cli: clis::Custom) -> Result<(), String> {
    clis::save(&fieldmock_engine::home()?, cli)
}

#[tauri::command]
async fn ai_cli_remove(name: String) -> Result<(), String> {
    clis::remove(&fieldmock_engine::home()?, &name)
}

#[tauri::command]
async fn ai_send(app: State<'_, App>, request: ai::Request, events: Channel<ai::Event>) -> Result<(), String> {
    let folder = app.folder().await.ok_or("no folder is open")?;
    let mut agent = app.ai.try_lock().map_err(|_| "the AI is still working")?;
    let (send, mut answers) = mpsc::unbounded_channel();
    *app.ai_answers.lock().unwrap() = Some(send);
    let mut stop = app.ai_stop.subscribe();
    ai::run(request, &executable(), &folder, &mut stop, &events, &mut agent, &mut answers).await
}

#[tauri::command]
async fn ai_answer(app: State<'_, App>, answer: acp::Answer) -> Result<(), String> {
    if let Some(answers) = app.ai_answers.lock().unwrap().as_ref() {
        let _ = answers.send(answer);
    }
    Ok(())
}

#[tauri::command]
async fn ai_stop(app: State<'_, App>) -> Result<(), String> {
    app.ai_stop.send_modify(|count| *count += 1);
    Ok(())
}

#[tauri::command]
fn set_zoom(window: tauri::WebviewWindow, factor: f64) -> Result<(), String> {
    window.set_zoom(factor.clamp(0.5, 2.0)).map_err(|error| error.to_string())
}

/// 작업 폴더나 정해 둔 주소만 연다. 화면이 준 경로는 받지 않는다
#[tauri::command]
async fn show(app: State<'_, App>, what: String) -> Result<(), String> {
    let target = match what.as_str() {
        "folder" => app.folder().await.ok_or("no folder is open")?.into_os_string(),
        "releases" => concat!(env!("CARGO_PKG_REPOSITORY"), "/releases").into(),
        "licenses" => concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/THIRD_PARTY_LICENSES.txt").into(),
        _ => return Err("nothing to open".into()),
    };
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut command = std::process::Command::new(opener);
    // AppImage 가 넣은 라이브러리로는 시스템의 프로그램이 뜨지 않을 수 있다
    command.arg(target).env_remove("LD_LIBRARY_PATH");
    let mut child = command.spawn().map_err(|error| format!("cannot run {opener}: {error}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// AI 에게 보여 줄 규격서를 고른다. 취소하면 빈 목록이다.
#[tauri::command]
async fn choose_files(handle: AppHandle) -> Result<Vec<PathBuf>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    handle.dialog().file().pick_files(move |files| {
        let _ = send.send(files);
    });
    let files = receive.await.ok().flatten().unwrap_or_default();
    files
        .into_iter()
        .map(|file| file.into_path().map_err(|error| error.to_string()))
        .collect()
}

#[derive(Serialize)]
struct Dropped {
    name: String,
    /// Base64
    data: String,
}

/// 가져오기 창에 끌어다 놓은 표를 읽는다. 표가 아닌 파일은 열지 않는다
#[tauri::command]
async fn read_table(path: PathBuf) -> Result<Dropped, String> {
    const KINDS: [&str; 8] = ["xlsx", "xlsm", "xlsb", "xls", "ods", "csv", "tsv", "txt"];
    let kind = path
        .extension()
        .map(|kind| kind.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let file = tokio::fs::metadata(&path).await.map_err(|error| error.to_string())?;
    if !KINDS.contains(&kind.as_str()) || !file.is_file() {
        return Err("choose an Excel or CSV file".into());
    }
    if file.len() > fieldmock_engine::MAX_TABLE as u64 {
        return Err("the file is larger than 20 MB".into());
    }
    let bytes = tokio::fs::read(&path).await.map_err(|error| error.to_string())?;
    Ok(Dropped {
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        data: BASE64.encode(bytes),
    })
}

/// 내보낸 파일을 둘 곳을 묻고 저장한다. 취소하면 null 이다
#[tauri::command]
async fn save_file(handle: AppHandle, name: String, data: String) -> Result<Option<PathBuf>, String> {
    let bytes = BASE64.decode(data).map_err(|error| error.to_string())?;
    let kind = Path::new(&name)
        .extension()
        .map(|kind| kind.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (send, receive) = tokio::sync::oneshot::channel();
    let dialog = handle
        .dialog()
        .file()
        .set_file_name(&name)
        .add_filter(kind.to_uppercase(), &[kind.as_str()]);
    dialog.save_file(move |file| {
        let _ = send.send(file);
    });
    let Some(file) = receive.await.ok().flatten() else {
        return Ok(None);
    };
    let mut path = file.into_path().map_err(|error| error.to_string())?;
    if path.extension().is_none() {
        path.set_extension(&kind);
    }
    let saved = tokio::fs::write(&path, bytes).await;
    saved.map_err(|error| format!("cannot save {}: {error}", path.display()))?;
    Ok(Some(path))
}

/// 문서 폴더에 예시 작업 폴더를 만들어 열고 기기를 실행한다. 이미 있으면 그대로 연다.
#[tauri::command]
async fn open_sample(handle: AppHandle, app: State<'_, App>) -> Result<PathBuf, String> {
    // 리눅스는 XDG 설정이 없으면 문서 폴더를 모른다
    let paths = handle.path();
    let documents = paths
        .document_dir()
        .or_else(|_| paths.home_dir().map(|home| home.join("Documents")));
    let folder = documents.map_err(|error| error.to_string())?.join("FieldMock");
    let new = !folder.join("maps").exists();
    if new {
        sample::create(&folder)?;
    }
    let root = open(&app, &folder).await?;
    if new && let Some(session) = app.session.read().await.clone() {
        // 포트가 이미 쓰이고 있으면 기기 목록에 이유가 보인다
        let _ = session.call("start_all", Json::Object(Default::default())).await;
    }
    Ok(root)
}

async fn open(app: &App, folder: &Path) -> Result<PathBuf, String> {
    let next = Arc::new(Session::open(folder, Origin::App, true)?);
    let root = next.root().unwrap_or(folder).to_path_buf();
    let mut session = app.session.write().await;
    if session.as_ref().is_some_and(|current| current.root() == Some(&root)) {
        return Ok(root);
    }
    // 새 폴더가 열리는지 확인한 뒤에 지금 폴더를 닫는다
    next.call("snapshot", Json::Object(Default::default())).await?;
    if let Some(current) = session.replace(next) {
        current.close().await;
    }
    remember_app_workspace(&root)?;
    Ok(root)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(App::default())
        .invoke_handler(tauri::generate_handler![
            call,
            app_info,
            set_zoom,
            show,
            choose_workspace,
            choose_files,
            read_table,
            save_file,
            open_sample,
            chat_open,
            chat_commands,
            chat_send,
            chat_close,
            ai_clis,
            ai_cli_save,
            ai_cli_remove,
            ai_send,
            ai_answer,
            ai_stop
        ])
        .setup(|app| {
            if let Some(folder) = app_workspace() {
                let state = app.state::<App>();
                if let Err(error) = tauri::async_runtime::block_on(open(&state, &folder)) {
                    eprintln!("cannot reopen {}: {error}", folder.display());
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while starting FieldMock")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                let state = app.state::<App>();
                tauri::async_runtime::block_on(async {
                    state.ai_stop.send_modify(|count| *count += 1);
                    family::end_all();
                    if let Some(session) = state.session.write().await.take() {
                        session.close().await;
                    }
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_tables_are_read_for_the_import() {
        let folder = std::env::temp_dir().join(format!("fieldmock-table-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("folder.csv")).unwrap();
        std::fs::write(folder.join("map.CSV"), "Address,Name").unwrap();
        std::fs::write(folder.join("key.pem"), "secret").unwrap();
        let table = read_table(folder.join("map.CSV")).await.unwrap();
        assert_eq!((table.name.as_str(), table.data.as_str()), ("map.CSV", "QWRkcmVzcyxOYW1l"));
        for other in ["key.pem", "folder.csv", "missing.csv"] {
            assert!(read_table(folder.join(other)).await.is_err(), "{other}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
