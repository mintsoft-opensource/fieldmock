//! 요청하지 않아도 주기마다 프레임을 보내는 기기에서 가장 새 프레임을 고른다.

use std::ops::Range;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::{Instant, timeout};

use crate::client::{Failure, io, mismatch};

/// 이만큼 받고도 프레임이 없으면 다른 기기다
const MAX_REST: usize = 1 << 16;
/// 읽지 않은 동안 이쪽 소켓에 쌓아 둘 바이트. 이보다 쌓이면 보내는 쪽이 멈춰 옛 값이 온다
const MAX_WAITING: f64 = 65536.0;

#[derive(Default)]
pub struct Feed {
    rest: Vec<u8>,
    /// 마지막으로 받은 온전한 프레임과 받은 때
    last: Option<(Vec<u8>, Instant)>,
    used: Option<Instant>,
    /// 읽기 시작한 때나 마지막으로 바이트를 받은 때
    heard: Option<Instant>,
    /// 쌓여 있던 것은 버리고 새로 오는 프레임을 기다린다
    renew: bool,
}

impl Feed {
    /// 오래 읽지 않아 새로 접속해야 하는가
    pub fn is_stale(&self, every: Duration, size: usize) -> bool {
        let limit = (every.as_secs_f64() * MAX_WAITING / size.max(1) as f64).min((every.as_secs_f64() * 2.0).max(30.0));
        self.used.is_some_and(|used| used.elapsed().as_secs_f64() > limit)
    }

    /// 접속한 뒤로 `limit` 동안 아무것도 오지 않았는가
    pub fn is_silent(&self, limit: Duration) -> bool {
        self.heard.is_none_or(|heard| heard.elapsed() > limit)
    }

    /// 그사이 다른 클라이언트가 읽어 갔으면 덜 받은 프레임의 나머지는 오지 않는다
    pub fn cut(&mut self) {
        self.rest.clear();
    }

    /// 값을 쓴 뒤에는 그 전에 받은 프레임을 쓰지 않는다
    pub fn forget(&mut self) {
        self.last = None;
        self.renew = true;
    }

    /// 쌓인 것을 모두 읽고 마지막 프레임을 돌려준다. `every` 안에 받은 것이 있으면 다음 것을 기다리지 않는다.
    pub async fn latest(
        &mut self,
        stream: &mut (impl AsyncRead + Unpin),
        every: Duration,
        find: impl Fn(&[u8]) -> Option<Range<usize>>,
    ) -> Result<Vec<u8>, Failure> {
        self.used = Some(Instant::now());
        self.heard = self.heard.or(self.used);
        loop {
            while let Some(range) = find(&self.rest) {
                self.last = Some((self.rest[range.clone()].to_vec(), Instant::now()));
                self.rest.drain(..range.end);
            }
            if self.rest.len() > MAX_REST {
                return Err(mismatch());
            }
            let renew = self.renew;
            let read = stream.read_buf(&mut self.rest);
            let count = match &self.last {
                _ if renew => match timeout(Duration::ZERO, read).await {
                    Ok(count) => count,
                    Err(_) => {
                        self.forget();
                        self.renew = false;
                        continue;
                    }
                },
                Some((frame, at)) if at.elapsed() < every => match timeout(Duration::ZERO, read).await {
                    Ok(count) => count,
                    Err(_) => return Ok(frame.clone()),
                },
                _ => read.await,
            };
            if count.map_err(io)? == 0 {
                return Err(Failure::Io("the connection was closed".into()));
            }
            self.heard = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    /// 테스트의 프레임은 `<` 다음 두 바이트다
    fn find(bytes: &[u8]) -> Option<Range<usize>> {
        let start = bytes.iter().position(|byte| *byte == b'<')?;
        (bytes.len() >= start + 3).then_some(start..start + 3)
    }

    #[tokio::test]
    async fn the_newest_whole_frame_wins() {
        let (mut far, mut near) = tokio::io::duplex(1024);
        let mut feed = Feed::default();
        let every = Duration::from_secs(1);
        far.write_all(b"1<aa<bb<c").await.unwrap();
        assert_eq!(feed.latest(&mut near, every, find).await, Ok(b"<bb".to_vec()));
        // 새 프레임이 올 때가 아니면 기다리지 않고, 잘린 프레임은 이어 붙인다
        assert_eq!(feed.latest(&mut near, every, find).await, Ok(b"<bb".to_vec()));
        far.write_all(b"d").await.unwrap();
        assert_eq!(feed.latest(&mut near, every, find).await, Ok(b"<cd".to_vec()));
        feed.forget();
        let wait = Duration::from_millis(100);
        assert!(timeout(wait, feed.latest(&mut near, every, find)).await.is_err());
        // 쓰기 전에 와 있던 프레임도 옛 값이다
        feed.forget();
        far.write_all(b"<ee<ff").await.unwrap();
        assert!(timeout(wait, feed.latest(&mut near, every, find)).await.is_err());
        far.write_all(b"<gg").await.unwrap();
        assert_eq!(feed.latest(&mut near, every, find).await, Ok(b"<gg".to_vec()));
        assert!(!feed.is_stale(every, 3));
        feed.used = Instant::now().checked_sub(Duration::from_secs(50));
        assert!(feed.is_stale(every, 3) && !feed.is_stale(Duration::from_secs(60), 3));
        feed.used = Some(Instant::now());
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(feed.is_stale(Duration::from_millis(1), 1 << 16));
        drop(far);
        assert!(matches!(feed.latest(&mut near, every, find).await, Err(Failure::Io(_))));
    }
}
