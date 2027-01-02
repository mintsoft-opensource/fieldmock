//! SL 651-2014 수문 원격 측정소. 중심국으로 접속해 보고하고 확인과 질의를 받는다.

use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result as Io};
use std::time::Duration;

use fieldmock_core::Point;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, timeout};

use super::dlt698::clock::{self, Moment, bcd};
use super::dlt698::stream::{Piece, Splitter};
use super::{Context, Endpoint, Field, Meta, Protocol, Record, Running, Starting, Support, endpoint_of};
use crate::bank::{Bank, Slot};
use crate::fault::Act;
use crate::fault::Kind::Silent;
use crate::workspace::DeviceConfig;

pub mod client;
mod element;
mod frame;

use element::{Format, Id};
use frame::{Down, MAX_BODY, Site};

const KEEP_ALIVE: u8 = 0x2f;
const TEST: u8 = 0x30;
const TIMED: u8 = 0x32;
const ADDITIONAL: u8 = 0x33;
const HOURLY: u8 = 0x34;
const ASK_ALL: u8 = 0x37;
const ASK_SOME: u8 = 0x3a;

const VOLTAGE: Id = [0x38, 0];

/// 확인을 기다리는 시간과 보내는 횟수 (6.3.2.3: 두 번 다시 보낸다)
const PATIENCE: Duration = Duration::from_secs(10);
const TRIES: u8 = 3;
const TICK: Duration = Duration::from_millis(200);

pub struct Sl651;

impl Protocol for Sl651 {
    fn meta(&self) -> Meta {
        Meta::new("sl651", "SL 651-2014", "sl651", Support::Partial)
            .client("127.0.0.1:5651")
            .field(Field::text("station", "Station address", "0000000001").help("10 hex digits"))
            .field(Field::number("centre", "Centre address", 1.0, 1.0, 255.0))
            .field(Field::text("password", "Password", "0000").help("4 hex digits. Kept as plain text in workspace.yaml"))
            .field(
                Field::select("stationType", "Station type", &["48", "50", "4B", "5A", "44", "54", "4D", "47", "51", "49", "4F"])
                    .help("48 river, 50 rainfall, 4B reservoir, 5A gate, 44 pump, 54 tide, 4D soil, 47 groundwater, 51 water quality, 49 intake, 4F outfall"),
            )
            .field(Field::select("confirm", "Transfer mode", &["M2", "M1"]).help("M2 waits for a confirmation and repeats twice; M1 only sends"))
            .field(Field::number("intervalSec", "Report interval (s)", 300.0, 1.0, 86400.0).help("Timed report (32)"))
            .field(Field::number("keepAliveSec", "Keep-alive interval (s)", 40.0, 1.0, 255.0).help("2F, sent while the centre keeps the station on line (ESC)"))
            .field(Field::number("changeStep", "Additional report step", 0.0, 0.0, 1e9).help("Send an additional report (33) when a value moves this far from the last report. 0 turns it off"))
            .field(Field::flag("hourly", "Hourly report (34)", false).help("Sent on the hour. The twelve 5-minute values of F4-FC repeat the present value"))
            .field(Field::flag("test", "Test report (30) at start", false))
            .field(clock::field())
            .address(
                "element identifier, 2 hex digits, or FFxx for a user-defined element. F4-FC go into the hourly report only",
                &["39", "26", "20", "38"],
            )
            .note("Hex frames (7E7E) with CRC-16: keep-alive (2F), test (30), timed (32), additional (33) and hourly (34) reports with their confirmations, and the centre's queries 37 and 3A. No ASCII frames, multi-packet transfer (M3), images or remote settings. Not checked against an independent client")
            .faults(&[Silent])
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        element::locate(point).map(|_| None)
    }

    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        site(device)?;
        endpoint_of(&self.meta(), device)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Client(target) = ctx.endpoint().clone() else {
                return Err(format!("SL 651 cannot run on {}", ctx.endpoint()));
            };
            Ok(Running::new(tokio::spawn(dial(ctx, target))))
        })
    }
}

fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let value = u64::from_str_radix(text, 16).ok()?;
    let digits = text.len() == N * 2 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    digits.then_some(value.to_be_bytes())?.last_chunk().copied()
}

