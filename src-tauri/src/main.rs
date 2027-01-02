#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // 앱 실행 파일이 CLI 를 겸한다. MCP 클라이언트는 이 파일을 `mcp` 인자로 실행한다.
    if std::env::args().nth(1).is_some_and(|argument| fieldmock_cli::is_command(&argument)) {
        #[cfg(windows)]
        let console = std::env::args().nth(1).is_some_and(|argument| argument == "poll") && open_console();
        let code = fieldmock_cli::run(std::env::args_os());
        #[cfg(windows)]
        if console && code != std::process::ExitCode::SUCCESS {
            // 창이 바로 닫히면 오류를 읽을 수 없다
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        return code;
    }
    fieldmock_app_lib::run();
    std::process::ExitCode::SUCCESS
}

/// 배포용 실행 파일은 콘솔이 없는 프로그램이다. 터미널에서 불렀으면 그 콘솔에 붙고, 아니면 새로 만든다.
/// 새로 만들었을 때만 true 다.
#[cfg(windows)]
fn open_console() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn AllocConsole() -> i32;
    }
    const PARENT: u32 = u32::MAX;
    unsafe { AttachConsole(PARENT) == 0 && AllocConsole() != 0 }
}
