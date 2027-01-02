//! Q/GDW 376.1-2009 (뒤의 Q/GDW 1376.1) 수집 단말

use std::io::{Error, ErrorKind, Result as Io};
use std::time::Duration;

use fieldmock_core::Point;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep};

use super::dlt698::clock::{self, Moment};
use super::dlt698::stream::{Piece, Splitter};
use super::transport::{self, Stream};
use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, endpoint_of};
use crate::bank::{Bank, Slot};
use crate::fault::{Act, Kind, Want};
use crate::workspace::DeviceConfig;

pub mod client;
mod data;
mod frame;

use frame::{Address, Frame, unit, units};

/// 답이 없는 로그인을 다시 보내는 간격과, 접속을 버리기까지 참는 횟수
const RETRY: Duration = Duration::from_secs(10);
const MISSES: u8 = 3;

const LOGIN: u8 = 1;
const HEARTBEAT: u8 = 3;

pub struct Gdw1376;

impl Protocol for Gdw1376 {
    fn meta(&self) -> Meta {
        Meta::new("gdw1376", "Q/GDW 1376.1", "gdw1376", Support::Partial)
            .client("127.0.0.1:5376")
            .tcp(0, 5376)
            .field(Field::select("transport", "Mode", &["client", "tcp"]).help("client connects to the master station, logs in and sends heartbeats; tcp waits for the master"))
            .field(Field::text("area", "Area code", "1100").help("4 BCD digits"))
            .field(Field::number("terminal", "Terminal address", 1.0, 1.0, 65535.0))
            .field(Field::number("tariffs", "Tariffs", 4.0, 1.0, 12.0).help("Number of tariff values after each energy total"))
            .field(Field::number("heartbeatSec", "Heartbeat (s)", 60.0, 5.0, 3600.0))
            .field(clock::field())
            .address(
                "0C.F<n>.P<measuring point>[.<value number from 0>]; F25 power, F33/F34 energy, F129-F136 energy by tariff",
                &["0C.F25.P1.0", "0C.F129.P1.0", "0C.F33.P2.5"],
            )
            .note("Login and heartbeat (AFN 02), confirm and deny (00), class 1 real-time data (0C) for F2, F25, F33, F34 and F129-F136. Read only: no parameter set, control, class 2 history or relay. Not checked against an independent client")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        data::key(point).map(|_| None)
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        address(device)?;
        endpoint_of(&self.meta(), device)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            if let Endpoint::Client(target) = ctx.endpoint().clone() {
                return Ok(Running::new(tokio::spawn(dial(ctx, target))));
            }
            let serving = ctx.clone();
            transport::serve_stream(&ctx, move |mut stream, peer| {
                let ctx = serving.clone();
                async move { serve(&mut *stream, &peer, &ctx, None).await }
            })
            .await
        })
    }
}

fn address(device: &DeviceConfig) -> Result<Address, String> {
    let area = device.text("area").unwrap_or("1100");
    let code = u16::from_str_radix(area, 16)
        .ok()
        .filter(|_| area.len() == 4 && area.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or("the area code must be 4 digits")?
        .to_le_bytes();
    let terminal = device.number("terminal").unwrap_or(1.0);
    if !(1.0..=65535.0).contains(&terminal) || terminal.fract() != 0.0 {
        return Err("the terminal address must be 1-65535".into());
    }
    let terminal = (terminal as u16).to_le_bytes();
    Ok([code[0], code[1], terminal[0], terminal[1]])
}

async fn dial(ctx: Context, target: String) {
    loop {
        if let Ok(mut stream) = TcpStream::connect(&target).await {
            let _ = stream.set_nodelay(true);
            let link = Link {
                logged_in: false,
                due: Instant::now(),
                missed: 0,
                count: 1,
            };
            let _ = serve(&mut stream, &target, &ctx, Some(link)).await;
        }
        sleep(Duration::from_secs(1)).await;
    }
}

struct Link {
    logged_in: bool,
    due: Instant,
    missed: u8,
    /// 시작 프레임 순번 PFC
    count: u8,
}

async fn serve(stream: &mut dyn Stream, peer: &str, ctx: &Context, mut link: Option<Link>) -> Io<()> {
    let mut splitter = Splitter::new(frame::look);
    loop {
        if let Some(link) = link.as_mut().filter(|link| link.due <= Instant::now()) {
            keep_alive(stream, peer, ctx, link).await?;
        }
        let due = link.as_ref().map(|link| link.due);
        let piece = tokio::select! {
            piece = splitter.next(stream) => piece?,
            () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => continue,
        };
        let reply = match piece {
            Piece::Frame(bytes) => answer(&bytes, peer, ctx, link.as_mut()),
            Piece::Junk(bytes) => {
                ctx.log(malformed(peer, &bytes));
                None
            }
        };
        if let Some((reply, act)) = reply {
            act.send(stream, &reply).await?;
        }
    }
}

fn malformed<'a>(peer: &str, request: &'a [u8]) -> Record<'a> {
    Record {
        peer: peer.into(),
        request,
        problem: Some("malformed"),
        ..Record::default()
    }
}

