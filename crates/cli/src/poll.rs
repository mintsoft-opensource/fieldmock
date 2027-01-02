use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

use fieldmock_engine::client::Failure;
use fieldmock_engine::poll::{Poll, answered, function, type_name};
use serde_json::Value as Json;
use tokio::io::{AsyncBufReadExt, BufReader};

/// 앱이 쓰는 언어로 된 안내. 모르는 언어나 빠진 문구는 영어로 보인다.
pub struct Words {
    all: Json,
    language: String,
}

impl Words {
    fn new(language: &str) -> Self {
        Words {
            all: serde_json::from_str(include_str!("poll.json")).expect("poll.json is valid"),
            language: language.into(),
        }
    }

    fn get(&self, key: &str) -> &str {
        [self.language.as_str(), "en"]
            .iter()
            .find_map(|language| self.all[*language][key].as_str())
            .unwrap_or_default()
    }
}

pub async fn run(folder: &Path, device: &str, every: Option<f64>, serial: Option<&str>, language: &str) -> Result<bool, String> {
    let words = &Words::new(language);
    let mut poll = Poll::open(folder, device, serial)?;
    let count = poll.points().len();
    if count == 0 {
        return Err("the map has no points".into());
    }
    let every = every.map(wait).transpose()?;
    let unit = if poll.is_modbus() {
        format!("  unit {}", poll.device.unit_id)
    } else {
        String::new()
    };
    println!("{}  {}  {}{unit}\n", poll.device.name, poll.device.protocol, poll.place());
    if let Some(every) = every {
        // 한 번 기다리기 시작하면 기본 동작이 사라지므로, 읽는 동안에 누른 것도 들어야 한다
        let quit = tokio::signal::ctrl_c();
        tokio::pin!(quit);
        loop {
            let turn = async {
                sweep(&mut poll, words).await;
                println!();
                tokio::time::sleep(every).await;
            };
            tokio::select! {
                () = turn => {}
                _ = &mut quit => break,
            }
        }
        poll.client.close().await;
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        let all = sweep(&mut poll, words).await;
        poll.client.close().await;
        return Ok(all);
    }

    let mut from = None;
    if let Err(failure) = poll.client.connect().await {
        println!("! {}", reason(failure, words));
    }
    connected(&poll, &mut from, words);
    menu(&poll, words);
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    loop {
        prompt("> ");
        let Some(line) = input.next_line().await.map_err(|error| error.to_string())? else {
            poll.client.close().await;
            return Ok(true);
        };
        let line = line.trim();
        if line == "q" {
            poll.client.close().await;
            return Ok(true);
        }
        // 앱에서 맵을 고쳐 저장하면 보낼 수 있는 명령도 바뀐다
        if let Err(error) = poll.reload(folder) {
            println!("! {error}");
            continue;
        }
        if ["", "l", "?", "h"].contains(&line) {
            menu(&poll, words);
            continue;
        }
        if let Some(rest) = line.strip_prefix("write ") {
            let Some((index, value)) = target(&poll, rest.trim()) else {
                println!("! {}: {}", words.get("missing"), rest.trim());
                continue;
            };
            let point = &poll.points()[index];
            let kind = type_name(point.data_type);
            if !poll.writable(point) {
                println!("! {}: {}", words.get("readonly"), point.name);
            } else if value.is_empty() {
                println!("! {}: write {} <{kind}>", words.get("needs"), point.name);
            } else {
                match poll.encode(index, value) {
                    Ok(raw) => send(&mut poll, index, Some(raw), &mut from, words).await,
                    Err(_) => println!("! {}: {value} ({kind})", words.get("invalid")),
                }
            }
            continue;
        }
        let wanted = line.strip_prefix("read ").map_or(line, str::trim);
        let Some(index) = poll.find(wanted) else {
            println!("! {}: {wanted}", words.get("missing"));
            continue;
        };
        if !poll.readable(&poll.points()[index]) {
            println!("! {}: {}", words.get("writeonly"), poll.points()[index].name);
            continue;
        }
        send(&mut poll, index, None, &mut from, words).await;
    }
}

/// 이름에 빈칸이 있을 수 있어, 항목을 찾을 수 있는 가장 긴 앞부분을 이름으로 본다
fn target<'a>(poll: &Poll, text: &'a str) -> Option<(usize, &'a str)> {
    let ends = text.char_indices().filter(|(_, letter)| letter.is_whitespace()).map(|(at, _)| at);
    let mut ends: Vec<usize> = ends.chain([text.len()]).collect();
    ends.reverse();
    ends.into_iter()
        .find_map(|end| Some((poll.find(text[..end].trim())?, text[end..].trim())))
}

fn wait(seconds: f64) -> Result<Duration, String> {
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|wait| *wait >= Duration::from_millis(100))
        .ok_or_else(|| "--every must be at least 0.1 seconds".into())
}

