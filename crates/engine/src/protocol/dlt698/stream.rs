//! 바이트 흐름에서 프레임을 잘라 낸다. DL/T 698.45, Q/GDW 1376.1, SL 651 이 함께 쓴다.

use std::io::{Error, ErrorKind, Result};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::{Instant, timeout_at};

/// 버퍼 맨 앞을 본 결과
#[derive(Debug, PartialEq, Eq)]
pub enum Look {
    More,
    /// 이 바이트에서는 프레임이 시작하지 않는다
    Bad,
    Frame(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    Frame(Vec<u8>),
    /// 프레임이 아닌 바이트. 로그에만 남긴다
    Junk(Vec<u8>),
}

/// 덜 온 프레임의 나머지를 기다리는 시간. 지나면 첫 바이트를 버리고 다시 맞춘다.
const PATIENCE: Duration = Duration::from_secs(3);

pub struct Splitter {
    look: fn(&[u8]) -> Look,
    buffer: Vec<u8>,
    heard: Instant,
}

impl Splitter {
    /// `look` 은 프로토콜의 최대 길이를 넘는 프레임에 `More` 를 돌려주지 않아야 한다. 그래야 버퍼가 자라지 않는다.
    pub fn new(look: fn(&[u8]) -> Look) -> Self {
        Splitter {
            look,
            buffer: Vec::new(),
            heard: Instant::now(),
        }
    }

    fn cut(&mut self) -> Option<Piece> {
        let mut skipped = 0;
        let mut found = None;
        while let Some(rest) = self.buffer.get(skipped..).filter(|rest| !rest.is_empty()) {
            match (self.look)(rest) {
                Look::Bad => skipped += 1,
                Look::More => break,
                Look::Frame(length) => {
                    found = Some(length.clamp(1, rest.len()));
                    break;
                }
            }
        }
        if skipped > 0 {
            return Some(Piece::Junk(self.buffer.drain(..skipped).collect()));
        }
        Some(Piece::Frame(self.buffer.drain(..found?).collect()))
    }

    /// 다음 조각. 상태가 모두 `self` 에 있어 기다리다 취소해도 바이트를 잃지 않는다.
    pub async fn next<S: AsyncRead + Unpin + ?Sized>(&mut self, stream: &mut S) -> Result<Piece> {
        loop {
            if let Some(piece) = self.cut() {
                return Ok(piece);
            }
            let mut chunk = [0u8; 2048];
            let read = if self.buffer.is_empty() {
                stream.read(&mut chunk).await?
            } else {
                match timeout_at(self.heard + PATIENCE, stream.read(&mut chunk)).await {
                    Ok(read) => read?,
                    Err(_) => return Ok(Piece::Junk(self.buffer.drain(..1).collect())),
                }
            };
            if read == 0 {
                return Err(Error::from(ErrorKind::UnexpectedEof));
            }
            self.heard = Instant::now();
            self.buffer.extend_from_slice(chunk.get(..read).unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    /// `7E 길이 …` 꼴의 작은 형식
    fn look(bytes: &[u8]) -> Look {
        match bytes {
            [0x7e] => Look::More,
            [0x7e, length, rest @ ..] if rest.len() < usize::from(*length) => Look::More,
            [0x7e, length, ..] => Look::Frame(usize::from(*length) + 2),
            _ => Look::Bad,
        }
    }

    #[tokio::test]
    async fn frames_survive_noise_splits_and_joins() {
        let (mut ours, mut theirs) = tokio::io::duplex(64);
        let mut splitter = Splitter::new(look);
        theirs.write_all(&[1, 2, 0x7e, 2, 9]).await.unwrap();
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Junk(vec![1, 2]));
        theirs.write_all(&[8, 0x7e, 0]).await.unwrap();
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Frame(vec![0x7e, 2, 9, 8]));
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Frame(vec![0x7e, 0]));
        drop(theirs);
        assert!(splitter.next(&mut ours).await.is_err());
    }

    #[tokio::test]
    async fn an_unfinished_frame_does_not_block_the_next_one() {
        let (mut ours, mut theirs) = tokio::io::duplex(64);
        let mut splitter = Splitter::new(look);
        theirs.write_all(&[0x7e, 200, 0x7e, 1, 5]).await.unwrap();
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Junk(vec![0x7e]));
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Junk(vec![200]));
        assert_eq!(splitter.next(&mut ours).await.unwrap(), Piece::Frame(vec![0x7e, 1, 5]));
    }
}
