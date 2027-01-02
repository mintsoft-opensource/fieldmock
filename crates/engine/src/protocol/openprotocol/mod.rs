//! Atlas Copco Open Protocol (규격 2.16.0). 체결 컨트롤러 쪽이다.
//! 메시지는 `길이(4) MID(4) 리비전(3) ...` 20바이트 머리와 글자 데이터, 끝의 NUL 이다. 길이에 NUL 은 들어가지 않는다.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use fieldmock_core::{DataType, Point, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};

use crate::bank::{Bank, Fault, Slot};
use crate::fault::{Act, Kind as Trouble, Want};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, transport};
use crate::workspace::DeviceConfig;

pub mod client;
pub mod clock;

const HEADER: usize = 20;
const MAX_MESSAGE: usize = 9999;
/// 이만큼 조용한 접속은 끊긴 것으로 본다 (5.28.1)
const IDLE: Duration = Duration::from_secs(15);
/// TCP 에서는 다시 보내지 않고 이만큼 기다린 뒤 접속을 끊는다 (3.3.5)
const ACK: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);

/// 장애를 낼 때의 오류 번호. 20 은 다른 것에 막혀 할 수 없다는 뜻이다
const DEVICE_FAULT: u8 = 20;

const TIGHTENING_ID: &str = "0061.23";
const PARAMETER_SET: &str = "0061.06";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    /// 앞을 0 으로 채운 정수
    Digits,
    /// 100 을 곱해 소수점 아래를 버린 값
    Hundredths,
}

/// MID 0061 리비전 1 의 항목(표 98): 길이, 종류, 맵에 없을 때의 값
const RESULT: [(usize, Kind, &str); 23] = [
    (4, Kind::Digits, "0"),
    (2, Kind::Digits, "0"),
    (25, Kind::Text, ""),
    (25, Kind::Text, ""),
    (2, Kind::Digits, "0"),
    (3, Kind::Digits, "0"),
    (4, Kind::Digits, "0"),
    (4, Kind::Digits, "0"),
    (1, Kind::Digits, "1"),
    (1, Kind::Digits, "1"),
    (1, Kind::Digits, "1"),
    (6, Kind::Hundredths, "0"),
    (6, Kind::Hundredths, "0"),
    (6, Kind::Hundredths, "0"),
    (6, Kind::Hundredths, "0"),
    (5, Kind::Digits, "0"),
    (5, Kind::Digits, "0"),
    (5, Kind::Digits, "0"),
    (5, Kind::Digits, "0"),
    (19, Kind::Text, ""),
    (19, Kind::Text, ""),
    (1, Kind::Digits, "2"),
    (10, Kind::Digits, "0"),
];

pub struct OpenProtocol;

impl Protocol for OpenProtocol {
    fn meta(&self) -> Meta {
        Meta::new("open-protocol", "Atlas Copco Open Protocol", "open-protocol", Support::Partial)
            .tcp(4545, 4545)
            .field(Field::number("resultSec", "Tightening every (s)", 10.0, 0.0, 86400.0).help(
                "How often a new tightening result is sent. 0 sends none. Not used when the map has a point at 0061.23 (tightening id): then every change of that value is a new tightening",
            ))
            .address(
                "0061.<parameter id>, 01 to 23 as in the specification table of MID 0061 revision 1. Two digits",
                &["0061.15", "0061.19", "0061.09"],
            )
            .note("Communication start and stop (0001-0005; 0002 up to revision 3), keep alive (9999), last tightening result subscription and data (0060-0063, revision 1), parameter set selection (0018, written to 0061.06), time (0080-0082, UTC). No job, tool or alarm messages. The messages follow specification 2.16.0; checked by hand with node-open-protocol 1.1.1")
            .faults(&Trouble::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let at = point.at.trim();
        let id = parameter(at)
            .ok_or_else(|| format!("\"{at}\" is not a parameter of MID 0061; write 0061.01 to 0061.23, such as 0061.15 for the torque"))?;
        let text = RESULT[id - 1].1 == Kind::Text;
        if text != (point.data_type == DataType::String) {
            return Err(format!(
                "{at} holds {}",
                if text { "text; use the string type" } else { "a number, not text" }
            ));
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("Open Protocol cannot run on {}", ctx.endpoint()));
            };
            let clock = Arc::new(AtomicI64::new(0));
            let (results, _) = broadcast::channel(64);
            let tool = Arc::new(Tool {
                task: tokio::spawn(tighten(ctx.clone(), clock.clone(), results.clone())),
                clock,
                results,
            });
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone(), tool.clone())).await
        })
    }
}

