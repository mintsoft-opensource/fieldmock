//! 바이트 흐름에서 프레임을 떼어 내는 일. 직렬 프로토콜(Modbus RTU·ASCII, MEWTOCOL, DL/T 645, CJ/T 188)이 함께 쓴다.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::protocol::{Context, Endpoint, Record};

/// 이만큼 조용하면 요청이 끝난 것으로 본다. 직렬 어댑터가 바이트를 묶어 넘기는 시간보다 넉넉하다.
const QUIET: Duration = Duration::from_millis(100);

/// 버퍼의 첫 바이트에서 시작하는 프레임에 대한 판단
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// 앞의 몇 바이트가 온전한 프레임이다
    Frame(usize),
    /// 더 받아야 안다. 프로토콜의 최대 길이를 넘으면 이것을 돌려주지 않아야 버퍼가 커지지 않는다
    More,
    /// 여기서 시작하는 프레임은 없다
    Bad,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    Frame(Vec<u8>),
    /// 프레임이 아니어서 버린 바이트
    Junk(Vec<u8>),
}

pub struct Framer {
    parse: fn(&[u8]) -> Step,
    buffer: Vec<u8>,
    /// 조용해져도 받다 만 프레임을 버리지 않는다. TCP 는 요청을 늦게 나눠 보낼 수 있다
    patient: bool,
}

impl Framer {
    pub fn new(ctx: &Context, parse: fn(&[u8]) -> Step) -> Self {
        Framer {
            parse,
            buffer: Vec::new(),
            patient: !matches!(ctx.endpoint(), Endpoint::Serial(_)),
        }
    }

    /// 다음 프레임이나 버린 바이트. 상대가 끊으면 `None`.
    pub async fn next<S: AsyncRead + Unpin + ?Sized>(&mut self, stream: &mut S) -> std::io::Result<Option<Item>> {
        let mut quiet = false;
        loop {
            if let Some(item) = self.take(quiet) {
                return Ok(Some(item));
            }
            let mut chunk = [0u8; 512];
            let size = if quiet || self.buffer.is_empty() {
                stream.read(&mut chunk).await?
            } else {
                match tokio::time::timeout(QUIET, stream.read(&mut chunk)).await {
                    Ok(size) => size?,
                    Err(_) => {
                        quiet = true;
                        continue;
                    }
                }
            };
            if size == 0 {
                return Ok(None);
            }
            quiet = false;
            self.buffer.extend_from_slice(&chunk[..size]);
        }
    }

    fn take(&mut self, quiet: bool) -> Option<Item> {
        for start in 0..self.buffer.len() {
            match (self.parse)(&self.buffer[start..]) {
                Step::Frame(size) if start == 0 => return Some(Item::Frame(self.drain(size))),
                Step::Frame(_) => return Some(Item::Junk(self.drain(start))),
                Step::Bad => {}
                // 잡음이 긴 프레임의 머리처럼 보일 수 있으니, 조용해지면 그 뒤에 온전한 프레임이 있는지 본다
                Step::More if quiet => {}
                Step::More if start == 0 => return None,
                Step::More => return Some(Item::Junk(self.drain(start))),
            }
        }
        let keep = self.buffer.is_empty() || (self.patient && (self.parse)(&self.buffer) == Step::More);
        (!keep).then(|| Item::Junk(self.drain(usize::MAX)))
    }

    fn drain(&mut self, size: usize) -> Vec<u8> {
        self.buffer.drain(..size.min(self.buffer.len())).collect()
    }
}

/// 버린 바이트를 프레임 로그에 남긴다.
pub fn log_junk(ctx: &Context, peer: &str, junk: &[u8]) {
    ctx.log(Record {
        peer: peer.into(),
        request: junk,
        problem: Some("malformed"),
        ..Record::default()
    });
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    /// 시험용 프레임: `#`, 길이, 내용, `!`
    fn parse(bytes: &[u8]) -> Step {
        match bytes {
            [b'#', size, rest @ ..] => match rest.get(usize::from(*size)) {
                Some(b'!') => Step::Frame(usize::from(*size) + 3),
                Some(_) => Step::Bad,
                None => Step::More,
            },
            [b'#'] => Step::More,
            _ => Step::Bad,
        }
    }

    fn framer(patient: bool) -> Framer {
        Framer {
            parse,
            buffer: Vec::new(),
            patient,
        }
    }

    #[tokio::test]
    async fn joined_and_split_frames_come_out_one_by_one() {
        let (mut near, mut far) = tokio::io::duplex(64);
        let mut framer = framer(true);
        near.write_all(b"#\x01a!#\x01b!#\x02c").await.unwrap();
        assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Frame(b"#\x01a!".to_vec())));
        assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Frame(b"#\x01b!".to_vec())));
        let late = tokio::spawn(async move {
            tokio::time::sleep(QUIET * 3).await;
            near.write_all(b"d!").await.unwrap();
            near
        });
        assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Frame(b"#\x02cd!".to_vec())));
        drop(late.await.unwrap());
        assert_eq!(framer.next(&mut far).await.unwrap(), None);
    }

    #[tokio::test]
    async fn noise_that_looks_like_a_long_frame_does_not_swallow_the_next_one() {
        for patient in [true, false] {
            let (mut near, mut far) = tokio::io::duplex(64);
            let mut framer = framer(patient);
            near.write_all(b"x#\x40#\x01a!").await.unwrap();
            assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Junk(b"x".to_vec())));
            assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Junk(b"#\x40".to_vec())));
            assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Frame(b"#\x01a!".to_vec())));
        }
    }

    #[tokio::test]
    async fn a_serial_line_forgets_an_unfinished_frame_when_it_goes_quiet() {
        let (mut near, mut far) = tokio::io::duplex(64);
        let mut framer = framer(false);
        near.write_all(b"#\x05ab").await.unwrap();
        assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Junk(b"#\x05ab".to_vec())));
        near.write_all(b"#\x01a!").await.unwrap();
        assert_eq!(framer.next(&mut far).await.unwrap(), Some(Item::Frame(b"#\x01a!".to_vec())));
    }
}