/// 로그인 전에는 로그인을, 뒤에는 주기마다 심박을 보낸다.
async fn keep_alive(stream: &mut dyn Stream, peer: &str, ctx: &Context, link: &mut Link) -> Io<()> {
    if link.missed >= MISSES {
        return Err(Error::from(ErrorKind::TimedOut));
    }
    let setup = ctx.only(|device, _| (device.id.clone(), address(device).ok(), device.number("heartbeatSec")));
    let Some((id, Some(address), period)) = setup else {
        return Err(Error::from(ErrorKind::NotFound));
    };
    let period = Duration::from_secs_f64(period.unwrap_or(60.0).clamp(5.0, 3600.0));
    let (kind, name) = if link.logged_in {
        (HEARTBEAT, "heartbeat")
    } else {
        (LOGIN, "login")
    };
    let bytes = Frame::link(address, link.count, kind).build();
    link.count = link.count.wrapping_add(1);
    link.missed += 1;
    link.due = Instant::now() + if link.logged_in { period } else { RETRY.min(period) };
    stream.write_all(&bytes).await?;
    ctx.log(Record {
        peer: peer.into(),
        device: Some(id),
        request: &bytes,
        unasked: true,
        summary: format!("AFN 02 F{kind} {name}"),
        ..Record::default()
    });
    Ok(())
}

/// 로그인·심박의 확인인지. F1 은 전부 확인, F3 은 단위마다 결과(0 = 옳음)를 붙인 확인이다 (5.1.3).
fn is_confirmed(frame: &Frame) -> bool {
    match frame.data[..] {
        [0, 0, 1, 0] => true,
        [0, 0, 4, 0, 2, ref results @ ..] => !results.is_empty() && results.chunks(5).all(|unit| unit.get(4) == Some(&0)),
        _ => false,
    }
}

fn answer(bytes: &[u8], peer: &str, ctx: &Context, link: Option<&mut Link>) -> Option<(Vec<u8>, Act)> {
    let Some(frame) = Frame::parse(bytes) else {
        ctx.log(malformed(peer, bytes));
        return None;
    };
    if !frame.is_down() {
        return None;
    }
    let done = ctx.ask(
        |device| address(device).is_ok_and(|address| frame.is_for(address)),
        (frame.is_request() && frame.afn == 0x0c).then_some(Want::Read),
        |device, bank| {
            let tariffs = device.number("tariffs").unwrap_or(4.0).clamp(1.0, 12.0) as u8;
            let reply = frame.is_request().then(|| handle(bank, &frame, tariffs, clock::now(device)));
            (device.id.clone(), reply)
        },
    );
    let act = done.as_ref().map(|(_, act)| *act).unwrap_or_default();
    let done = done.map(|(done, _)| done);
    let mut summary = format!("AFN {:02X}", frame.afn);
    if let Some(mark) = frame.data.first_chunk::<4>() {
        for (pn, kind) in units(*mark).into_iter().take(8) {
            summary.push_str(&format!(" F{kind}.P{pn}"));
        }
    }
    let mut denied = None;
    let reply = done.as_ref().and_then(|(_, reply)| reply.as_ref()).map(|reply| {
        denied = (reply.afn == 0).then_some(2);
        reply.build()
    });
    // 로그인과 심박에 대한 답
    let confirmation = done.is_some() && !frame.is_request() && frame.afn == 0;
    if confirmation {
        let confirmed = is_confirmed(&frame);
        summary.push_str(if confirmed { " confirmed" } else { " denied" });
        denied = (!confirmed).then_some(2);
        if let Some(link) = link.filter(|_| confirmed) {
            if !link.logged_in {
                // 심박은 로그인이 받아들여진 뒤 한 주기부터 센다
                let period = ctx.only(|device, _| device.number("heartbeatSec")).flatten().unwrap_or(60.0);
                link.due = Instant::now() + Duration::from_secs_f64(period.clamp(5.0, 3600.0));
            }
            link.logged_in = true;
            link.missed = 0;
        }
    }
    ctx.log(Record {
        unasked: confirmation,
        peer: peer.into(),
        unit: 0,
        problem: done.is_none().then_some("unknownUnit"),
        device: done.map(|(id, _)| id),
        request: bytes,
        response: reply.as_deref(),
        summary,
        exception: denied,
        act,
    });
    reply.map(|reply| (reply, act))
}

