#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // 앱 실행 파일이 CLI 를 겸한다. MCP 클라이언트는 이 파일을 `mcp` 인자로 실행한다.
    if std::env::args().nth(1).is_some_and(|argument| fieldmock_cli::is_command(&argument)) {
        return fieldmock_cli::run(std::env::args_os());
    }
    fieldmock_app_lib::run();
    std::process::ExitCode::SUCCESS
}
