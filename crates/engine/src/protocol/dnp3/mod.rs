//! DNP3 종국. 링크와 전송은 `link`, 애플리케이션 계층은 `app` 이 맡고 여기서는 접속을 돌린다.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use fieldmock_core::Point;
use tokio::io::AsyncReadExt;

use crate::bank::Slot;
use crate::fault::{Act, Kind, Want};
use crate::protocol::{Context, Field, Meta, Protocol, Record, Starting, Support, transport};

mod app;
pub(crate) mod client;
mod link;

use app::{Answer, Flags};
use link::{Frame, Reassembler, Taken};

const MAX_ADDRESS: u16 = 65519;
/// 방송 주소 0xFFFD–0xFFFF
const BROADCAST: u16 = 0xfffd;

pub struct Dnp3;

impl Protocol for Dnp3 {
    fn meta(&self) -> Meta {
        Meta::new("dnp3", "DNP3 outstation", "dnp3", Support::Partial)
            .tcp(20000, 20000)
            .serial()
            .field(Field::number("address", "Outstation address", 10.0, 0.0, 65519.0))
            .address("<group>:<index>: BI, BO, AI, AO, CTR", &["AI:0", "BI:3", "CTR:1", "BO:2"])
            .note("Link layer with CRC, transport segmentation, READ of class 0 and of static groups 1, 10, 20, 30 and 40 (all points, a range or a count), WRITE to clear the restart indication, SELECT, OPERATE and DIRECT OPERATE on groups 12 (latch on, latch off, pulse close, pulse trip) and 41. Values are sent before scale and offset. Class 1-3 polls are answered but always empty: no events, no unsolicited responses, no time synchronisation, no secure authentication, no file transfer")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        app::check(point).map(|()| None)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let (kind, index) = app::parse(at).ok()?;
        let index = u16::try_from(i64::from(index).checked_add(by)?).ok()?;
        Some(format!("{}:{index}", kind.name()))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let configured = ctx.devices().first().and_then(|device| device.number("address"));
            if configured.is_some_and(|address| !(0.0..=f64::from(MAX_ADDRESS)).contains(&address)) {
                return Err(format!("the outstation address must be 0 to {MAX_ADDRESS}"));
            }
            let flags = Arc::new(Mutex::new(Flags {
                restart: true,
                broadcast: false,
            }));
            let serving = ctx.clone();
            transport::serve_stream(&ctx, move |stream, peer| {
                let session = Session {
                    ctx: serving.clone(),
                    peer,
                    flags: flags.clone(),
                    app: app::Session::default(),
                    reassembler: Reassembler::default(),
                    raw: Vec::new(),
                    sequence: 0,
                    expected: None,
                };
                serve(stream, session)
            })
            .await
        })
    }
}

struct Session {
    ctx: Context,
    peer: String,
    flags: Arc<Mutex<Flags>>,
    app: app::Session,
    reassembler: Reassembler,
    /// 조각을 이루는 링크 프레임들. 로그에만 쓴다
    raw: Vec<u8>,
    /// 보내는 전송 순번
    sequence: u8,
    /// 확인형 사용자 데이터의 다음 FCB. 링크 초기화 전에는 `None`
    expected: Option<bool>,
}

impl Session {
    fn log(&self, device: Option<String>, request: &[u8], reply: &[u8], summary: String, answer: &Answer, act: Act) {
        self.ctx.log(Record {
            act,
            peer: self.peer.clone(),
            device,
            request,
            response: Some(reply).filter(|reply| !reply.is_empty()),
            summary,
            exception: answer.refused,
            problem: answer.malformed.then_some("malformed"),
            ..Record::default()
        });
    }

    /// 링크 프레임 하나를 처리하고 보낼 바이트를 돌려준다. 기기가 사라졌으면 `None`.
    fn receive(&mut self, frame: Frame) -> Option<(Vec<u8>, Act)> {
        let (device, address) = self
            .ctx
            .only(|device, _| (device.id.clone(), device.number("address").unwrap_or(10.0) as u16))?;
        let broadcast = frame.destination >= BROADCAST;
        // 주국이 보낸 1차 프레임(DIR, PRM)만 받는다
        if !(broadcast || frame.destination == address) || frame.control & 0xc0 != 0xc0 || frame.source > MAX_ADDRESS {
            return Some((Vec::new(), Act::Pass));
        }
        let fcb = frame.control & 0x20 != 0;
        let secondary = |function: u8| link::build(function, frame.source, address, &[]);
        let mut out = Vec::new();
        let mut accepted = false;
        let summary = match frame.control & 0x0f {
            0 => {
                self.expected = Some(true);
                out = secondary(0);
                "RESET LINK STATES"
            }
            2 => {
                out = secondary(u8::from(self.expected.is_none()));
                if self.expected == Some(fcb) {
                    self.expected = Some(!fcb);
                }
                "TEST LINK STATES"
            }
            3 => {
                // 같은 FCB 는 ACK 를 못 받아 다시 보낸 것이므로 확인만 하고 버린다
                accepted = self.expected == Some(fcb);
                out = secondary(u8::from(self.expected.is_none()));
                if accepted {
                    self.expected = Some(!fcb);
                }
                "CONFIRMED USER DATA"
            }
            4 => {
                accepted = true;
                "USER DATA"
            }
            9 => {
                out = secondary(0x0b);
                "REQUEST LINK STATUS"
            }
            _ => {
                out = secondary(0x0f);
                "unknown link function"
            }
        };
        if broadcast {
            out.clear();
        }
        if !accepted {
            self.log(Some(device), &frame.raw, &out, summary.into(), &Answer::default(), Act::Pass);
            return Some((out, Act::Pass));
        }
        if frame.data.first().is_some_and(|header| header & 0x40 != 0) {
            self.raw.clear();
        }
        self.raw.extend_from_slice(&frame.raw);
        let Some(request) = self.reassembler.push(&frame.data) else {
            // 완성되지 않은 조각이 끝없이 쌓이지 않게 한다
            if self.raw.len() > 2 * link::MAX_FRAGMENT {
                self.raw.clear();
            }
            return Some((out, Act::Pass));
        };
        let mut flags = self.flags.lock().unwrap_or_else(PoisonError::into_inner);
        let app = &mut self.app;
        // 응용 계층의 기능 번호
        let want = match request.get(1) {
            Some(1) => Some(Want::Read),
            Some(3..=6) => Some(Want::Write),
            _ => None,
        };
        let (answer, act) = self.ctx.ask(
            |_| true,
            want,
            |_, bank| app.handle(bank, &mut flags, &request, broadcast, Instant::now()),
        )?;
        drop(flags);
        for segment in link::segments(answer.fragment.as_deref().unwrap_or_default(), &mut self.sequence) {
            out.extend(link::build(0x44, frame.source, address, &segment));
        }
        let raw = std::mem::take(&mut self.raw);
        self.log(Some(device), &raw, &out, app::summary(&request), &answer, act);
        Some((out, act))
    }
}

async fn serve(mut stream: Box<dyn transport::Stream>, mut session: Session) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(chunk.get(..count).unwrap_or_default());
        loop {
            match link::take(&mut buffer) {
                Taken::More => break,
                Taken::Broken(bytes) => {
                    let answer = Answer {
                        malformed: true,
                        ..Answer::default()
                    };
                    session.log(None, &bytes, &[], String::new(), &answer, Act::Pass);
                }
                Taken::Frame(frame) => {
                    let Some((reply, act)) = session.receive(frame) else {
                        return Ok(());
                    };
                    if !reply.is_empty() {
                        act.send(&mut stream, &reply).await?;
                    }
                }
            }
        }
    }
}