fn parameter(at: &str) -> Option<usize> {
    let id = at
        .strip_prefix("0061.")
        .filter(|id| id.len() == 2 && id.bytes().all(|byte| byte.is_ascii_digit()))?;
    id.parse().ok().filter(|id| (1..=RESULT.len()).contains(id))
}

/// 접속들이 함께 보는 것. 서버가 닫히면 체결 태스크도 멈춘다.
struct Tool {
    task: JoinHandle<()>,
    /// MID 0082 로 맞춘 시각과 이 컴퓨터 시각의 차이(초)
    clock: Arc<AtomicI64>,
    results: broadcast::Sender<Arc<String>>,
}

impl Drop for Tool {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 새 체결이 생길 때마다 결과를 만들어 구독자에게 넘긴다.
async fn tighten(ctx: Context, clock: Arc<AtomicI64>, results: broadcast::Sender<Arc<String>>) {
    let started = clock::now(&clock);
    let mut last_id: Option<String> = None;
    let mut last = Instant::now();
    let mut count = 0u32;
    loop {
        sleep(POLL).await;
        let result = ctx.only(|device, bank| {
            let ready = match read(bank, TIGHTENING_ID).map(|value| value.to_string()) {
                Some(id) => {
                    let changed = last_id.as_ref().is_some_and(|last| *last != id);
                    last_id = Some(id);
                    changed
                }
                None => {
                    let every = device.number("resultSec").unwrap_or(10.0);
                    every > 0.0 && last.elapsed().as_secs_f64() >= every
                }
            };
            ready.then(|| {
                last = Instant::now();
                count = count.wrapping_add(1);
                result(device, bank, count, started, clock::now(&clock))
            })
        });
        if let Some(Some(result)) = result {
            let _ = results.send(Arc::new(result));
        }
    }
}

fn read(bank: &Bank, at: &str) -> Option<Value> {
    let point = bank.map.points.iter().find(|point| point.at.trim() == at)?;
    Some(bank.value(point))
}

/// 글자 항목은 한 글자가 한 바이트여야 자리가 밀리지 않는다.
fn text(value: &str, width: usize) -> String {
    let ascii: String = value
        .chars()
        .take(width)
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '?' })
        .collect();
    format!("{ascii:<width$}")
}

fn digits(value: f64, width: usize) -> String {
    let most = 10f64.powi(width as i32) - 1.0;
    // 7.39 × 100 이 738.99… 가 되어 한 자리 낮아지지 않게 한다
    let whole = (value + 1e-6).trunc().clamp(0.0, most);
    format!("{:0width$}", if whole.is_finite() { whole as u64 } else { 0 })
}

fn field(id: usize, value: Option<Value>, fallback: &str) -> String {
    let (width, kind, default) = RESULT[id - 1];
    let fallback = if fallback.is_empty() { default } else { fallback };
    let value = value.unwrap_or_else(|| Value::Text(fallback.into()));
    match kind {
        Kind::Text => text(&value.to_string(), width),
        Kind::Digits => digits(value.as_f64().unwrap_or(0.0), width),
        Kind::Hundredths => digits(value.as_f64().unwrap_or(0.0) * 100.0, width),
    }
}

/// MID 0061 리비전 1 의 데이터
fn result(device: &DeviceConfig, bank: &Bank, count: u32, started: i64, now: i64) -> String {
    (1..=RESULT.len())
        .map(|id| {
            let fallback = match id {
                3 => device.name.clone(),
                20 => clock::format(now),
                21 => clock::format(started),
                23 => count.to_string(),
                _ => String::new(),
            };
            format!("{id:02}{}", field(id, read(bank, &format!("0061.{id:02}")), &fallback))
        })
        .collect()
}

