//! 주국 쪽. 기기가 먼저 접속해 와서 로그인하고 보고하는 프로토콜에서, 그런 프레임에 뒤에서 답하며 접속을 지킨다.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use fieldmock_core::{Point, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, timeout};

use crate::client::{Failure, io};
use crate::protocol::dlt698::stream::{Look, Piece, Splitter};
use crate::protocol::transport::explain;
use crate::protocol::{dlt698, gdw1376, sl651};
use crate::workspace::DeviceConfig;

/// 요청하지 않은 프레임을 다루는 법
#[derive(Debug, PartialEq)]
pub enum Courtesy {
    /// 요청의 응답일 수 있다
    Pass,
    Ignore,
    Answer(Vec<u8>),
}

pub trait Master: Send + Sync {
    fn look(&self) -> fn(&[u8]) -> Look;
    /// 읽을 기기의 주소
    fn own(&self) -> Vec<u8>;
    /// 이 프레임을 보낸 기기의 주소
    fn sender(&self, frame: &[u8]) -> Option<Vec<u8>>;
    fn courtesy(&self, frame: &[u8]) -> Courtesy;
    /// 값이 있으면 쓰고 없으면 읽는 요청
    fn request(&self, point: &Point, value: Option<&Value>, id: u16) -> Result<Vec<u8>, String>;
    fn answers(&self, request: &[u8], frame: &[u8]) -> bool;
    fn value(&self, frame: &[u8], point: &Point) -> Result<Value, Failure>;
    /// 연결부터 맺으라는 응답이면 보낼 연결 요청
    fn association(&self, _reply: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn written(&self, _frame: &[u8]) -> Result<(), Failure> {
        Err(Failure::Unmapped)
    }
}

/// 이렇게 읽는 프로토콜이면 그 주국
pub fn of(device: &DeviceConfig) -> Result<Option<Arc<dyn Master>>, String> {
    Ok(Some(match device.protocol.as_str() {
        "dlt698" => Arc::new(dlt698::client::Reader::new(device)?),
        "gdw1376" => Arc::new(gdw1376::client::Reader::new(device)?),
        "sl651" => Arc::new(sl651::client::Reader::new(device)?),
        _ => return Ok(None),
    }))
}

/// 다른 기기를 기다리다 받은 접속. 그 기기를 읽을 때 쓴다
static PARKED: LazyLock<Mutex<HashMap<String, Parked>>> = LazyLock::new(Default::default);
const MOST_PARKED: usize = 200;

struct Parked {
    target: String,
    stream: DuplexStream,
    keeper: AbortHandle,
    since: Instant,
}

fn park(name: String, parked: Parked) {
    let mut all = PARKED.lock().unwrap();
    all.retain(|_, parked| !parked.keeper.is_finished());
    if all.len() >= MOST_PARKED {
        let oldest = all.iter().min_by_key(|(_, parked)| parked.since).map(|(name, _)| name.clone());
        oldest.and_then(|name| all.remove(&name));
    }
    all.insert(name, parked);
}

fn parked(name: &str) -> Option<DuplexStream> {
    let found = PARKED.lock().unwrap().remove(name)?;
    (!found.keeper.is_finished()).then_some(found.stream)
}

/// 주소마다 기다리는 클라이언트 수. 마지막이 떠나면 두었던 접속을 끊는다
static SEATS: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);

pub struct Seat(String);

impl Seat {
    pub fn take(target: &str) -> Self {
        *SEATS.lock().unwrap().entry(target.into()).or_default() += 1;
        Seat(target.into())
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut seats = SEATS.lock().unwrap();
        let Some(count) = seats.get_mut(&self.0) else { return };
        *count -= 1;
        if *count == 0 {
            seats.remove(&self.0);
            PARKED.lock().unwrap().retain(|_, parked| parked.target != self.0);
        }
    }
}

/// 이 앱이 기기를 기다리며 열어 둔 주소
static LISTENING: LazyLock<Mutex<HashSet<SocketAddr>>> = LazyLock::new(Default::default);