/// 요청 하나의 답. 줄 수 없는 것은 전부 부인(AFN 00 F2)으로 답한다.
fn handle(bank: &Bank, request: &Frame, tariffs: u8, now: Moment) -> Frame {
    let found = if request.afn == 0x0c && request.is_whole() {
        class_one(bank, &request.data, tariffs, now)
    } else {
        None
    };
    match found {
        Some(data) => request.reply(frame::USER_DATA, 0x0c, data),
        None => {
            let function = match (request.function(), request.afn) {
                (10 | 11, 0x0c) => frame::NO_DATA,
                (10 | 11, _) => frame::USER_DATA,
                _ => frame::ACCEPTED,
            };
            request.reply(function, 0, unit(0, 2).to_vec())
        }
    }
}

/// 가진 단위만 모은다. 하나도 없거나, 요청이 잘못됐거나, 한 프레임에 담을 수 없으면 `None`.
fn class_one(bank: &Bank, marks: &[u8], tariffs: u8, now: Moment) -> Option<Vec<u8>> {
    let (marks, rest) = marks.as_chunks::<4>();
    // 측정점 2040개를 한 번에 묻는 요청(255개)까지는 받는다. 엔진을 잠근 채 도는 일이라 상한이 있어야 한다
    if !rest.is_empty() || marks.len() > 256 {
        return None;
    }
    let index = data::index(bank);
    let mut out = Vec::new();
    for (pn, kind) in marks.iter().flat_map(|mark| units(*mark)) {
        if let Some(data) = data::read(bank, &index, (pn, kind), tariffs, now) {
            out.extend(unit(pn, kind));
            out.extend(data);
        }
        if out.len() > frame::MAX_BODY - 14 {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::json;

    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    fn bank() -> Bank {
        let fixed = |name: String, at: String, value: f64| json!({"name": name, "at": at, "type": "float64", "source": {"kind": "fixed", "value": value}});
        let mut points = Vec::new();
        // F33 의 예: 정방향 유효 8000, 무효 4000, 1·4상한 2000 과 요율마다의 값
        for (block, total, each) in [(0, 8000.0, 2000.0), (1, 4000.0, 1000.0), (2, 2000.0, 500.0), (3, 2000.0, 500.0)] {
            for tariff in 0..5 {
                let number = block * 5 + tariff;
                let value = if tariff == 0 { total } else { each };
                points.push(fixed(format!("e{number}"), format!("0C.F33.P2.{number}"), value));
            }
        }
        for (field, value) in [(0, 0.0), (1, 0.0), (8, 100.0), (9, 100.0), (12, 242.7), (15, 0.0)] {
            points.push(fixed(format!("p{field}"), format!("0C.F25.P1.{field}"), value));
        }
        points.push(fixed("total".into(), "0C.F129.P1".into(), 0.01));
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "gdw1376", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn at(year: u16, month: u8, day: u8, hour: u8, minute: u8) -> Moment {
        Moment {
            year,
            month,
            day,
            weekday: 5,
            hour,
            minute,
            second: 37,
            milli: 0,
        }
    }

    fn ask(request: &str, now: Moment) -> Vec<u8> {
        let frame = Frame::parse(&bytes(request)).unwrap();
        handle(&bank(), &frame, 4, now).build()
    }

    /// 5.12.2.4.27 F33. 공개된 해설의 요청과 응답이다. 예의 단말은 사건 계수기(ACD)를 붙였으므로 데이터 단위만 비교한다.
    #[test]
    fn energy_registers_match_the_published_example() {
        let reply = ask(
            "68 4A 00 4A 00 68 4B 03 44 07 00 02 0C E1 02 01 01 04 51 16 19 09 17 00 30 16",
            at(2011, 6, 17, 9, 19),
        );
        let unit = "02 01 01 04 19 09 17 06 11 04 00 00 00 80 00 00 00 00 20 00 00 00 00 20 00 00 00 00 20 00 00 00 00 20 00 \
                    00 00 40 00 00 00 10 00 00 00 10 00 00 00 10 00 00 00 10 00 00 00 20 00 00 00 05 00 00 00 05 00 00 00 05 00 \
                    00 00 05 00 00 00 20 00 00 00 05 00 00 00 05 00 00 00 05 00 00 00 05 00";
        assert_eq!(reply[14..14 + 95], bytes(unit));
        assert_eq!(reply[..14], bytes("68 B6 01 B6 01 68 88 03 44 07 00 02 0C E1"));
        assert_eq!(reply[109..115], bytes("51 16 19 09 17 00"));
        assert_eq!(frame::look(&reply), super::super::dlt698::stream::Look::Frame(reply.len()));
    }

    /// 5.12.2.4.19 F25 와 5.12.2.4.82 F129. 공개된 캡처 표본이며 단말 주소만 바꿨다.
    /// 표본의 단말은 SEQ 의 FIR 을 세우지 않아(AB, A2) 그 비트와 검사합만 다르다.
    #[test]
    fn real_time_data_matches_captured_frames() {
        let reply = ask(
            "68 4A 00 4A 00 68 4B 03 44 04 00 02 0C EB 01 01 01 03 0B 13 49 16 28 00 3A 16",
            at(2018, 8, 28, 16, 47),
        );
        let expected = "68 56 01 56 01 68 88 03 44 04 00 02 0C EB 01 01 01 03 47 16 28 08 18 00 00 00 00 00 00 EE EE EE EE EE EE EE \
                        EE EE EE EE EE EE EE EE EE EE EE 00 10 00 10 EE EE EE EE 27 24 EE EE EE EE 00 00 00 EE EE EE EE EE EE EE EE \
                        EE EE EE EE EE EE EE EE EE EE EE EE EE 0B 13 49 16 28 00 39 16";
        assert_eq!(reply, bytes(expected));
        let reply = ask(
            "68 4A 00 4A 00 68 4B 03 44 04 00 02 0C E2 01 01 01 10 02 39 19 16 28 00 2B 16",
            at(2018, 8, 28, 16, 18),
        );
        let expected = "68 C6 00 C6 00 68 88 03 44 04 00 02 0C E2 01 01 01 10 18 16 28 08 18 04 00 01 00 00 00 EE EE EE EE EE EE EE \
                        EE EE EE EE EE EE EE EE EE EE EE EE EE 02 39 19 16 28 00 7B 16";
        assert_eq!(reply, bytes(expected));
    }

    #[test]
    fn the_clock_uses_format_a1() {
        // AFN 05 의 예에 나오는 같은 형식의 시각: 2011-06-17 08:56:37 금요일
        let mut request = Frame::link([3, 0x44, 7, 0], 1, 2);
        request.control = 0x4b;
        request.afn = 0x0c;
        let reply = handle(&bank(), &request, 4, at(2011, 6, 17, 8, 56));
        assert_eq!(reply.data, bytes("00 00 02 00 37 56 08 17 A6 11"));
    }

    #[test]
    fn what_the_terminal_lacks_is_denied() {
        let now = at(2011, 6, 17, 9, 19);
        let mut request = Frame::parse(&bytes(
            "68 4A 00 4A 00 68 4B 03 44 07 00 02 0C E1 02 01 01 04 51 16 19 09 17 00 30 16",
        ))
        .unwrap();
        for data in [&[2, 1, 1, 3][..], &[2, 1, 1], &[], &[0xff; 4]] {
            request.data = data.to_vec();
            let reply = handle(&bank(), &request, 4, now);
            assert_eq!(
                (reply.control, reply.afn, &reply.data[..]),
                (0x89, 0, &[0, 0, 2, 0][..]),
                "{data:?}"
            );
        }
        // 여럿을 물으면 가진 것만 준다
        request.data = vec![1, 1, 0xff, 3, 0, 0, 2, 0];
        let reply = handle(&bank(), &request, 4, now);
        assert_eq!((reply.data.len(), &reply.data[..4]), (71 + 10, &[1, 1, 1, 3][..]));
        // 너무 많이 물으면 거절한다
        request.data = [2, 1, 1, 4].repeat(100);
        assert_eq!(handle(&bank(), &request, 4, now).afn, 0);
        // 파라미터 설정
        request.afn = 4;
        request.control = 0x4a;
        request.data = vec![0, 0, 1, 0, 1, 2, 3];
        assert_eq!(handle(&bank(), &request, 4, now).data, [0, 0, 2, 0]);
    }

    #[test]
    fn both_kinds_of_confirmation_are_understood() {
        let confirm = |data: &str| {
            let mut frame = Frame::link([3, 0x44, 4, 0], 1, 1);
            frame.data = bytes(data);
            is_confirmed(&frame)
        };
        assert!(confirm("00 00 01 00"));
        // 5.1.3.3 F3: 단위마다의 확인 (공개 표본 separateConfirm 의 데이터 단위)
        assert!(confirm("00 00 04 00 02 00 00 01 00 00"));
        assert!(!confirm("00 00 04 00 02 00 00 01 00 01"));
        assert!(!confirm("00 00 04 00 02"));
        assert!(!confirm("00 00 02 00"));
    }
}