/// 리비전 1 의 응답은 규격 예문처럼 리비전 자리를 비워 둔다.
fn message(mid: u16, revision: u16, data: &str) -> Vec<u8> {
    let revision = if revision > 1 { format!("{revision:03}") } else { "   ".into() };
    let mut bytes = format!("{:04}{mid:04}{revision}         {data}", HEADER + data.len()).into_bytes();
    bytes.push(0);
    bytes
}

fn result_message(data: &str) -> Vec<u8> {
    let mut bytes = format!("{:04}00610010        {data}", HEADER + data.len()).into_bytes();
    bytes.push(0);
    bytes
}

fn accepted(mid: u16) -> Vec<u8> {
    message(5, 1, &format!("{mid:04}"))
}

fn refused(mid: u16, code: u8) -> Vec<u8> {
    message(4, 1, &format!("{mid:04}{code:02}"))
}

struct Request<'a> {
    mid: u16,
    revision: u16,
    no_ack: bool,
    data: &'a [u8],
}

/// `bytes` 는 NUL 을 뺀 메시지 하나다.
fn parse(bytes: &[u8]) -> Option<Request<'_>> {
    let number = |range: std::ops::Range<usize>| {
        let text = std::str::from_utf8(bytes.get(range)?).ok()?;
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse::<u16>().ok())
            .flatten()
    };
    let revision = match bytes.get(8..11)? {
        b"   " => 1,
        _ => number(8..11)?.max(1),
    };
    Some(Request {
        mid: number(4..8)?,
        revision,
        no_ack: bytes.get(11) == Some(&b'1'),
        data: bytes.get(HEADER..)?,
    })
}

/// 길이 자리 넷을 읽어 NUL 을 뺀 메시지 길이를 준다.
fn length(head: &[u8; 4]) -> Option<usize> {
    let text = std::str::from_utf8(head)
        .ok()
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))?;
    text.parse().ok().filter(|length| (HEADER..=MAX_MESSAGE).contains(length))
}

#[derive(Default)]
struct Session {
    communicating: bool,
    /// 결과 구독. 값은 확인(0062)을 기다리는지
    subscribed: Option<bool>,
    unacknowledged: Option<Instant>,
}

impl Session {
    /// 요청 하나에 답한다. 답이 없는 요청도 있다.
    fn handle(&mut self, request: &Request, whole: &[u8], bank: &mut Bank, name: &str, clock: &AtomicI64) -> Option<Vec<u8>> {
        let Request { mid, revision, .. } = *request;
        if !self.communicating && mid != 1 {
            return None;
        }
        // 확인과 유지 메시지는 리비전을 보지 않는다
        let supported = if mid == 1 { 3 } else { 1 };
        if matches!(mid, 1 | 3 | 18 | 60 | 63 | 80 | 82) && revision > supported {
            return Some(refused(mid, 97));
        }
        Some(match mid {
            1 if self.communicating => refused(1, 96),
            1 => {
                self.communicating = true;
                message(2, revision, &introduction(bank, name, revision))
            }
            3 => {
                *self = Session::default();
                accepted(3)
            }
            18 => match select(bank, request.data) {
                Ok(()) => accepted(18),
                Err(code) => refused(18, code),
            },
            60 if self.subscribed.is_some() => refused(60, 9),
            60 => {
                self.subscribed = Some(!request.no_ack);
                accepted(60)
            }
            // 새 규격의 클라이언트는 0062 대신 0005 로 확인할 수 있다 (5.2.5)
            5 | 62 => {
                self.unacknowledged = None;
                return None;
            }
            4 => {
                self.unacknowledged = None;
                return None;
            }
            63 if self.subscribed.is_none() => refused(63, 10),
            63 => {
                self.subscribed = None;
                self.unacknowledged = None;
                accepted(63)
            }
            80 => message(81, 1, &clock::format(clock::now(clock))),
            82 => match clock::parse(request.data) {
                Some(time) => {
                    clock.store(time.saturating_sub(clock::system()), Ordering::Relaxed);
                    accepted(82)
                }
                None => refused(82, 1),
            },
            9999 => [whole, &[0]].concat(),
            _ => refused(mid, 99),
        })
    }
}