fn site(device: &DeviceConfig) -> Result<Site, String> {
    let centre = device.number("centre").unwrap_or(1.0);
    if !(1.0..=255.0).contains(&centre) || centre.fract() != 0.0 {
        return Err("the centre address must be 1-255".into());
    }
    Ok(Site {
        centre: centre as u8,
        station: hex(device.text("station").unwrap_or("0000000001")).ok_or("the station address must be 10 hex digits")?,
        password: hex(device.text("password").unwrap_or("0000")).ok_or("the password must be 4 hex digits")?,
    })
}

fn seconds(device: &DeviceConfig, key: &str, default: f64, most: f64) -> Duration {
    Duration::from_secs_f64(device.number(key).unwrap_or(default).clamp(1.0, most))
}

/// 보고 하나를 채우는 데 드는 값
struct Report {
    site: Site,
    class: u8,
    serial: u16,
    now: Moment,
    /// 시간 보고의 첫 5분 구간이 끝난 시각
    first: Moment,
}

type Values = Vec<(Id, Format, f64)>;

/// 맵 순서의 요소 값. 전원 전압은 맨 뒤에 둔다 (표 32).
fn values(bank: &Bank) -> Values {
    let mut out: Values = bank
        .map
        .points
        .iter()
        .filter_map(|point| {
            let (id, format) = element::locate(point).ok()?;
            Some((id, format, bank.value(point).as_f64()?))
        })
        .collect();
    out.sort_by_key(|(id, _, _)| *id == VOLTAGE);
    out
}

impl Report {
    fn head(&self) -> Vec<u8> {
        let now = &self.now;
        let mut out = self.serial.to_be_bytes().to_vec();
        out.extend([(now.year % 100) as u8, now.month, now.day, now.hour, now.minute, now.second].map(bcd));
        out
    }

    /// 표 28·32·34·36·43·49 의 본문. 시간 보고에서는 5분 자료를 자기 관측 시각과 함께 앞에 둔다.
    fn data(&self, function: u8, values: &Values) -> Vec<u8> {
        let observed = |out: &mut Vec<u8>, at: &Moment| {
            out.extend([0xf0, 0xf0]);
            out.extend([(at.year % 100) as u8, at.month, at.day, at.hour, at.minute].map(bcd));
        };
        let mut body = self.head();
        body.extend([0xf1, 0xf1]);
        body.extend(self.site.station);
        body.push(self.class);
        let (series, single): (Values, Values) = values
            .iter()
            .partition(|(_, format, _)| matches!(format, Format::Rain | Format::Levels));
        let put = |body: &mut Vec<u8>, at: &Moment, values: &Values| {
            observed(body, at);
            for (id, format, value) in values {
                let mut one = Vec::new();
                element::write(&mut one, *id, *format, *value);
                if body.len() + one.len() <= MAX_BODY {
                    body.extend(one);
                }
            }
        };
        let hourly = function == HOURLY && !series.is_empty();
        if hourly {
            put(&mut body, &self.first, &series);
        }
        if !hourly || !single.is_empty() {
            put(&mut body, &self.now, &single);
        }
        body
    }

    fn build(&self, function: u8, body: &[u8]) -> Vec<u8> {
        frame::build(self.site, function, body)
    }
}

/// 확인을 기다리는 보고
struct Pending {
    bytes: Vec<u8>,
    function: u8,
    serial: u16,
    tries: u8,
    due: Instant,
}

/// 접속이 끊겨도 이어지는 측정소의 상태
struct Station {
    serial: u16,
    timed: Instant,
    alive: Instant,
    hour: (u8, u8),
    tested: bool,
    /// 중심국이 ESC 로 붙들어 두었는지
    online: bool,
    pending: Option<Pending>,
    /// 마지막으로 보고한 값
    sent: HashMap<Id, f64>,
}

impl Station {
    fn new(now: Moment) -> Self {
        Station {
            serial: 0,
            timed: Instant::now(),
            alive: Instant::now(),
            hour: (now.day, now.hour),
            tested: false,
            online: false,
            pending: None,
            sent: HashMap::new(),
        }
    }

    /// 지금 보낼 보고와, 가보라면 그것을 부른 요소
    fn due(&self, device: &DeviceConfig, bank: &Bank, now: Moment) -> Option<(u8, Option<Id>)> {
        if device.flag("test") && !self.tested {
            return Some((TEST, None));
        }
        if device.flag("hourly") && self.hour != (now.day, now.hour) {
            return Some((HOURLY, None));
        }
        if self.timed <= Instant::now() {
            return Some((TIMED, None));
        }
        let step = device.number("changeStep").filter(|step| *step > 0.0)?;
        let moved = |(id, format, value): &(Id, Format, f64)| {
            !matches!(format, Format::Rain | Format::Levels) && self.sent.get(id).is_some_and(|sent| (value - sent).abs() >= step)
        };
        values(bank).into_iter().find(moved).map(|(id, _, _)| (ADDITIONAL, Some(id)))
    }

