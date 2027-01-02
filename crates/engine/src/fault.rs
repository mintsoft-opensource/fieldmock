//! 장애 재현. 실행 중인 기기가 받은 요청을 늦추거나, 답하지 않거나, 거절하거나, 접속을 끊는다.

use std::io::{Error, ErrorKind, Result as Io};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use tokio::time::Instant;

const MAX_DELAY: f64 = 60.0;
/// 늦추고 있는 응답의 한도
const MAX_LATE: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// 늦게 답한다
    Delay,
    /// 답하지 않는다
    Silent,
    /// 프로토콜의 오류로 답한다
    Refuse,
    /// 접속을 끊는다
    Close,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Delay, Kind::Silent, Kind::Refuse, Kind::Close];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Delay => "delay",
            Kind::Silent => "silent",
            Kind::Refuse => "refuse",
            Kind::Close => "close",
        }
    }
}

/// 요청이 하려는 일. 접속과 로그인처럼 값을 다루지 않는 요청에는 장애를 걸지 않는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    #[default]
    Both,
    Read,
    Write,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fault {
    pub kind: Kind,
    /// 늦은 응답이 기다리는 시간
    #[serde(default = "three")]
    pub seconds: f64,
    /// Modbus 오류 응답의 예외 코드
    #[serde(default = "four")]
    pub code: u8,
    /// 장애가 나는 요청의 비율
    #[serde(default = "hundred")]
    pub percent: u8,
    #[serde(default)]
    pub scope: Scope,
}

fn three() -> f64 {
    3.0
}

fn four() -> u8 {
    4
}

fn hundred() -> u8 {
    100
}

impl Fault {
    pub fn check(&self) -> Result<(), String> {
        if !(0.1..=MAX_DELAY).contains(&self.seconds) {
            return Err("the delay must be 0.1 to 60 seconds".into());
        }
        if !(1..=100).contains(&self.percent) {
            return Err("the share of requests must be 1 to 100 percent".into());
        }
        if !(1..=11).contains(&self.code) {
            return Err("the exception code must be 1 to 11".into());
        }
        Ok(())
    }

    pub fn roll(&self, want: Option<Want>) -> Act {
        let wanted = match want {
            None => false,
            Some(Want::Read) => self.scope != Scope::Write,
            Some(Want::Write) => self.scope != Scope::Read,
        };
        if !wanted || rand::rng().random_range(0..100) >= self.percent {
            return Act::Pass;
        }
        match self.kind {
            Kind::Delay => Act::Delay(Duration::from_secs_f64(self.seconds)),
            Kind::Silent => Act::Silent,
            Kind::Refuse => Act::Refuse(self.code),
            Kind::Close => Act::Close,
        }
    }
}

/// 요청 하나에 일어나는 일. 답을 보낼 때 `send` 가 그대로 한다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub enum Act {
    #[default]
    Pass,
    Delay(Duration),
    Silent,
    Refuse(u8),
    Close,
}

impl Act {
    pub fn kind(self) -> Option<Kind> {
        Some(match self {
            Act::Pass => return None,
            Act::Delay(_) => Kind::Delay,
            Act::Silent => Kind::Silent,
            Act::Refuse(_) => Kind::Refuse,
            Act::Close => Kind::Close,
        })
    }

    /// 요청을 받아들이지 않는지. 쓰기라면 값을 바꾸지 않는다
    pub fn rejects(self) -> bool {
        matches!(self, Act::Refuse(_) | Act::Close)
    }

    /// 답이 나가지 않는지
    pub fn mutes(self) -> bool {
        matches!(self, Act::Silent | Act::Close)
    }

    /// 답을 보내도 되면 참. 늦출 시간은 여기서 기다리고, 끊어야 하면 오류를 낸다
    pub async fn ready(self) -> Io<bool> {
        match self {
            Act::Pass | Act::Refuse(_) => Ok(true),
            Act::Delay(wait) => {
                tokio::time::sleep(wait).await;
                Ok(true)
            }
            Act::Silent => Ok(false),
            Act::Close => Err(Error::from(ErrorKind::ConnectionAborted)),
        }
    }

    pub async fn send<W: AsyncWrite + Unpin + ?Sized>(self, stream: &mut W, bytes: &[u8]) -> Io<()> {
        if self.ready().await? {
            stream.write_all(bytes).await?;
        }
        Ok(())
    }
}