fn introduction(bank: &Bank, name: &str, revision: u16) -> String {
    let first = |id: usize, fallback: &str| format!("{id:02}{}", field(id, read(bank, &format!("0061.{id:02}")), fallback));
    let mut data = [first(1, ""), first(2, ""), first(3, name)].concat();
    if revision >= 2 {
        data += "04ACT";
    }
    if revision >= 3 {
        let version = text(concat!("FieldMock ", env!("CARGO_PKG_VERSION")), 19);
        data += &format!("05{}06{version}07{version}", text("2.16.0", 19));
    }
    data
}

/// MID 0018. 세 자리 번호를 파라미터 세트 항목에 쓴다.
fn select(bank: &mut Bank, data: &[u8]) -> Result<(), u8> {
    let id = std::str::from_utf8(data)
        .ok()
        .filter(|id| id.len() == 3 && id.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or(1)?;
    let point = bank.map.points.iter().find(|point| point.at.trim() == PARAMETER_SET);
    let name = point.map(|point| point.name.clone()).ok_or(3)?;
    bank.set(&name, &Value::Int(id)).map_err(|fault| match fault {
        Fault::ReadOnly => 3,
        Fault::Unmapped | Fault::Invalid => 2,
    })
}

fn describe(bytes: &[u8]) -> String {
    let text: String = bytes
        .iter()
        .take(120)
        .take_while(|byte| **byte != 0)
        .map(|byte| {
            if byte.is_ascii_graphic() || *byte == b' ' {
                *byte as char
            } else {
                '?'
            }
        })
        .collect();
    let mid = text.get(4..8).unwrap_or("?");
    format!("MID {mid} {}", text.get(HEADER..).unwrap_or_default().trim_end())
        .trim_end()
        .into()
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context, tool: Arc<Tool>) -> std::io::Result<()> {
    let mut results = tool.results.subscribe();
    let mut session = Session::default();
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    let mut active = Instant::now();
    let log = |request: &[u8], response: Option<&[u8]>, summary: String, problem, act: Act| {
        ctx.log(Record {
            act,
            // 통신 시작, 체결 결과와 그 확인, 접속 유지, 끊었다는 기록이다
            unasked: request
                .get(4..8)
                .is_none_or(|mid| [b"0001", b"0005", b"0061", b"0062", b"9999"].iter().any(|known| *known == mid)),
            peer: peer.to_string(),
            device: ctx.only(|device, _| device.id.clone()),
            request,
            response,
            summary,
            problem,
            ..Record::default()
        });
    };
    loop {
        let waiting = session.unacknowledged;
        tokio::select! {
            count = stream.read(&mut chunk) => {
                let count = count?;
                if count == 0 {
                    return Ok(());
                }
                buffer.extend_from_slice(&chunk[..count]);
            }
            result = results.recv(), if waiting.is_none() => {
                // 구독하기 전의 체결과 너무 밀린 체결은 버린다
                if let (Ok(data), Some(acknowledged)) = (result, session.subscribed)
                    && !ctx.holds_back().mutes()
                {
                    let bytes = result_message(&data);
                    stream.write_all(&bytes).await?;
                    active = Instant::now();
                    session.unacknowledged = acknowledged.then_some(active);
                    log(&bytes, None, describe(&bytes), None, Act::Pass);
                }
                continue;
            }
            _ = sleep_until(waiting.unwrap_or(active) + ACK), if waiting.is_some() => {
                log(&[], None, "closed: the tightening result was not acknowledged for 10 s".into(), None, Act::Pass);
                return Ok(());
            }
            _ = sleep_until(active + IDLE) => {
                log(&[], None, "closed: no message for 15 s".into(), None, Act::Pass);
                return Ok(());
            }
        }
        while let Some(head) = buffer.first_chunk::<4>() {
            let Some(length) = length(head) else {
                log(
                    &buffer,
                    None,
                    "the message does not start with a length of 0020 to 9999".into(),
                    Some("malformed"),
                    Act::Pass,
                );
                return Ok(());
            };
            if buffer.len() <= length {
                break;
            }
            let whole: Vec<u8> = buffer.drain(..=length).collect();
            let (bytes, end) = whole.split_at(length);
            let Some(request) = parse(bytes).filter(|_| end == [0]) else {
                let reason = if end == [0] {
                    "the header is not made of digits"
                } else {
                    "no NUL after the length the header gives"
                };
                log(&whole, None, reason.into(), Some("malformed"), Act::Pass);
                return Ok(());
            };
            active = Instant::now();
            let want = match request.mid {
                18 => Some(Want::Write),
                60 | 63 if session.communicating => Some(Want::Read),
                _ => None,
            };
            let act = ctx.act(|_| true, want);
            if act.rejects() {
                let reply = refused(request.mid, DEVICE_FAULT);
                log(&whole, Some(&reply), describe(bytes), None, act);
                act.send(&mut stream, &reply).await?;
                // 늦게 답하는 동안은 조용한 시간이 아니다
                active = Instant::now();
                continue;
            }
            let reply = ctx
                .only(|device, bank| session.handle(&request, bytes, bank, &device.name, &tool.clock))
                .flatten();
            log(&whole, reply.as_deref(), describe(bytes), None, act);
            if let Some(reply) = reply {
                act.send(&mut stream, &reply).await?;
                active = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::{Value as Json, json};

    use super::*;

    fn bank(points: Json) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "open-protocol", "points": points})).unwrap()
        else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn fixed(id: usize, kind: &str, value: Json) -> Json {
        let mut point =
            json!({"name": format!("p{id}"), "at": format!("0061.{id:02}"), "type": kind, "source": {"kind": "fixed", "value": value}});
        if kind == "string" {
            point["length"] = json!(25);
        }
        point
    }

    /// 규격 5.8.2 의 예문이 쓰는 값
    fn example() -> Bank {
        let ints = [(1, 1), (2, 1), (5, 0), (6, 3), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1)];
        let angles = [(16, 0), (17, 9999), (18, 0), (19, 0), (22, 1), (23, 345_675)];
        let mut points: Vec<Json> = ints
            .iter()
            .chain(&angles)
            .map(|(id, value)| fixed(*id, "uint32", json!(value)))
            .collect();
        points.push(fixed(3, "string", json!("airbag7")));
        points.push(fixed(4, "string", json!("KPOL3456JKLO897")));
        for (id, value) in [(12, 8.4), (13, 14.0), (14, 12.0), (15, 7.39)] {
            points.push(fixed(id, "float32", json!(value)));
        }
        points.push(fixed(20, "string", json!("2001-06-02:09:54:09")));
        points.push(fixed(21, "string", json!("2001-05-29:12:34:33")));
        bank(json!(points))
    }

    fn device() -> DeviceConfig {
        serde_json::from_value(json!({"id": "d", "name": "Airbag1", "map": "m", "protocol": "open-protocol"})).unwrap()
    }

    fn ask(session: &mut Session, bank: &mut Bank, text: &str) -> Option<String> {
        let request = parse(text.as_bytes()).unwrap();
        let reply = session.handle(&request, text.as_bytes(), bank, "Airbag1", &AtomicI64::new(0))?;
        Some(String::from_utf8(reply).unwrap())
    }

    #[test]
    fn a_result_has_every_field_of_table_98_at_its_byte() {
        // 5.8.2 의 예문. 체결 번호만 예문의 "345675    " 대신 표 98 이 말하는 열 자리 숫자다
        let expected = [
            "0231",
            "0061",
            "001",
            "0",
            "        ",
            "010001",
            "0201",
            "03airbag7                  ",
            "04KPOL3456JKLO897          ",
            "0500",
            "06003",
            "070000",
            "080000",
            "090",
            "100",
            "111",
            "12000840",
            "13001400",
            "14001200",
            "15000739",
            "1600000",
            "1709999",
            "1800000",
            "1900000",
            "202001-06-02:09:54:09",
            "212001-05-29:12:34:33",
            "221",
            "230000345675",
            "\0",
        ]
        .concat();
        let message = result_message(&result(&device(), &example(), 1, 0, 0));
        assert_eq!(String::from_utf8(message.clone()).unwrap(), expected);
        assert_eq!(message.len(), 232);
    }

    #[test]
    fn answers_match_the_examples_of_the_specification() {
        let mut bank = bank(json!([fixed(1, "uint16", json!(1)), fixed(2, "uint16", json!(1))]));
        let mut session = Session::default();
        assert_eq!(
            ask(&mut session, &mut bank, "00200080            "),
            None,
            "nothing is answered before MID 0001"
        );
        // 5.2.2
        assert_eq!(
            ask(&mut session, &mut bank, "00200001            ").unwrap(),
            "00570002            010001020103Airbag1                  \0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200001            ").unwrap(),
            "00260004            000196\0"
        );
        // 5.2.4 와 같은 모양. 이 맵에는 파라미터 세트 항목이 없어 03 이다
        assert_eq!(
            ask(&mut session, &mut bank, "00230018            002").unwrap(),
            "00260004            001803\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200063            ").unwrap(),
            "00260004            006310\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200060002         ").unwrap(),
            "00260004            006097\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200060001         ").unwrap(),
            "00240005            0060\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200060001         ").unwrap(),
            "00260004            006009\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200070            ").unwrap(),
            "00260004            007099\0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00209999            ").unwrap(),
            "00209999            \0"
        );
        assert_eq!(
            ask(&mut session, &mut bank, "00200003            ").unwrap(),
            "00240005            0003\0"
        );
        assert_eq!(ask(&mut session, &mut bank, "00209999            "), None);
    }

    #[test]
    fn communication_start_revision_3_adds_its_fields_at_their_bytes() {
        // 5.2.1 의 예문. 표 12–14 의 자리(1부터)로 본다
        let reply = ask(&mut Session::default(), &mut example(), "00200001003         ").unwrap();
        assert_eq!((reply.len(), &reply[..11]), (126, "01250002003"));
        assert_eq!(
            (&reply[57..62], &reply[62..64], &reply[83..85], &reply[104..106]),
            ("04ACT", "05", "06", "07")
        );
    }

    #[test]
    fn selecting_a_parameter_set_writes_its_point() {
        let mut bank = example();
        assert_eq!(select(&mut bank, b"012"), Ok(()));
        assert_eq!(bank.get("p6"), Some(Value::Int(12)));
        assert_eq!(select(&mut bank, b"1x2"), Err(1));
        assert_eq!(select(&mut bank, b""), Err(1));
        let mut locked = fixed(6, "uint16", json!(1));
        locked["access"] = json!("r");
        assert_eq!(select(&mut self::bank(json!([locked])), b"002"), Err(3));
    }

    #[test]
    fn values_that_do_not_fit_keep_the_field_width() {
        assert_eq!(digits(-5.0, 4), "0000");
        assert_eq!(digits(1e12, 5), "99999");
        assert_eq!(digits(f64::NAN, 3), "000");
        assert_eq!(text("토크 7", 5), "?? 7 ");
    }

    #[test]
    fn addresses_name_a_parameter_of_mid_0061() {
        let at = |at: &str, kind| OpenProtocol.locate(&Point::tag("p", at, kind));
        assert_eq!(at("0061.15", DataType::Float32), Ok(None));
        assert!(at("0061.03", DataType::Uint16).unwrap_err().contains("string"));
        assert!(at("0061.15", DataType::String).unwrap_err().contains("a number"));
        for bad in ["0061.24", "0061.00", "0061.1", "0061.+1", "0065.01", "torque"] {
            assert!(at(bad, DataType::Uint16).is_err(), "{bad}");
        }
    }
}