    fn next_serial(&mut self) -> u16 {
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        self.serial
    }

    /// 보고를 만들고 보낸 것으로 적는다.
    fn report(&mut self, device: &DeviceConfig, bank: &Bank, (function, trigger): (u8, Option<Id>)) -> Option<Vec<u8>> {
        let report = self.sheet(device)?;
        let mut values = values(bank);
        values.sort_by_key(|(id, _, _)| Some(*id) != trigger);
        let now = Instant::now();
        match function {
            TEST => self.tested = true,
            HOURLY => self.hour = (report.now.day, report.now.hour),
            TIMED => self.timed = now + seconds(device, "intervalSec", 300.0, 86400.0),
            _ => {}
        }
        self.sent = values.iter().map(|(id, _, value)| (*id, *value)).collect();
        self.alive = now + seconds(device, "keepAliveSec", 40.0, 255.0);
        let bytes = report.build(function, &report.data(function, &values));
        if device.text("confirm") != Some("M1") {
            self.pending = Some(Pending {
                bytes: bytes.clone(),
                function,
                serial: report.serial,
                tries: 1,
                due: now + PATIENCE,
            });
        }
        Some(bytes)
    }

    fn sheet(&mut self, device: &DeviceConfig) -> Option<Report> {
        let now = clock::now(device);
        let back = 55 * 60 + u64::from(now.minute % 5) * 60;
        Some(Report {
            site: site(device).ok()?,
            class: device.text("stationType").and_then(hex::<1>).map_or(0x48, |[class]| class),
            serial: self.next_serial(),
            now,
            first: clock::before(device, Duration::from_secs(back)),
        })
    }

    /// 링크 유지 보고(6.6.4.2)는 마지막 보고의 일련번호를 그대로 쓴다.
    fn keep_alive(&mut self, device: &DeviceConfig) -> Option<Vec<u8>> {
        let stays = self.online || device.text("confirm") == Some("M1");
        if !stays || self.alive > Instant::now() {
            return None;
        }
        let serial = self.serial;
        let mut report = self.sheet(device)?;
        self.serial = serial;
        report.serial = serial.max(1);
        self.alive = Instant::now() + seconds(device, "keepAliveSec", 40.0, 255.0);
        Some(report.build(KEEP_ALIVE, &report.head()))
    }

    /// 중심국의 질의에 답한다. 다루지 않는 기능에는 답하지 않는다 (6.3.1.2 d).
    fn query(&mut self, device: &DeviceConfig, bank: &Bank, down: &Down) -> Option<Vec<u8>> {
        let mut values = values(bank);
        match down.function {
            ASK_ALL => {}
            ASK_SOME => {
                let wanted = identifiers(down.body.get(8..)?)?;
                values = wanted
                    .iter()
                    .filter_map(|id| values.iter().find(|(have, _, _)| have == id).copied())
                    .collect();
            }
            _ => return None,
        }
        let report = self.sheet(device)?;
        Some(report.build(down.function, &report.data(down.function, &values)))
    }
}

/// 표 48 의 요소 식별자들. 자료 정의 바이트는 읽고 버린다.
fn identifiers(mut bytes: &[u8]) -> Option<Vec<Id>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let (id, rest) = match bytes {
            [0xff, extra, _, rest @ ..] => ([0xff, *extra], rest),
            [0xff, ..] => return None,
            [id, _, rest @ ..] => ([*id, 0], rest),
            _ => return None,
        };
        out.push(id);
        bytes = rest;
    }
    Some(out)
}

