//! IEC 60870-5-104 피제어국. APCI 는 `link`, ASDU 는 `asdu` 가 맡고 여기서는 접속을 돌린다.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use fieldmock_core::Point;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::bank::Slot;
use crate::fault::{Act, Kind};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Record, Starting, Support, transport};
use crate::workspace::DeviceConfig;

mod asdu;
pub(crate) mod client;
mod link;

pub(super) use asdu::{physical, raw, widen};

use link::{Broken, Input, Limits, Link};

/// 값이 바뀌었는지 보는 간격
const SCAN: Duration = Duration::from_millis(200);
/// 확인 없이 명령만 보내는 상대에게 쌓아 두는 응답의 한도
const MAX_BACKLOG: usize = 4096;

pub struct Iec104;

impl Protocol for Iec104 {
    fn meta(&self) -> Meta {
        Meta::new("iec104", "IEC 60870-5-104", "iec104", Support::Full)
            .tcp(2404, 2404)
            .field(Field::number("commonAddress", "Common address", 1.0, 1.0, 65534.0))
            .field(Field::number("k", "k: sent frames without acknowledgement", 12.0, 1.0, 32767.0))
            .field(Field::number("w", "w: received frames before acknowledgement", 8.0, 1.0, 32767.0))
            .field(Field::number("t1", "t1: acknowledgement timeout (s)", 15.0, 1.0, 255.0))
            .field(Field::number("t2", "t2: acknowledgement delay (s)", 10.0, 1.0, 255.0).help("Must be shorter than t1"))
            .field(Field::number("t3", "t3: idle time before a test frame (s)", 20.0, 1.0, 172800.0))
            .address(
                "<type>:<information object address>, type M_SP_NA_1, M_SP_TB_1, M_DP_NA_1, M_DP_TB_1, M_ME_NA_1, M_ME_TD_1, M_ME_NB_1, M_ME_TE_1, M_ME_NC_1, M_ME_TF_1, C_SC_NA_1, C_DC_NA_1, C_SE_NA_1, C_SE_NB_1 or C_SE_NC_1",
                &["M_ME_NC_1:1001", "M_SP_NA_1:100", "C_SC_NA_1:5000", "C_SE_NC_1:6000"],
            )
            .note("STARTDT, STOPDT, TESTFR, I and S frames with k and w windows and t1, t2 and t3, station interrogation, read command, clock synchronisation (confirmed, the clock is not changed), spontaneous changes while data transfer is started, single, double and set-point commands (direct execute). A monitored point with the same object address as a command follows it. Values are sent before scale and offset; time tags are UTC. No select-before-operate, no interrogation groups, no counters, no file transfer, no redundancy groups, no TLS")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        asdu::check(point).map(|()| None)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        asdu::shift(at, by)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("IEC 60870-5-104 cannot run on {}", ctx.endpoint()));
            };
            if let Some(device) = ctx.devices().first() {
                limits(device)?;
            }
            transport::listen(address, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

fn common_address(device: &DeviceConfig) -> u16 {
    device.number("commonAddress").unwrap_or(1.0) as u16
}

fn limits(device: &DeviceConfig) -> Result<Limits, String> {
    let number = |key: &str, default: f64, max: f64| match device.number(key).unwrap_or(default) {
        value if (1.0..=max).contains(&value) => Ok(value),
        _ => Err(format!("{key} must be 1 to {max}")),
    };
    number("commonAddress", 1.0, 65534.0)?;
    let limits = Limits {
        k: number("k", 12.0, 32767.0)? as u16,
        w: number("w", 8.0, 32767.0)? as u16,
        t1: Duration::from_secs_f64(number("t1", 15.0, 255.0)?),
        t2: Duration::from_secs_f64(number("t2", 10.0, 255.0)?),
        t3: Duration::from_secs_f64(number("t3", 20.0, 172_800.0)?),
    };
    if limits.t2 >= limits.t1 {
        return Err("t2 must be shorter than t1".into());
    }
    Ok(limits)
}

struct Session {
    ctx: Context,
    peer: String,
    device: String,
    link: Link,
    watch: asdu::Watch,
    late: Vec<Late>,
}

/// 늦추고 있는 답. 기다리는 동안 링크의 타이머와 시험 프레임은 그대로 돈다
struct Late {
    due: Instant,
    act: Act,
    frame: Vec<u8>,
    answer: asdu::Answer,
}

impl Session {
    fn log(&self, request: &[u8], response: Option<&[u8]>, exception: Option<u8>, problem: Option<&'static str>, unasked: bool, act: Act) {
        self.ctx.log(Record {
            act,
            unasked,
            peer: self.peer.clone(),
            device: Some(self.device.clone()),
            request,
            response,
            summary: link::summary(request),
            exception,
            problem,
            ..Record::default()
        });
    }

    /// 받은 APDU 하나를 처리하고 바로 보낼 바이트를 돌려준다.
    fn receive(&mut self, frame: &[u8]) -> Result<(Vec<u8>, Act), Broken> {
        let now = Instant::now();
        let input = match self.link.accept(frame.get(2..).unwrap_or_default(), now) {
            Ok(input) => input,
            Err(broken) => {
                self.log(frame, None, None, Some("malformed"), false, Act::Pass);
                return Err(broken);
            }
        };
        let gone = Broken("the device has stopped");
        let (mut refused, mut problem, mut control, mut act) = (None, None, false, Act::Pass);
        match input {
            Input::Control => control = true,
            Input::Started => {
                control = true;
                self.ctx.only(|_, bank| self.watch.reset(bank)).ok_or(gone)?;
            }
            Input::Asdu(asdu) => {
                let watch = &mut self.watch;
                let answer;
                (answer, act) = self
                    .ctx
                    .ask(
                        |_| true,
                        asdu::want(asdu),
                        |device, bank| asdu::handle(bank, watch, common_address(device), asdu),
                    )
                    .ok_or(gone)?;
                let answer = if act.rejects() { asdu::deny(asdu) } else { answer };
                if let Act::Delay(wait) = act {
                    if self.late.len() >= MAX_BACKLOG {
                        return Err(Broken("too many unacknowledged replies"));
                    }
                    self.late.push(Late {
                        due: now + wait,
                        act,
                        frame: frame.to_vec(),
                        answer,
                    });
                    return Ok((std::mem::take(&mut self.link.out).concat(), Act::Pass));
                }
                // 순번이 비면 상대가 접속을 끊으므로 보내지 않을 답에는 순번을 주지 않는다
                for asdu in answer.asdus.into_iter().filter(|_| !act.mutes()) {
                    self.link.push(asdu, now);
                }
                refused = answer.refused;
                problem = answer.malformed.then_some("malformed");
            }
        }
        let reply = std::mem::take(&mut self.link.out).concat();
        self.log(
            frame,
            Some(reply.as_slice()).filter(|reply| !reply.is_empty()),
            refused,
            problem,
            control,
            act,
        );
        if self.link.backlog() > MAX_BACKLOG {
            return Err(Broken("too many unacknowledged replies"));
        }
        Ok((reply, act))
    }

    /// 때가 된 늦은 답을 보낸다
    fn release(&mut self) -> Vec<u8> {
        let now = Instant::now();
        let mut out = Vec::new();
        while let Some(at) = self.late.iter().position(|late| late.due <= now) {
            let late = self.late.remove(at);
            for asdu in late.answer.asdus {
                self.link.push(asdu, now);
            }
            let reply = std::mem::take(&mut self.link.out).concat();
            self.log(
                &late.frame,
                Some(reply.as_slice()).filter(|reply| !reply.is_empty()),
                late.answer.refused,
                late.answer.malformed.then_some("malformed"),
                false,
                late.act,
            );
            out.extend(reply);
        }
        out
    }

    /// 타이머와 자발 전송. 앞서 보낼 것이 남아 있으면 비교를 미뤄 쌓이지 않게 한다.
    fn poll(&mut self) -> Result<Vec<u8>, Broken> {
        let now = Instant::now();
        self.link.expire(now)?;
        if self.link.is_started() && self.link.backlog() == 0 && !self.ctx.holds_back().mutes() {
            let watch = &mut self.watch;
            let changes = self
                .ctx
                .only(|device, bank| watch.changes(bank, common_address(device)))
                .ok_or(Broken("the device has stopped"))?;
            for asdu in changes {
                self.link.push(asdu, now);
            }
        }
        let sent = std::mem::take(&mut self.link.out);
        for frame in &sent {
            self.log(frame, None, None, None, true, Act::Pass);
        }
        Ok(sent.concat())
    }
}

async fn serve(mut stream: TcpStream, peer: SocketAddr, ctx: Context) -> std::io::Result<()> {
    let closed = |broken: Broken| std::io::Error::other(broken.0);
    let Some(device) = ctx.devices().into_iter().next() else {
        return Ok(());
    };
    let limits = limits(&device).map_err(std::io::Error::other)?;
    let mut session = Session {
        ctx,
        peer: peer.to_string(),
        device: device.id,
        link: Link::new(limits, Instant::now()),
        watch: asdu::Watch::default(),
        late: Vec::new(),
    };
    let mut scan = tokio::time::interval(SCAN);
    scan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let mut out = Vec::new();
        let due = session.late.iter().map(|late| late.due).min();
        tokio::select! {
            read = stream.read(&mut chunk) => {
                let count = read?;
                if count == 0 {
                    return Ok(());
                }
                buffer.extend_from_slice(chunk.get(..count).unwrap_or_default());
                loop {
                    let size = match link::next_size(&buffer) {
                        Ok(Some(size)) => size,
                        Ok(None) => break,
                        Err(broken) => {
                            session.log(&buffer, None, None, Some("malformed"), false, Act::Pass);
                            return Err(closed(broken));
                        }
                    };
                    let frame: Vec<u8> = buffer.drain(..size).collect();
                    let (reply, act) = session.receive(&frame).map_err(closed)?;
                    // 링크 계층의 확인은 응답 없음이어도 보낸다
                    if !matches!(act, Act::Silent) {
                        act.ready().await?;
                    }
                    out.extend(reply);
                }
            }
            _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now).into()), if due.is_some() => out = session.release(),
            _ = scan.tick() => out = session.poll().map_err(closed)?,
            _ = tokio::time::sleep_until(session.link.deadline().into()) => out = session.poll().map_err(closed)?,
        }
        if !out.is_empty() {
            tokio::time::timeout(limits.t1, stream.write_all(&out)).await??;
        }
    }
}