fn prompt(text: &str) {
    use std::io::Write;
    print!("{text}");
    let _ = std::io::stdout().flush();
}

fn width(poll: &Poll) -> usize {
    poll.points().iter().map(|point| point.name.chars().count()).max().unwrap_or(0)
}

fn places(poll: &Poll) -> usize {
    poll.points()
        .iter()
        .map(|point| poll.address(point).len())
        .max()
        .unwrap_or(0)
        .max(6)
}

/// 서버의 맵에 있는 항목마다 명령이 하나씩 있다
fn menu(poll: &Poll, words: &Words) {
    println!("\n{}", words.get("commands"));
    let (width, places) = (width(poll), places(poll));
    for (index, point) in poll.points().iter().enumerate() {
        let verb = if poll.readable(point) { "read" } else { "write" };
        println!(
            "{:>4}  {verb} {:<width$}  {:<places$}  {}",
            index + 1,
            point.name,
            poll.address(point),
            point.description
        );
        if poll.writable(point) && poll.readable(point) {
            println!("      write {} <{}>", point.name, type_name(point.data_type));
        }
    }
    println!();
    for (input, key) in [(words.get("pick"), "one"), ("l", "list"), ("q", "quit")] {
        println!("  {input}: {}", words.get(key));
    }
    println!();
}

/// 새로 접속했을 때만 양쪽 소켓의 주소를 보인다
fn connected(poll: &Poll, from: &mut Option<String>, words: &Words) {
    let local = poll.client.local().map(String::from);
    if let Some(address) = local.as_ref().filter(|_| local != *from) {
        println!("{}  {address} -> {}", words.get("connected"), poll.place());
    }
    *from = local;
}

/// 명령 하나를 보내고 오간 바이트와 값을 보인다
async fn send(poll: &mut Poll, index: usize, raw: Option<Vec<u16>>, from: &mut Option<String>, words: &Words) {
    let done = if raw.is_some() { words.get("written") } else { "" };
    let result = match raw {
        Some(raw) => poll.write(index, raw).await,
        None => poll.read(index).await,
    };
    connected(poll, from, words);
    let frames = poll
        .frames
        .iter()
        .flat_map(|(sent, received)| [("sent", sent), ("received", received)]);
    for (key, bytes) in frames {
        if !bytes.is_empty() {
            let bytes: Vec<String> = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
            println!("  {}  {}", words.get(key), bytes.join(" "));
        }
    }
    let point = &poll.points()[index];
    match result {
        Ok(reading) => {
            let value = [&reading.value.to_string(), point.unit.as_str(), done].map(str::trim).join(" ");
            println!(
                "  {} = {}  ({:.1} ms)\n",
                point.name,
                value.trim_end(),
                reading.took.as_secs_f64() * 1000.0
            );
        }
        Err(failure) => println!("  ! {}\n", reason(failure, words)),
    }
}

fn reason(failure: Failure, words: &Words) -> String {
    match failure {
        Failure::Exception(code @ 256..) => format!("{} {code:04X}", words.get("exception")),
        Failure::Exception(code) => format!("{} {code:02}", words.get("exception")),
        Failure::Status(code) => format!("{} {code}", words.get("exception")),
        Failure::Timeout => words.get("timeout").into(),
        Failure::Unmapped => words.get("unmapped").into(),
        Failure::WrongType => words.get("wrongType").into(),
        Failure::Io(error) if answered(&error) => error.to_string(),
        Failure::Io(error) => format!("{} ({error})", words.get("refused")),
    }
}

async fn sweep(poll: &mut Poll, words: &Words) -> bool {
    let mut passed = true;
    for index in 0..poll.points().len() {
        if !poll.readable(&poll.points()[index]) {
            continue;
        }
        passed &= show(poll, index, words).await;
    }
    passed
}

/// 보낸 요청과 받은 값을 한 줄로 보인다
async fn show(poll: &mut Poll, index: usize, words: &Words) -> bool {
    let result = poll.read(index).await;
    let (width, places) = (width(poll), places(poll));
    let point = &poll.points()[index];
    let request = if poll.is_modbus() {
        format!("FC{:02} @{} x{}", function(point.area), point.address, point.span())
    } else {
        type_name(point.data_type).to_string()
    };
    let head = format!("{:<places$} {:<width$}  {request:<14}", poll.address(point), point.name);
    match result {
        Ok(reading) => {
            let raw: Vec<String> = if point.area.is_bit() {
                reading.raw.iter().map(u16::to_string).collect()
            } else {
                reading.raw.iter().map(|word| format!("{word:04X}")).collect()
            };
            println!(
                "{head} {:<20} {} {}  ({:.1} ms)",
                raw.join(" "),
                reading.value,
                point.unit,
                reading.took.as_secs_f64() * 1000.0
            );
            true
        }
        Err(failure) => {
            println!("{head} ! {}", reason(failure, words));
            false
        }
    }
}
