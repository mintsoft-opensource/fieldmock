//! 프로토콜이 함께 쓰는 입출력. 포트를 여는 방식과 오류 문구, 접속 수 제한을 한곳에 둔다.

use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context as TaskContext, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_serial::{DataBits, Parity, SerialPortBuilderExt, SerialStream, StopBits};

use super::{Context, Endpoint, Field, Running};
use crate::frames::now;
use crate::workspace::DeviceConfig;

pub const MAX_CONNECTIONS: usize = 256;

/// 지금 열려 있는 접속과 접속한 때. 연 포트의 주소는 이 프로세스에서 하나뿐이다.
static OPEN: Mutex<BTreeMap<(SocketAddr, SocketAddr), u64>> = Mutex::new(BTreeMap::new());

fn open() -> MutexGuard<'static, BTreeMap<(SocketAddr, SocketAddr), u64>> {
    OPEN.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// 접속이 끝나거나 서버가 멈추면 목록에서 빠지게 한다
struct Connection((SocketAddr, SocketAddr));

impl Connection {
    fn new(server: SocketAddr, peer: SocketAddr) -> Self {
        open().insert((server, peer), now());
        Connection((server, peer))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        open().remove(&self.0);
    }
}

pub fn connections(server: SocketAddr) -> Vec<(String, u64)> {
    let open = open();
    let own = open.iter().filter(|((address, _), _)| *address == server);
    own.map(|((_, peer), since)| (peer.to_string(), *since)).collect()
}

/// TCP 접속이나 직렬 포트. 직렬 프로토콜은 이것 위에 만들어 두 가지로 모두 돈다.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// UDP 를 접속처럼 쓴다. 한 번 쓴 것이 데이터그램 하나로 나가고, 받은 데이터그램은 이어서 읽는다.
pub struct Datagrams {
    socket: UdpSocket,
    waiting: std::io::Cursor<Vec<u8>>,
}

impl Datagrams {
    pub async fn connect(address: SocketAddr) -> std::io::Result<Self> {
        let any: SocketAddr = if address.is_ipv4() {
            ([0, 0, 0, 0], 0).into()
        } else {
            ([0u16; 8], 0).into()
        };
        Self::between(any, address).await
    }

