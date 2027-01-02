use fieldmock_core::Point;
use tokio::io::AsyncWriteExt;

use self::framing::{Framer, Item, Step, log_junk};
use super::{FAMILY, locate, pdu};
use crate::bank::Slot;
use crate::fault::{Act, Kind, Later};
use crate::protocol::transport::{Stream, serve_stream};
use crate::protocol::{Context, Meta, Protocol, Record, Starting, Support};

pub mod framing;

/// 규격이 정한 직렬 프레임(국번 + PDU + CRC)의 최대 길이
const MAX_FRAME: usize = 256;

pub struct Rtu;

impl Protocol for Rtu {
    fn meta(&self) -> Meta {
        Meta::new("modbus-rtu", "Modbus RTU", FAMILY, Support::Full)
            .serial()
            .tcp(0, 5021)
            .shared("Unit id", 1, 247)
            .address(
                "area (coil, discrete, input, holding) and a 0-based address",
                &["holding 0", "coil 12"],
            )
            .note("Function codes 1-6, 15 and 16 with CRC-16 framing, on a serial port or as RTU over TCP. Unit 0 is a broadcast: writes reach every device and nothing answers")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        locate(point)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let server = ctx.clone();
            serve_stream(&server, move |stream, peer| serve(stream, peer, ctx.clone())).await
        })
    }
}

async fn serve(mut stream: Box<dyn Stream>, peer: String, ctx: Context) -> std::io::Result<()> {
    let mut framer = Framer::new(&ctx, parse);
    let mut later = Later::default();
    loop {
        let item = tokio::select! {
            item = framer.next(&mut stream) => item?,
            reply = later.due() => {
                stream.write_all(&reply).await?;
                continue;
            }
        };
        let Some(item) = item else { return Ok(()) };
        match item {
            Item::Junk(junk) => log_junk(&ctx, &peer, &junk),
            Item::Frame(frame) => {
                let body = &frame[..frame.len().saturating_sub(2)];
                if let Some((reply, act)) = answer(&ctx, &peer, &frame, body, seal) {
                    later.send(act, &mut stream, reply).await?;
                }
            }
        }
    }
}

/// 요청 하나(`body` = 국번 + PDU)를 처리하고 로그를 남긴다. `seal` 은 응답을 프레임으로 싼다. RTU 와 ASCII 가 함께 쓴다.
pub(super) fn answer(ctx: &Context, peer: &str, frame: &[u8], body: &[u8], seal: fn(&[u8]) -> Vec<u8>) -> Option<(Vec<u8>, Act)> {
    let (&unit, request) = body.split_first()?;
    let mut record = Record {
        peer: peer.into(),
        unit,
        request: frame,
        summary: pdu::summary(request),
        ..Record::default()
    };
    if unit == 0 {
        if matches!(request.first(), Some(5 | 6 | 15 | 16)) {
            for device in ctx.devices() {
                // 장애로 거절하거나 끊는 기기는 쓰지 않는다
                ctx.ask(
                    |other| other.unit_id == device.unit_id,
                    pdu::want(request),
                    |_, bank| pdu::handle(bank, request),
                );
            }
        }
        record.summary.push_str(" broadcast");
        ctx.log(record);
        return None;
    }
    let answered = ctx.ask(
        |device| device.unit_id == unit,
        pdu::want(request),
        |device, bank| (device.id.clone(), pdu::handle(bank, request)),
    );
    let Some(((device, answer), act)) = answered else {
        record.problem = Some("unknownUnit");
        ctx.log(record);
        return None;
    };
    let (reply, exception) = pdu::refuse(act, request, answer);
    let reply = seal(&[&[unit], reply.as_slice()].concat());
    ctx.log(Record {
        act,
        device: Some(device),
        response: Some(&reply),
        exception,
        ..record
    });
    Some((reply, act))
}

/// 기능 코드로 요청의 길이를 정한다. 길이를 모르는 기능 코드는 CRC 가 맞는 첫 길이를 프레임으로 본다.
fn parse(bytes: &[u8]) -> Step {
    let size = match bytes.get(1) {
        Some(1..=6) => Some(8),
        Some(15 | 16) => match bytes.get(6) {
            Some(count) => Some(usize::from(*count) + 9),
            None => return Step::More,
        },
        Some(_) => None,
        None => return Step::More,
    };
    let complete = |size: usize| bytes.get(..size).is_some_and(|frame| crc(frame) == 0);
    match size {
        Some(size) if size > MAX_FRAME => Step::Bad,
        Some(size) if bytes.len() < size => Step::More,
        Some(size) if complete(size) => Step::Frame(size),
        Some(_) => Step::Bad,
        None => match crcs(bytes).take(MAX_FRAME).skip(3).position(|crc| crc == 0).map(|at| at + 4) {
            Some(size) => Step::Frame(size),
            None if bytes.len() < MAX_FRAME => Step::More,
            None => Step::Bad,
        },
    }
}

pub(crate) fn seal(body: &[u8]) -> Vec<u8> {
    [body, &crc(body).to_le_bytes()].concat()
}

/// CRC-16/MODBUS. CRC 까지 붙은 온전한 프레임이면 0 이 된다.
pub(crate) fn crc(bytes: &[u8]) -> u16 {
    crcs(bytes).last().unwrap_or(0xffff)
}

/// 첫 1바이트, 2바이트, … 까지의 CRC
fn crcs(bytes: &[u8]) -> impl Iterator<Item = u16> {
    bytes.iter().scan(0xffff, |crc, byte| {
        *crc = (0..8).fold(
            *crc ^ u16::from(*byte),
            |crc, _| if crc & 1 == 1 { (crc >> 1) ^ 0xa001 } else { crc >> 1 },
        );
        Some(*crc)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_goes_low_byte_first() {
        // CRC-16/MODBUS 의 점검값: "123456789" → 0x4B37
        assert_eq!(crc(b"123456789"), 0x4b37);
        // Modbus over Serial Line V1.02 부록 B 의 예: 국번 2, 기능 7 → CRC 0x1241, 0x41 먼저
        assert_eq!(seal(&[0x02, 0x07]), [0x02, 0x07, 0x41, 0x12]);
        assert_eq!(seal(&[1, 3, 0, 0, 0, 10]), [1, 3, 0, 0, 0, 10, 0xc5, 0xcd]);
    }

    #[test]
    fn a_request_ends_where_its_function_code_says() {
        let read = [1, 3, 0, 0, 0, 10, 0xc5, 0xcd];
        let two = [read, read].concat();
        assert_eq!(parse(&two), Step::Frame(8));
        for size in 1..8 {
            assert_eq!(parse(&read[..size]), Step::More, "{size}");
        }
        assert_eq!(parse(&[1, 3, 0, 0, 0, 11, 0xc5, 0xcd]), Step::Bad);
        let write = seal(&[1, 16, 0, 0, 0, 2, 4, 1, 2, 3, 4]);
        assert_eq!(parse(&write), Step::Frame(13));
        assert_eq!(parse(&write[..6]), Step::More);
        assert_eq!(parse(&[1, 16, 0, 0, 0, 2, 0xff]), Step::Bad);
        // 모르는 기능 코드
        assert_eq!(parse(&[2, 7, 0x41, 0x12, 9]), Step::Frame(4));
        assert_eq!(parse(&[2, 7, 0x41]), Step::More);
        assert_eq!(parse(&[7; 256]), Step::Bad);
    }
}
