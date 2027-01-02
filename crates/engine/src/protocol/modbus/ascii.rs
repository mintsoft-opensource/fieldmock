use fieldmock_core::Point;
use tokio::io::AsyncWriteExt;

use super::rtu::answer;
use super::rtu::framing::{Framer, Item, Step, log_junk};
use super::{FAMILY, locate};
use crate::bank::Slot;
use crate::fault::{Kind, Later};
use crate::protocol::transport::{Stream, serve_stream};
use crate::protocol::{Context, Meta, Protocol, Starting, Support};

/// `:` + 255바이트(국번, PDU, LRC)의 16진수 + CR LF
pub(crate) const MAX_FRAME: usize = 513;

pub struct Ascii;

impl Protocol for Ascii {
    fn meta(&self) -> Meta {
        Meta::new("modbus-ascii", "Modbus ASCII", FAMILY, Support::Full)
            .serial()
            .tcp(0, 5022)
            .shared("Unit id", 1, 247)
            .address(
                "area (coil, discrete, input, holding) and a 0-based address",
                &["holding 0", "coil 12"],
            )
            .note("Function codes 1-6, 15 and 16 with ':' ... LRC CR LF framing, on a serial port or over TCP. Unit 0 is a broadcast: writes reach every device and nothing answers")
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
            Item::Frame(frame) => match open(&frame) {
                Some(body) => {
                    if let Some((reply, act)) = answer(&ctx, &peer, &frame, &body, seal) {
                        later.send(act, &mut stream, reply).await?;
                    }
                }
                None => log_junk(&ctx, &peer, &frame),
            },
        }
    }
}

/// 다음 `:` 앞에서 LF 로 끝나는 줄 하나. 내용은 `open` 이 본다.
fn parse(bytes: &[u8]) -> Step {
    if bytes.first() != Some(&b':') {
        return Step::Bad;
    }
    match bytes.iter().skip(1).position(|byte| matches!(byte, b':' | b'\n')) {
        Some(at) if at + 2 > MAX_FRAME => Step::Bad,
        Some(at) if bytes.get(at + 1) == Some(&b'\n') => Step::Frame(at + 2),
        None if bytes.len() < MAX_FRAME => Step::More,
        _ => Step::Bad,
    }
}

/// 국번과 PDU. 16진수가 아니거나 LRC 가 틀리면 `None`.
pub(crate) fn open(frame: &[u8]) -> Option<Vec<u8>> {
    let digits = frame.strip_prefix(b":")?.strip_suffix(b"\r\n")?;
    let digit = |byte: u8| char::from(byte).to_digit(16).map(|digit| digit as u8);
    if digits.len() % 2 != 0 {
        return None;
    }
    let mut body = digits
        .chunks(2)
        .map(|pair| Some(digit(*pair.first()?)? << 4 | digit(*pair.get(1)?)?))
        .collect::<Option<Vec<u8>>>()?;
    let check = body.pop()?;
    (body.len() >= 2 && lrc(&body) == check).then_some(body)
}

pub(crate) fn seal(body: &[u8]) -> Vec<u8> {
    let digits: String = body.iter().chain(&[lrc(body)]).map(|byte| format!("{byte:02X}")).collect();
    format!(":{digits}\r\n").into_bytes()
}

fn lrc(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)).wrapping_neg()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_whole_frames_with_a_right_lrc() {
        assert_eq!(open(b":010300000002FA\r\n"), Some(vec![1, 3, 0, 0, 0, 2]));
        assert_eq!(seal(&[1, 3, 0, 0, 0, 2]), b":010300000002FA\r\n");
        for bad in [
            &b":010300000002FB\r\n"[..],
            b":010300000002F\r\n",
            b":0103000000G2FA\r\n",
            b":010300000002FA\n",
            b":\r\n",
            b":00\r\n",
        ] {
            assert_eq!(open(bad), None);
        }
    }

    #[test]
    fn a_new_colon_starts_over() {
        assert_eq!(parse(b":01\r\n:"), Step::Frame(5));
        assert_eq!(parse(b":01:02"), Step::Bad);
        assert_eq!(parse(b":01"), Step::More);
        assert_eq!(parse(b"01"), Step::Bad);
        assert_eq!(parse(&[&b":"[..], &[b'0'; 600]].concat()), Step::Bad);
    }
}