/// 한 선을 나눠 쓰는 기기들의 늦은 답. 기다리는 동안에도 다른 기기는 제때 답한다.
#[derive(Default)]
pub struct Later(Vec<(Instant, Vec<u8>)>);

impl Later {
    pub async fn send<W: AsyncWrite + Unpin + ?Sized>(&mut self, act: Act, stream: &mut W, bytes: Vec<u8>) -> Io<()> {
        let Act::Delay(wait) = act else {
            return act.send(stream, &bytes).await;
        };
        if self.0.len() < MAX_LATE {
            self.0.push((Instant::now() + wait, bytes));
        }
        Ok(())
    }

    /// 보낼 때가 된 답 하나. 없으면 끝나지 않는다. 중간에 그만두어도 답을 잃지 않는다
    pub async fn due(&mut self) -> Vec<u8> {
        let first = self.0.iter().enumerate().min_by_key(|(_, (when, _))| *when);
        let Some((at, when)) = first.map(|(at, (when, _))| (at, *when)) else {
            return std::future::pending().await;
        };
        tokio::time::sleep_until(when).await;
        self.0.remove(at).1
    }
}

/// UDP 소켓으로 답을 보낸다. 늦추는 답이 다른 상대의 답을 막지 않게 따로 기다리고, 서버가 멈추면 함께 버려진다.
pub struct Mailer {
    socket: Arc<UdpSocket>,
    late: JoinSet<()>,
}

impl Mailer {
    pub fn new(socket: &Arc<UdpSocket>) -> Self {
        Mailer {
            socket: socket.clone(),
            late: JoinSet::new(),
        }
    }

    pub async fn send(&mut self, act: Act, bytes: Vec<u8>, peer: SocketAddr) {
        while self.late.try_join_next().is_some() {}
        match act {
            Act::Silent | Act::Close => {}
            Act::Pass | Act::Refuse(_) => {
                let _ = self.socket.send_to(&bytes, peer).await;
            }
            Act::Delay(wait) if self.late.len() < MAX_LATE => {
                let socket = self.socket.clone();
                self.late.spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = socket.send_to(&bytes, peer).await;
                });
            }
            Act::Delay(_) => {}
        }
    }
}

/// 설정한 종류가 이 기기에서 되는지
pub fn allowed(kinds: &[Kind], fault: &Fault) -> Result<(), String> {
    if kinds.contains(&fault.kind) {
        return Ok(());
    }
    let names: Vec<_> = kinds.iter().map(|kind| kind.name()).collect();
    Err(format!(
        "this device cannot do the fault {}; it can do: {}",
        fault.kind.name(),
        if names.is_empty() { "none".into() } else { names.join(", ") }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(kind: Kind) -> Fault {
        Fault {
            kind,
            seconds: 3.0,
            code: 4,
            percent: 100,
            scope: Scope::Both,
        }
    }

    #[test]
    fn a_fault_only_touches_the_requests_it_names() {
        let silent = fault(Kind::Silent);
        assert_eq!(silent.roll(Some(Want::Read)), Act::Silent);
        assert_eq!(silent.roll(None), Act::Pass);
        let writes = Fault {
            scope: Scope::Write,
            ..silent
        };
        assert_eq!(writes.roll(Some(Want::Read)), Act::Pass);
        assert_eq!(writes.roll(Some(Want::Write)), Act::Silent);
    }

    #[test]
    fn a_share_of_the_requests_goes_wrong() {
        let some = Fault {
            percent: 30,
            ..fault(Kind::Refuse)
        };
        let hit = (0..10_000).filter(|_| some.roll(Some(Want::Read)) != Act::Pass).count();
        assert!((2500..3500).contains(&hit), "{hit}");
    }

    #[test]
    fn settings_out_of_range_are_refused() {
        let base = fault(Kind::Delay);
        assert!(base.check().is_ok());
        assert!(
            Fault {
                seconds: 0.0,
                ..base.clone()
            }
            .check()
            .is_err()
        );
        assert!(
            Fault {
                seconds: f64::NAN,
                ..base.clone()
            }
            .check()
            .is_err()
        );
        assert!(
            Fault {
                percent: 0,
                ..base.clone()
            }
            .check()
            .is_err()
        );
        assert!(Fault { code: 0, ..base }.check().is_err());
    }
}