    /// 이쪽 주소를 정해 연다
    pub async fn between(own: SocketAddr, address: SocketAddr) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(own).await?;
        socket.connect(address).await?;
        Ok(Datagrams {
            socket,
            waiting: Default::default(),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

impl AsyncRead for Datagrams {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut TaskContext, out: &mut ReadBuf) -> Poll<std::io::Result<()>> {
        if self.waiting.position() >= self.waiting.get_ref().len() as u64 {
            let mut buffer = vec![0; 65536];
            let mut datagram = ReadBuf::new(&mut buffer);
            ready!(self.socket.poll_recv(cx, &mut datagram))?;
            let size = datagram.filled().len();
            buffer.truncate(size);
            self.waiting = std::io::Cursor::new(buffer);
        }
        Pin::new(&mut self.waiting).poll_read(cx, out)
    }
}

impl AsyncWrite for Datagrams {
    fn poll_write(self: Pin<&mut Self>, cx: &mut TaskContext, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        self.socket.poll_send(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut TaskContext) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut TaskContext) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

pub fn explain(error: &std::io::Error, address: SocketAddr) -> String {
    match error.kind() {
        std::io::ErrorKind::AddrInUse => format!("port {} is already in use by another program", address.port()),
        std::io::ErrorKind::PermissionDenied => format!(
            "port {} needs administrator rights; use a port above 1023 such as 5020",
            address.port()
        ),
        std::io::ErrorKind::AddrNotAvailable => format!("this computer has no address {}", address.ip()),
        _ => format!("cannot open {address}: {error}"),
    }
}

/// TCP 포트를 열고 접속마다 `serve` 를 돌린다. 접속은 `MAX_CONNECTIONS` 개까지 받는다.
pub async fn listen<F, Fut>(address: SocketAddr, serve: F) -> Result<Running, String>
where
    F: Fn(TcpStream, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = std::io::Result<()>> + Send + 'static,
{
    let listener = TcpListener::bind(address).await.map_err(|error| explain(&error, address))?;
    Ok(Running::new(tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                        let _ = stream.set_nodelay(true);
                        let connection = Connection::new(address, peer);
                        let serving = serve(stream, peer);
                        connections.spawn(async move {
                            let _held = (slot, connection);
                            let _ = serving.await;
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                Some(_) = connections.join_next() => {}
            }
        }
    })))
}

pub async fn bind_udp(address: SocketAddr) -> Result<UdpSocket, String> {
    UdpSocket::bind(address).await.map_err(|error| explain(&error, address))
}

/// 기기 설정(`serial`, `baud`, `dataBits`, `parity`, `stopBits`)대로 직렬 포트를 연다.
/// 같은 포트를 같은 설정으로 여는지 가리는 이름. 적지 않은 값은 `open_serial` 의 기본값이다
pub fn serial_key(device: &DeviceConfig) -> String {
    let number = |key, default| device.number(key).unwrap_or(default) as u32;
    let parity = device.text("parity").filter(|parity| ["even", "odd"].contains(parity));
    format!(
        "{} {} {} {} {}",
        device.text("serial").unwrap_or_default(),
        number("baud", 9600.0),
        if number("dataBits", 8.0) == 7 { 7 } else { 8 },
        parity.unwrap_or("none"),
        if number("stopBits", 1.0) == 2 { 2 } else { 1 },
    )
}

pub fn open_serial(device: &DeviceConfig) -> Result<SerialStream, String> {
    let path = device.text("serial").ok_or("choose a serial port")?;
    let baud = device.number("baud").unwrap_or(9600.0) as u32;
    let data_bits = match device.number("dataBits").unwrap_or(8.0) as u8 {
        7 => DataBits::Seven,
        _ => DataBits::Eight,
    };
    let parity = match device.text("parity").unwrap_or("none") {
        "even" => Parity::Even,
        "odd" => Parity::Odd,
        _ => Parity::None,
    };
    let stop_bits = match device.number("stopBits").unwrap_or(1.0) as u8 {
        2 => StopBits::Two,
        _ => StopBits::One,
    };
    tokio_serial::new(path, baud)
        .data_bits(data_bits)
        .parity(parity)
        .stop_bits(stop_bits)
        .open_native_async()
        .map_err(|error| format!("cannot open serial port {path}: {error}"))
}

/// 직렬 프로토콜의 서버. 끝점이 직렬 포트면 그 포트 하나에서, TCP 면 접속마다 `serve` 를 돌린다.
/// `serve` 의 두 번째 인자는 프레임 로그에 남길 상대 이름이다.
pub async fn serve_stream<F, Fut>(ctx: &Context, serve: F) -> Result<Running, String>
where
    F: Fn(Box<dyn Stream>, String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = std::io::Result<()>> + Send + 'static,
{
    match ctx.endpoint().clone() {
        Endpoint::Tcp(address) => listen(address, move |stream, peer| serve(Box::new(stream), peer.to_string())).await,
        Endpoint::Serial(path) => {
            let device = ctx.devices().into_iter().next().ok_or("no device uses this serial port")?;
            let mut port = Some(open_serial(&device)?);
            Ok(Running::new(tokio::spawn(async move {
                loop {
                    // 케이블이 빠졌다 꽂히면 다시 연다
                    if let Some(port) = port.take().or_else(|| open_serial(&device).ok()) {
                        let _ = serve(Box::new(port), path.clone()).await;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            })))
        }
        other => Err(format!("a serial protocol cannot run on {other}")),
    }
}

/// 직렬 포트 설정 칸
pub fn serial_fields() -> Vec<Field> {
    vec![
        Field::text("serial", "Serial port", "")
            .help("COM3 or /dev/ttyUSB0 (Raspberry Pi: /dev/serial0). Leave empty to listen on TCP instead"),
        Field::select(
            "baud",
            "Baud rate",
            &["9600", "1200", "2400", "4800", "19200", "38400", "57600", "115200"],
        ),
        Field::select("dataBits", "Data bits", &["8", "7"]),
        Field::select("parity", "Parity", &["none", "even", "odd"]),
        Field::select("stopBits", "Stop bits", &["1", "2"]),
    ]
}