struct Listening(SocketAddr);

impl Drop for Listening {
    fn drop(&mut self) {
        LISTENING.lock().unwrap().remove(&self.0);
    }
}

pub fn key(target: &str, protocol: &str, station: &[u8]) -> String {
    format!("{target} {protocol} {station:02X?}")
}

/// 접속을 뒤에서 읽어 로그인, 심박, 보고에 답하고 나머지만 넘긴다
pub fn attend(stream: TcpStream, master: Arc<dyn Master>) -> DuplexStream {
    let splitter = Splitter::new(master.look());
    keep(stream, master, splitter, None).0
}

fn keep(mut stream: TcpStream, master: Arc<dyn Master>, mut splitter: Splitter, first: Option<Vec<u8>>) -> (DuplexStream, AbortHandle) {
    let (near, mut far) = duplex(1 << 16);
    let keeper = tokio::spawn(async move {
        let mut request = [0u8; 4096];
        let mut waiting = first;
        loop {
            if let Some(frame) = waiting.take() {
                let done = match master.courtesy(&frame) {
                    Courtesy::Pass => far.write_all(&frame).await,
                    Courtesy::Ignore => Ok(()),
                    Courtesy::Answer(reply) => stream.write_all(&reply).await,
                };
                if done.is_err() {
                    return;
                }
            }
            tokio::select! {
                piece = splitter.next(&mut stream) => match piece {
                    Ok(Piece::Frame(frame)) => waiting = Some(frame),
                    Ok(Piece::Junk(_)) => {}
                    Err(_) => return,
                },
                size = far.read(&mut request) => match size {
                    Ok(size @ 1..) if stream.write_all(&request[..size]).await.is_ok() => {}
                    _ => return,
                },
            }
        }
    });
    (near, keeper.abort_handle())
}

/// 기기가 접속해 오기를 `target` 에서 기다린다
pub async fn accept(target: &str, protocol: &str, master: Arc<dyn Master>, wait: Duration) -> Result<DuplexStream, Failure> {
    let own = key(target, protocol, &master.own());
    if let Some(stream) = parked(&own) {
        return Ok(stream);
    }
    let address = lookup_host(target).await.ok().and_then(|mut found| found.next());
    let address = address.ok_or_else(|| Failure::Io(format!("cannot find the server {target}")))?;
    let started = Instant::now();
    let waiting = async {
        let mut ours = false;
        let listener = loop {
            match TcpListener::bind(address).await {
                Ok(listener) => break listener,
                // 이 앱의 다른 클라이언트가 잠깐 기다리는 중일 수 있다
                Err(error) => {
                    ours |= LISTENING.lock().unwrap().contains(&address);
                    if error.kind() != ErrorKind::AddrInUse || !ours && started.elapsed() >= wait / 2 {
                        return Err(Failure::Io(explain(&error, address)));
                    }
                    sleep(Duration::from_millis(50)).await;
                    if let Some(stream) = parked(&own) {
                        return Ok(stream);
                    }
                }
            }
        };
        LISTENING.lock().unwrap().insert(address);
        let _listening = Listening(address);
        loop {
            let (mut stream, _) = listener.accept().await.map_err(io)?;
            let _ = stream.set_nodelay(true);
            let mut splitter = Splitter::new(master.look());
            let first = timeout(Duration::from_secs(1), async {
                loop {
                    if let Piece::Frame(frame) = splitter.next(&mut stream).await? {
                        return Ok::<_, std::io::Error>(frame);
                    }
                }
            });
            // 접속하자마자 로그인이나 보고가 온다
            let Ok(Ok(frame)) = first.await else { continue };
            let Some(sender) = master.sender(&frame) else { continue };
            let (stream, keeper) = keep(stream, master.clone(), splitter, Some(frame));
            let name = key(target, protocol, &sender);
            if name == own {
                return Ok(stream);
            }
            let parked = Parked {
                target: target.into(),
                stream,
                keeper,
                since: Instant::now(),
            };
            park(name, parked);
        }
    };
    timeout(wait, waiting)
        .await
        .unwrap_or_else(|_| Err(Failure::Io(format!("no device has connected to {target} yet"))))
}

pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    master: &dyn Master,
    request: &[u8],
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    let mut splitter = Splitter::new(master.look());
    let mut reply = ask(stream, &mut splitter, master, request).await?;
    if let Some(connect) = master.association(&reply) {
        ask(stream, &mut splitter, master, &connect).await?;
        reply = ask(stream, &mut splitter, master, request).await?;
    }
    received.clone_from(&reply);
    Ok(reply)
}

async fn ask(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    splitter: &mut Splitter,
    master: &dyn Master,
    request: &[u8],
) -> Result<Vec<u8>, Failure> {
    stream.write_all(request).await.map_err(io)?;
    loop {
        if let Piece::Frame(frame) = splitter.next(stream).await.map_err(io)?
            && master.answers(request, &frame)
        {
            return Ok(frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 프레임은 `<` 와 주소 한 바이트다
    struct Fake(u8);

    fn look(bytes: &[u8]) -> Look {
        match bytes {
            [b'<', _, ..] => Look::Frame(2),
            [b'<'] | [] => Look::More,
            _ => Look::Bad,
        }
    }

    impl Master for Fake {
        fn look(&self) -> fn(&[u8]) -> Look {
            look
        }
        fn own(&self) -> Vec<u8> {
            vec![self.0]
        }
        fn sender(&self, frame: &[u8]) -> Option<Vec<u8>> {
            Some(vec![frame[1]])
        }
        fn courtesy(&self, _: &[u8]) -> Courtesy {
            Courtesy::Ignore
        }
        fn request(&self, _: &Point, _: Option<&Value>, _: u16) -> Result<Vec<u8>, String> {
            Err(String::new())
        }
        fn answers(&self, _: &[u8], _: &[u8]) -> bool {
            false
        }
        fn value(&self, _: &[u8], _: &Point) -> Result<Value, Failure> {
            Err(Failure::Unmapped)
        }
    }

    async fn dial(target: &str, own: u8) -> TcpStream {
        loop {
            if let Ok(mut stream) = TcpStream::connect(target).await {
                stream.write_all(&[b'<', own]).await.unwrap();
                return stream;
            }
            sleep(Duration::from_millis(5)).await;
        }
    }

    fn free() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_connection_for_another_station_is_kept_until_it_dies_or_nobody_waits() {
        let target = free();
        let seat = Seat::take(&target);
        let wait = Duration::from_millis(400);
        let get = |own: u8| accept(&target, "fake", Arc::new(Fake(own)), wait);
        let (missed, mut other) = tokio::join!(get(1), dial(&target, 2));
        assert!(missed.is_err());
        assert!(get(2).await.is_ok(), "the parked connection is used");

        let (_, gone) = tokio::join!(get(1), dial(&target, 3));
        drop(gone);
        sleep(Duration::from_millis(50)).await;
        assert!(get(3).await.is_err(), "a dead connection is not handed out");

        let (_, mut left) = tokio::join!(get(1), dial(&target, 4));
        drop(seat);
        let mut byte = [0];
        for stream in [&mut other, &mut left] {
            let end = timeout(Duration::from_secs(1), stream.read(&mut byte)).await;
            assert!(matches!(end, Ok(Ok(0) | Err(_))), "the device learns that nobody waits");
        }
    }

    #[tokio::test]
    async fn two_waiting_clients_do_not_blame_another_program() {
        let target = free();
        let wait = Duration::from_millis(400);
        let get = |own: u8| accept(&target, "fake", Arc::new(Fake(own)), wait);
        let (first, second) = tokio::join!(get(1), get(2));
        for result in [first, second] {
            let Err(Failure::Io(reason)) = result else {
                panic!("nothing connected")
            };
            assert!(reason.starts_with("no device has connected"), "{reason}");
        }
    }
}