async fn dial(ctx: Context, target: String) {
    let Some(now) = ctx.only(|device, _| clock::now(device)) else {
        return;
    };
    let mut station = Station::new(now);
    loop {
        // 중심국이 붙들어 둔 접속이 끊기면 보고할 때를 기다리지 않고 다시 붙는다
        let wanted = station.pending.is_some()
            || station.online
            || ctx
                .only(|device, bank| station.due(device, bank, clock::now(device)).is_some())
                .unwrap_or(false);
        if wanted && let Ok(Ok(mut stream)) = timeout(PATIENCE, TcpStream::connect(&target)).await {
            let _ = stream.set_nodelay(true);
            if let Some(pending) = &mut station.pending {
                pending.due = Instant::now();
            }
            if station.online {
                station.alive = Instant::now();
            }
            let ended = serve(&mut stream, &target, &ctx, &mut station).await;
            station.online &= ended.is_err_and(|error| error.kind() != ErrorKind::TimedOut);
        }
        sleep(Duration::from_secs(1)).await;
    }
}

fn name(function: u8) -> &'static str {
    match function {
        KEEP_ALIVE => "keep-alive",
        TEST => "test report",
        TIMED => "timed report",
        ADDITIONAL => "additional report",
        HOURLY => "hourly report",
        ASK_ALL => "query all",
        ASK_SOME => "query elements",
        _ => "unsupported function",
    }
}

/// 장애로 보내지 않았으면 거짓
async fn send(stream: &mut TcpStream, peer: &str, ctx: &Context, bytes: &[u8], note: &str) -> Io<bool> {
    let act = ctx.holds_back();
    act.send(stream, bytes).await?;
    let function = bytes.get(10).copied().unwrap_or(0);
    ctx.log(Record {
        peer: peer.into(),
        device: ctx.only(|device, _| device.id.clone()),
        request: bytes,
        unasked: true,
        summary: format!("{function:02X} {}{note}", name(function)),
        act,
        ..Record::default()
    });
    Ok(!act.mutes())
}

/// 접속 하나. 중심국이 EOT 로 끝내거나 확인이 세 번 없으면 돌아간다.
async fn serve(stream: &mut TcpStream, peer: &str, ctx: &Context, station: &mut Station) -> Io<()> {
    let mut splitter = Splitter::new(frame::look);
    loop {
        if let Some(pending) = &mut station.pending {
            if pending.due <= Instant::now() {
                if pending.tries >= TRIES {
                    station.pending = None;
                    return Err(Error::from(ErrorKind::TimedOut));
                }
                pending.tries += 1;
                pending.due = Instant::now() + PATIENCE;
                // 보내지 않은 것은 확인이 없는 횟수로 세지 않아 접속이 이어진다
                if !send(stream, peer, ctx, &pending.bytes, " repeated").await? {
                    pending.tries = 0;
                }
            }
        } else {
            let bytes = ctx.only(|device, bank| match station.due(device, bank, clock::now(device)) {
                Some(due) => station.report(device, bank, due),
                None => station.keep_alive(device),
            });
            if let Some(bytes) = bytes.ok_or(ErrorKind::NotFound)?
                && !send(stream, peer, ctx, &bytes, "").await?
                && let Some(pending) = &mut station.pending
            {
                pending.tries = 0;
            }
        }
        let piece = tokio::select! {
            piece = splitter.next(stream) => piece?,
            () = sleep(TICK) => continue,
        };
        match piece {
            Piece::Frame(bytes) => {
                let (reply, ended) = receive(&bytes, peer, ctx, station);
                if let Some(reply) = reply {
                    stream.write_all(&reply).await?;
                }
                if ended {
                    return Ok(());
                }
            }
            Piece::Junk(bytes) => ctx.log(Record {
                peer: peer.into(),
                request: &bytes,
                problem: Some("malformed"),
                ..Record::default()
            }),
        }
    }
}

/// 답할 것과, 중심국이 통신을 끝냈는지
fn receive(bytes: &[u8], peer: &str, ctx: &Context, station: &mut Station) -> (Option<Vec<u8>>, bool) {
    let Some(down) = frame::parse(bytes) else { return (None, false) };
    let mut record = Record {
        peer: peer.into(),
        request: bytes,
        summary: format!("{:02X} {}", down.function, name(down.function)),
        ..Record::default()
    };
    let (mut reply, mut ended) = (None, false);
    let known = ctx.only(|device, bank| {
        let site = site(device).ok()?;
        if site.station != down.site.station || site.centre != down.site.centre {
            return None;
        }
        let serial = down.body.first_chunk().map(|serial| u16::from_be_bytes(*serial));
        if matches!(down.end, frame::EOT | frame::ESC) {
            record.summary.push_str(" confirmed");
            record.unasked = true;
            let expected = |pending: &Pending| pending.function == down.function && Some(pending.serial) == serial;
            if station.pending.as_ref().is_some_and(expected) {
                station.pending = None;
            }
            ended = down.end == frame::EOT && station.pending.is_none();
            station.online = down.end == frame::ESC;
        } else if site.password == down.site.password {
            reply = station.query(device, bank, &down);
        } else {
            record.summary.push_str(" with a wrong password");
        }
        Some(device.id.clone())
    });
    record.device = known.flatten();
    record.problem = record.device.is_none().then_some("unknownUnit");
    record.response = reply.as_deref();
    record.act = if reply.is_some() { ctx.holds_back() } else { Act::Pass };
    let muted = record.act.mutes();
    ctx.log(record);
    (reply.filter(|_| !muted), ended)
}

