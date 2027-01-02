//! `scripts/help.py` 가 도움말 화면을 찍을 때 “명령 보내기”를 앱 없이 부르는 다리
#[path = "../src/chat.rs"]
mod chat;

use serde_json::{Value, json};
use std::io::{BufRead, Write};

#[tokio::main]
async fn main() {
    let folder = std::path::PathBuf::from(std::env::args().nth(1).expect("a folder"));
    let chats = chat::Chats::default();
    for line in std::io::stdin().lock().lines() {
        let call: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let args = &call["args"];
        let id = args["id"].as_u64().unwrap_or(0) as u32;
        let result = match call["command"].as_str().unwrap() {
            "chat_open" => chats
                .open(&folder, args["device"].as_str().unwrap(), args["port"].as_str())
                .await
                .map(|r| json!(r)),
            "chat_commands" => chats.commands(&folder, id).await.map(|r| json!(r)),
            "chat_send" => chats
                .send(&folder, id, args["point"].as_str().unwrap(), args["value"].as_str())
                .await
                .map(|r| json!(r)),
            _ => {
                chats.close(id);
                Ok(Value::Null)
            }
        };
        let out = match result {
            Ok(ok) => json!({ "ok": ok }),
            Err(err) => json!({ "err": err }),
        };
        println!("{out}");
        std::io::stdout().flush().unwrap();
    }
}
