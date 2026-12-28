use std::path::{Path, PathBuf};
use std::sync::Arc;

use fieldmock_engine::{Origin, Session, app_workspace, remember_app_workspace, sample};
use serde::Serialize;
use serde_json::Value as Json;
use tauri::{AppHandle, Manager, RunEvent, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::RwLock;

#[derive(Default)]
struct App {
    session: RwLock<Option<Arc<Session>>>,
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
    let workspace = app
        .session
        .read()
        .await
        .as_ref()
        .and_then(|session| session.root().map(Path::to_path_buf));
    Ok(Info {
        workspace,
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

/// 문서 폴더에 예시 작업 폴더를 만들어 열고 기기를 실행한다. 이미 있으면 그대로 연다.
#[tauri::command]
async fn open_sample(handle: AppHandle, app: State<'_, App>) -> Result<PathBuf, String> {
    let folder = handle.path().document_dir().map_err(|error| error.to_string())?.join("FieldMock");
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
        .invoke_handler(tauri::generate_handler![call, app_info, choose_workspace, open_sample])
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
                    if let Some(session) = state.session.write().await.take() {
                        session.close().await;
                    }
                });
            }
        });
}