#[cfg(test)]
mod tests {
    use fieldmock_core::MapDoc;
    use serde_json::json;

    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        let digits: Vec<u8> = hex.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn bank(points: &[(&str, f64)]) -> Bank {
        let points: Vec<_> = points
            .iter()
            .map(|(at, value)| json!({"name": at, "at": at, "type": "float64", "source": {"kind": "fixed", "value": value}}))
            .collect();
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "sl651", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn report(minute: u8, second: u8) -> Report {
        let now = Moment {
            year: 2059,
            month: 10,
            day: 11,
            weekday: 6,
            hour: 15,
            minute,
            second,
            milli: 0,
        };
        Report {
            site: Site {
                centre: 1,
                station: [0, 0x12, 0x34, 0x56, 0x78],
                password: [0x12, 0x34],
            },
            class: 0x48,
            serial: 3,
            now,
            first: Moment {
                hour: 14,
                minute: 5,
                ..now
            },
        }
    }

    /// 6.6.4.2 링크 유지 보고와 6.6.4.3 시험 보고. 공개된 SL 651 해설의 프레임이다.
    #[test]
    fn reports_match_published_frames() {
        let sheet = report(51, 11);
        assert_eq!(
            sheet.build(KEEP_ALIVE, &sheet.head()),
            bytes("7E7E 01 0012345678 1234 2F 0008 02 0003 591011155111 03 6BCA")
        );
        let sheet = report(49, 47);
        // 전압(38)은 맵에서 앞에 있어도 맨 뒤에 온다
        let bank = bank(&[("38", 11.15), ("20", 0.5), ("26", 0.5), ("39", 0.127)]);
        let expected = "7E7E 01 0012345678 1234 30 002B 02 0003 591011154947 F1F1 0012345678 48 F0F0 5910111549 \
                        2019 000005 2619 000005 3923 00000127 3812 1115 03 20FA";
        assert_eq!(sheet.build(TEST, &sheet.data(TEST, &values(&bank))), bytes(expected));
    }

    /// 6.6.4.7 표 36: 5분 자료는 첫 구간의 관측 시각, 나머지는 자기 관측 시각을 가진다.
    #[test]
    fn the_hourly_report_carries_two_observation_times() {
        let sheet = report(0, 1);
        let bank = bank(&[("39", 0.127), ("F4", 0.2), ("F5", 1.07), ("38", 12.0)]);
        let expected = [
            "0003 591011150001 F1F1 0012345678 48 F0F0 5910111405 F460",
            &"02".repeat(12),
            "F5C0",
            &"006B".repeat(12),
            "F0F0 5910111500 3923 00000127 3812 1200",
        ]
        .concat();
        assert_eq!(sheet.data(HOURLY, &values(&bank)), bytes(&expected));
        // 다른 보고에는 5분 자료를 넣지 않는다
        let timed = "0003 591011150001 F1F1 0012345678 48 F0F0 5910111500 3923 00000127 3812 1200";
        assert_eq!(sheet.data(TIMED, &values(&bank)), bytes(timed));
    }

    #[test]
    fn asked_identifiers_are_read_in_order() {
        assert_eq!(identifiers(&bytes("3923 FF0522 2619")), Some(vec![[0x39, 0], [0xff, 5], [0x26, 0]]));
        assert_eq!(identifiers(&[]), Some(vec![]));
        for cut in ["39", "FF05", "3923FF"] {
            assert_eq!(identifiers(&bytes(cut)), None, "{cut}");
        }
    }

    #[test]
    fn serial_numbers_run_from_1_to_65535() {
        let mut station = Station::new(report(0, 0).now);
        assert_eq!(station.next_serial(), 1);
        station.serial = 65535;
        assert_eq!(station.next_serial(), 1);
    }
}
