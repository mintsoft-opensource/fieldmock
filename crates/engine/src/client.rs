use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use fieldmock_core::codec::{decode_with, encode_with};
use fieldmock_core::{Area, ByteSlot, DataType, Order, Point, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

use crate::bank::Slot;
use crate::feed::Feed;
use crate::master::{self, Master};
use crate::protocol::ads::client as ads;
use crate::protocol::bacnet::client as bacnet;
use crate::protocol::cjt188::client as cjt188;
use crate::protocol::coap::client as coap;
use crate::protocol::custom::client as custom;
use crate::protocol::dds::client as dds;
use crate::protocol::dlt645::{bcd, client as dlt645};
use crate::protocol::dnp3::client as dnp3;
use crate::protocol::enip::client as enip;
use crate::protocol::fins::client as fins;
use crate::protocol::focas::client as focas;
use crate::protocol::gb28181::client as gb28181;
use crate::protocol::http::client as http;
use crate::protocol::iec104::client as iec104;
use crate::protocol::iec61850::client as mms;
use crate::protocol::mc::client as mc;
use crate::protocol::mewtocol::client as mewtocol;
use crate::protocol::modbus::{ascii, rtu};
use crate::protocol::mqtt::reader as mqtt;
use crate::protocol::mtconnect::client as mtconnect;
use crate::protocol::opcua::client as opcua;
use crate::protocol::openprotocol::client as openprotocol;
use crate::protocol::s7::client as s7;
use crate::protocol::sparkplug::client as sparkplug;
use crate::protocol::toledo::client as toledo;
use crate::protocol::transport::{Datagrams, Stream, explain, open_serial, serial_key};
use crate::workspace::DeviceConfig;

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// 프로토콜이 정한 오류 코드
    Exception(u16),
    /// HTTP 와 CoAP 처럼 적는 법이 정해진 상태 코드
    Status(String),
    /// 읽는 쪽 맵의 주소가 기기에 없다. 통신 없이 값 저장소로 비교할 때 쓴다.
    Unmapped,
    /// 기기에 있는 값의 크기나 타입이 맵과 다르다
    WrongType,
    Timeout,
    Io(String),
}

#[derive(Default)]
struct Port {
    stream: Mutex<Option<Box<dyn Stream>>>,
    /// 마지막으로 읽은 클라이언트
    reader: AtomicU64,
}
type Line = Arc<Port>;

/// 직렬 포트와 UDP 를 받는 포트는 한 번만 열 수 있어, 같은 포트를 같은 설정으로 쓰는 클라이언트는 연결을 나눠 쓴다
static PORTS: LazyLock<std::sync::Mutex<HashMap<String, Weak<Port>>>> = LazyLock::new(Default::default);

fn shared(key: String) -> Line {
    let mut ports = PORTS.lock().unwrap();
    ports.retain(|_, line| line.strong_count() > 0);
    let line = ports.get(&key).and_then(Weak::upgrade).unwrap_or_default();
    ports.insert(key, Arc::downgrade(&line));
    line
}

enum Target {
    Tcp(SocketAddr),
    Udp(SocketAddr),
    /// 기기가 접속해 오기를 기다리는 이쪽 주소
    Listen(String),
    /// 설정에 적힌 DDS 도메인이나 GB/T 28181 의 플랫폼 주소
    Place(Box<DeviceConfig>, String),
    /// 포트와 통신 속도 등은 기기 설정의 직렬 칸에 있다
    Serial(Box<DeviceConfig>),
}

impl Target {
    fn address(&self) -> Option<SocketAddr> {
        match self {
            Target::Tcp(address) | Target::Udp(address) => Some(*address),
            Target::Listen(_) | Target::Place(..) | Target::Serial(_) => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Wire {
    ModbusTcp,
    ModbusRtu,
    ModbusAscii,
    S7,
    Mc {
        ascii: bool,
    },
    Fins,
    Mewtocol,
    Ads {
        net_id: [u8; 6],
        port: u16,
    },
    Enip,
    Bacnet,
    OpcUa,
    Iec104 {
        common: u16,
    },
    Mqtt {
        plain: bool,
    },
    Focas,
    OpenProtocol,
    Dds,
    Gb28181,
    /// 노드의 이름은 `Client::place` 에 있다
    Sparkplug,
    Http,
    Coap {
        plain: bool,
    },
    Dnp3 {
        address: u16,
    },
    /// 주소는 보내는 순서(낮은 자리부터)다
    Dlt645 {
        address: [u8; 6],
        password: [u8; 4],
    },
    Cjt188 {
        address: [u8; 7],
        kind: u8,
    },
    Iec61850,
    MtConnect,
    /// 배치는 `Client::frame` 에 있다
    Custom,
    Toledo,
    /// 요청과 응답은 `Client::master` 가 만들고 푼다
    Master,
}

impl Wire {
    /// 계량기 주소가 있는 프로토콜. 주소는 기기를 저장할 때 검사한다
    fn meter(device: &DeviceConfig) -> Self {
        let address = |size| bcd::address(device, size).unwrap_or_else(|_| vec![0; size]);
        if device.protocol == "cjt188" {
            return Wire::Cjt188 {
                address: address(7).try_into().unwrap_or_default(),
                kind: cjt188::kind(device),
            };
        }
        Wire::Dlt645 {
            address: address(6).try_into().unwrap_or_default(),
            password: dlt645::password(device).unwrap_or_default(),
        }
    }
}

/// OPC UA 채널을 새로 고치지 않고 쓸 시간. 서버가 줄일 수 있다
const CHANNEL_LIFE: Duration = Duration::from_secs(3600);

/// 윈도우는 닫힌 포트에 2초쯤 거듭 접속해 본 뒤에야 거절을 알린다. 그 전에 그만두면 꺼진 서버가 답이 없는 서버로 보인다
const REFUSAL: Duration = Duration::from_millis(if cfg!(windows) { 1500 } else { 0 });

/// 주기 전송의 다음 프레임을 기다리는 가장 긴 시간
const LONGEST_FLOW: Duration = Duration::from_secs(10);
pub(crate) const NOT_TAKEN: &str = "the device did not take the value";
/// 거절한 것인지 아직 알리지 않은 것인지 알 수 없다
pub(crate) const UNCONFIRMED: &str = "the value was sent, but the device has not reported it back";

/// 사용자 정의 프레임은 쓸 때 통째로 보내므로, 같은 기기에 쓰는 클라이언트들이 차례를 지키고 최근에 쓴 것을 나눈다
struct Wrote {
    slot: Slot,
    cells: Vec<u16>,
    /// 그때의 본문 길이. 맵을 고쳐 달라지면 자리도 믿을 수 없다
    body: usize,
    at: Instant,
}
type Written = Mutex<Vec<Wrote>>;
type Writers = HashMap<(SocketAddr, bool), Weak<Written>>;
static WRITES: LazyLock<std::sync::Mutex<Writers>> = LazyLock::new(Default::default);

pub struct Client {
    target: Target,
    wire: Wire,
    unit: u8,
    wait: Duration,
    /// 포트를 나눠 쓰는 클라이언트를 구별한다
    id: u64,
    line: Line,
    /// 접속해 있으면 이쪽 소켓의 주소나 직렬 포트
    local: Option<String>,
    transaction: u16,
    /// FINS 에서만 쓴다
    nodes: fins::Nodes,
    /// EtherNet/IP 의 세션 번호
    session: u32,
    channel: opcua::Session,
    life: Duration,
    runtime: Option<tokio::runtime::Handle>,
    /// MQTT 브로커에 접속할 이름과 비밀번호
    login: crate::protocol::mqtt::codec::Connect,
    place: Option<sparkplug::Place>,
    /// IEC 61850 의 논리 장치 이름 앞에 붙는 IED 이름
    ied: String,
    frame: Option<custom::Frame>,
    writes: Arc<Written>,
    /// 기기의 접속을 기다리는 동안 자리를 지킨다
    seat: Option<master::Seat>,
    scale: Option<toledo::Scale>,
    feed: Feed,
    master: Option<Arc<dyn Master>>,
    /// `Listen` 에서 기다리는 기기의 프로토콜
    protocol: String,
    /// 태그마다 기기에서 받은 번호. ADS 는 핸들, EtherNet/IP 는 타입이고 접속이 끊기면 버린다
    tags: HashMap<String, u32>,
    /// MQTT 로 쓴 값. 기기가 같은 값을 알려 와야 쓴 것이다
    wanted: Option<(Point, Vec<u16>)>,
    /// 값을 읽고 쓰기 전에 번호를 얻느라 주고받은 바이트
    pub earlier: Vec<(Vec<u8>, Vec<u8>)>,
    /// 마지막으로 보낸 요청과 받은 응답의 원시 바이트
    pub sent: Vec<u8>,
    pub received: Vec<u8>,
}

impl Client {
    pub fn new(address: SocketAddr, unit: u8, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::ModbusTcp, unit, wait, Line::default())
    }

    pub fn rtu_over_tcp(address: SocketAddr, unit: u8, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::ModbusRtu, unit, wait, Line::default())
    }

    pub fn s7(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::S7, 0, wait, Line::default())
    }

    pub fn ascii_over_tcp(address: SocketAddr, unit: u8, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::ModbusAscii, unit, wait, Line::default())
    }

    pub fn mewtocol_over_tcp(address: SocketAddr, station: u8, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Mewtocol, station, wait, Line::default())
    }

    /// `port` 는 AMS 포트다
    pub fn ads(address: SocketAddr, net_id: [u8; 6], port: u16, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Ads { net_id, port }, 0, wait, Line::default())
    }

    pub fn enip(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Enip, 0, wait, Line::default())
    }

    pub fn bacnet(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Udp(address), Wire::Bacnet, 0, wait, Line::default())
    }

    pub fn http(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Http, 0, wait, Line::default())
    }

    pub fn mtconnect(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::MtConnect, 0, wait, Line::default())
    }

    /// 기기의 포트로 접속한다. 기기가 보내는 로그인과 보고에는 뒤에서 답한다
    pub(crate) fn station(address: SocketAddr, master: Arc<dyn Master>, wait: Duration) -> Self {
        let mut client = Self::over(Target::Tcp(address), Wire::Master, 0, wait, Line::default());
        client.master = Some(master);
        client
    }

    /// 기기가 `target` 으로 접속해 오기를 기다린다. 기기는 접속을 하나만 하므로 클라이언트들이 나눠 쓴다
    pub(crate) fn listen(target: String, protocol: &str, master: Arc<dyn Master>, wait: Duration) -> Self {
        let line = shared(master::key(&target, protocol, &master.own()));
        let seat = Some(master::Seat::take(&target));
        let mut client = Self::over(Target::Listen(target), Wire::Master, 0, wait, line);
        client.master = Some(master);
        client.protocol = protocol.into();
        client.seat = seat;
        client
    }

    /// 연속 출력하는 저울
    pub fn toledo(address: SocketAddr, device: &DeviceConfig, wait: Duration) -> Self {
        let mut client = Self::over(Target::Tcp(address), Wire::Toledo, 0, wait, Line::default());
        client.scale = Some(toledo::Scale::new(device));
        client
    }

    /// 사용자 정의 프레임. 주기 전송을 받는 UDP 포트는 클라이언트들이 나눠 쓴다
    pub fn custom(address: SocketAddr, udp: bool, frame: custom::Frame, wait: Duration) -> Self {
        let line = frame
            .target
            .map(|target| shared(format!("{target} from {address}")))
            .unwrap_or_default();
        let target = if udp { Target::Udp(address) } else { Target::Tcp(address) };
        let mut client = Self::over(target, Wire::Custom, 0, wait, line);
        client.frame = Some(frame);
        let mut all = WRITES.lock().unwrap();
        all.retain(|_, writes| writes.strong_count() > 0);
        client.writes = all.get(&(address, udp)).and_then(Weak::upgrade).unwrap_or_default();
        all.insert((address, udp), Arc::downgrade(&client.writes));
        drop(all);
        client
    }

    /// `plain` 은 쓰는 값의 표기다. 읽을 때는 응답에 적힌 형식을 따른다
    pub fn coap(address: SocketAddr, plain: bool, wait: Duration) -> Self {
        Self::over(Target::Udp(address), Wire::Coap { plain }, 0, wait, Line::default())
    }

    /// `station` 은 종국의 주소다
    pub fn dnp3(address: SocketAddr, station: u16, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Dnp3 { address: station }, 0, wait, Line::default())
    }

    /// DL/T 645 나 CJ/T 188 계량기
    pub fn meter_over_tcp(address: SocketAddr, device: &DeviceConfig, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::meter(device), 0, wait, Line::default())
    }

    pub fn iec61850(address: SocketAddr, ied: &str, wait: Duration) -> Self {
        let mut client = Self::over(Target::Tcp(address), Wire::Iec61850, 0, wait, Line::default());
        client.ied = ied.into();
        client
    }

    pub fn iec104(address: SocketAddr, common: u16, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Iec104 { common }, 0, wait, Line::default())
    }

    /// 브로커에 접속한다. 이름, 비밀번호와 값의 표기는 기기 설정과 같다
    pub fn mqtt(address: SocketAddr, device: &DeviceConfig, wait: Duration) -> Self {
        let plain = mqtt::is_plain(device);
        let mut client = Self::over(Target::Tcp(address), Wire::Mqtt { plain }, 0, wait, Line::default());
        client.login = mqtt::login(device);
        client
    }

    /// 브로커에 접속해 기기 설정의 에지 노드와 말한다
    pub fn sparkplug(address: SocketAddr, device: &DeviceConfig, wait: Duration) -> Self {
        let mut client = Self::over(Target::Tcp(address), Wire::Sparkplug, 0, wait, Line::default());
        client.login = mqtt::login(device);
        client.place = Some(sparkplug::Place::new(device));
        client
    }

    /// 도메인에 들어가 토픽을 구독한다. `place` 는 화면에 보일 주소다
    pub fn dds(device: &DeviceConfig, place: String, wait: Duration) -> Self {
        let target = Target::Place(Box::new(device.clone()), place);
        Self::over(target, Wire::Dds, 0, wait, Line::default())
    }

    /// `platform` 에서 플랫폼이 되어 기기의 등록을 기다린다
    pub fn gb28181(device: &DeviceConfig, platform: String, wait: Duration) -> Self {
        let target = Target::Place(Box::new(device.clone()), platform);
        Self::over(target, Wire::Gb28181, 0, wait, Line::default())
    }

    pub fn focas(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::Focas, 0, wait, Line::default())
    }

    /// 체결 컨트롤러. 결과는 체결이 있을 때만 온다
    pub fn open_protocol(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::OpenProtocol, 0, wait, Line::default())
    }

    /// 보안 정책 None 과 익명 사용자로 접속한다
    pub fn opcua(address: SocketAddr, wait: Duration) -> Self {
        Self::over(Target::Tcp(address), Wire::OpcUa, 0, wait, Line::default())
    }

    /// OPC UA 채널의 수명을 바꾼다. 3/4 이 지나면 새로 고친다
    pub fn channel_life(mut self, life: Duration) -> Self {
        self.channel = opcua::Session::new(life);
        self.life = life;
        self
    }

    /// `node` 는 UDP 로 보낼 PLC 의 노드 번호다. TCP 는 접속할 때 받는다
    pub fn fins(address: SocketAddr, udp: bool, node: u8, wait: Duration) -> Self {
        let target = if udp { Target::Udp(address) } else { Target::Tcp(address) };
        let mut client = Self::over(target, Wire::Fins, 0, wait, Line::default());
        client.nodes.plc = node;
        client
    }

    /// `udp` 면 요청과 응답이 데이터그램 하나씩이다
    pub fn mc(address: SocketAddr, udp: bool, ascii: bool, wait: Duration) -> Self {
        let target = if udp { Target::Udp(address) } else { Target::Tcp(address) };
        Self::over(target, Wire::Mc { ascii }, 0, wait, Line::default())
    }

    pub fn serial(device: DeviceConfig, wait: Duration) -> Self {
        let line = shared(serial_key(&device));
        let unit = device.unit_id;
        let wire = match device.protocol.as_str() {
            "modbus-ascii" => Wire::ModbusAscii,
            "mewtocol" => Wire::Mewtocol,
            "dlt645" | "cjt188" => Wire::meter(&device),
            "toledo" => Wire::Toledo,
            "dlt698" => Wire::Master,
            "dnp3" => Wire::Dnp3 {
                address: dnp3::station(&device),
            },
            _ => Wire::ModbusRtu,
        };
        let scale = (wire == Wire::Toledo).then(|| toledo::Scale::new(&device));
        // 주소는 기기를 저장할 때 검사한다
        let master = master::of(&device).ok().flatten();
        let mut client = Self::over(Target::Serial(Box::new(device)), wire, unit, wait, line);
        client.scale = scale;
        client.master = master;
        client
    }

    fn over(target: Target, wire: Wire, unit: u8, wait: Duration, line: Line) -> Self {
        Client {
            target,
            wire,
            unit,
            wait,
            id: rand::random(),
            line,
            local: None,
            transaction: 0,
            nodes: Default::default(),
            session: 0,
            channel: opcua::Session::new(CHANNEL_LIFE),
            life: CHANNEL_LIFE,
            runtime: None,
            login: Default::default(),
            place: None,
            ied: String::new(),
            frame: None,
            writes: Default::default(),
            seat: None,
            scale: None,
            feed: Feed::default(),
            master: None,
            protocol: String::new(),
            tags: HashMap::new(),
            wanted: None,
            earlier: Vec::new(),
            sent: Vec::new(),
            received: Vec::new(),
        }
    }

    /// 접속을 끊는다. 끊지 않고 버려도 뒤에서 같은 일을 하지만, 곧 끝날 프로그램은 이것을 기다려야 한다
    pub async fn close(&mut self) {
        if let Some(farewell) = self.farewell() {
            farewell.await;
        }
    }

    /// 세션 수가 적은 OPC UA 서버와 CNC 가 있어 세션을 남기지 않고 닫는다
    fn farewell(&mut self) -> Option<impl Future<Output = ()> + Send + 'static> {
        if ![Wire::OpcUa, Wire::Focas].contains(&self.wire) {
            return None;
        }
        let mut stream = self.line.stream.try_lock().ok()?.take()?;
        let mut channel = std::mem::replace(&mut self.channel, opcua::Session::new(self.life));
        let (wait, wire) = (self.wait, self.wire);
        self.local = None;
        Some(async move {
            if wire == Wire::Focas {
                let _ = timeout(wait, focas::close(&mut stream)).await;
                return;
            }
            let _ = timeout(wait, channel.close(&mut stream)).await;
        })
    }

    pub fn local(&self) -> Option<&str> {
        self.local.as_deref()
    }

    pub async fn connect(&mut self) -> Result<(), Failure> {
        let line = self.line.clone();
        let mut stream = line.stream.lock().await;
        timeout(self.patience() + self.refusal(&stream), self.link(&mut stream))
            .await
            .unwrap_or(Err(Failure::Timeout))
    }

    /// 새로 접속할 때 거절을 알기까지 더 기다릴 시간
    fn refusal(&self, line: &Option<Box<dyn Stream>>) -> Duration {
        match self.target {
            Target::Tcp(_) if line.is_none() => REFUSAL,
            _ => Duration::ZERO,
        }
    }

    /// 기기가 접속해 오기를 기다리는 시간은 따로 센다
    fn patience(&self) -> Duration {
        match self.target {
            Target::Listen(_) => self.wait * 2 + Duration::from_millis(500),
            _ if self.wire == Wire::OpenProtocol => openprotocol::LONGEST,
            _ if self.wire == Wire::Dds => dds::LONGEST,
            _ if self.wire == Wire::Gb28181 => gb28181::LONGEST,
            _ => self.wait,
        }
    }

    async fn link(&mut self, line: &mut Option<Box<dyn Stream>>) -> Result<(), Failure> {
        if line.is_none() {
            self.local = None;
            self.feed = Feed::default();
        }
        match &self.target {
            Target::Tcp(address) if line.is_none() => {
                let mut stream = TcpStream::connect(address).await.map_err(io)?;
                match self.wire {
                    Wire::S7 => s7::open(&mut stream).await?,
                    Wire::Fins => self.nodes = fins::open(&mut stream).await?,
                    Wire::Enip => self.session = enip::open(&mut stream).await?,
                    Wire::OpcUa => {
                        self.channel = opcua::open(&mut stream, *address, self.life).await?;
                        self.runtime = tokio::runtime::Handle::try_current().ok();
                    }
                    Wire::Iec61850 => mms::open(&mut stream).await?,
                    Wire::Focas => {
                        focas::open(&mut stream).await?;
                        self.runtime = tokio::runtime::Handle::try_current().ok();
                    }
                    Wire::Mqtt { .. } | Wire::Sparkplug => mqtt::open(&mut stream, &self.login).await?,
                    _ => {}
                }
                self.local = stream.local_addr().ok().map(|address| address.to_string());
                *line = Some(match self.wire {
                    Wire::Iec104 { .. } => Box::new(iec104::open(stream).await?),
                    Wire::OpenProtocol => Box::new(openprotocol::open(stream).await?),
                    Wire::Master if let Some(master) = &self.master => Box::new(master::attend(stream, master.clone())),
                    _ => Box::new(stream),
                });
            }
            Target::Udp(address) if line.is_none() => {
                let stream = match self.frame.as_ref().and_then(|frame| frame.target) {
                    Some(own) => Datagrams::between(own, *address)
                        .await
                        .map_err(|error| Failure::Io(explain(&error, own)))?,
                    None => Datagrams::connect(*address).await.map_err(io)?,
                };
                let own = stream.local_addr().ok();
                // 노드 번호는 IP 주소의 마지막 자리로 정하는 것이 관례다
                if let Some(std::net::IpAddr::V4(ip)) = own.map(|address| address.ip()) {
                    self.nodes.own = ip.octets()[3];
                }
                self.local = own.map(|address| address.to_string());
                *line = Some(Box::new(stream));
            }
            Target::Place(device, place) if line.is_none() => {
                *line = Some(if self.wire == Wire::Dds {
                    Box::new(dds::open(device).await?)
                } else {
                    Box::new(gb28181::open(device, place).await?)
                });
                self.local = Some(place.clone());
            }
            Target::Listen(target) => {
                if line.is_none() {
                    let master = self.master.clone().ok_or(Failure::Unmapped)?;
                    *line = Some(Box::new(master::accept(target, &self.protocol, master, self.wait).await?));
                }
                self.local = Some(target.clone());
            }
            Target::Udp(_) if self.local.is_none() => {
                // 다른 클라이언트가 먼저 연 포트를 나눠 쓴다
                self.local = self.frame.as_ref().and_then(|frame| frame.target).map(|target| target.to_string());
            }
            Target::Tcp(_) | Target::Udp(_) | Target::Place(..) => {}
            Target::Serial(device) => {
                if line.is_none() {
                    *line = Some(Box::new(open_serial(device).map_err(Failure::Io)?));
                }
                self.local = device.text("serial").map(String::from);
            }
        }
        Ok(())
    }

    pub async fn read(&mut self, area: Area, start: u16, count: u16) -> Result<Vec<u16>, Failure> {
        let function = match area {
            Area::Coil => 1,
            Area::Discrete => 2,
            Area::Holding => 3,
            Area::Input => 4,
        };
        let [a, b] = start.to_be_bytes();
        let [c, d] = count.to_be_bytes();
        let reply = self.send(&[function, a, b, c, d]).await?;
        let data = reply.get(2..).unwrap_or_default();
        let wanted = usize::from(count);
        let words: Vec<u16> = if area.is_bit() {
            (0..wanted)
                .filter_map(|bit| Some(u16::from(data.get(bit / 8)? >> (bit % 8) & 1)))
                .collect()
        } else {
            data.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
        };
        if words.len() == wanted {
            Ok(words)
        } else {
            Err(Failure::Io("the reply has the wrong length".into()))
        }
    }

    /// 코일은 FC05, 레지스터 하나는 FC06, 여럿은 FC16 으로 쓴다
    pub async fn write(&mut self, area: Area, start: u16, values: &[u16]) -> Result<(), Failure> {
        let [a, b] = start.to_be_bytes();
        let pdu = match (area, values) {
            (Area::Coil, [on]) => vec![5, a, b, if *on == 0 { 0 } else { 0xff }, 0],
            (Area::Holding, [word]) => [&[6, a, b][..], &word.to_be_bytes()].concat(),
            (Area::Holding, words) => {
                let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
                let [c, d] = (words.len() as u16).to_be_bytes();
                [&[16, a, b, c, d, bytes.len() as u8][..], &bytes].concat()
            }
            _ => return Err(Failure::Unmapped),
        };
        let reply = self.send(&pdu).await?;
        if reply == pdu[..5] { Ok(()) } else { Err(mismatch()) }
    }

    /// 글자 주소를 쓰는 프로토콜의 자리에서 `count` 개를 읽는다. 단위는 자리의 단위이고, 비트면 0 이나 1 하나다.
    pub async fn read_cells(&mut self, slot: Slot, count: u16) -> Result<Vec<u16>, Failure> {
        match self.wire {
            Wire::S7 => {
                let (params, data) = s7::read(slot, count);
                let reply = self.request(&params, &data).await?;
                s7::check(&reply)?;
                // 결과 코드, 데이터 타입, 길이 2바이트 다음이 값이다
                let bytes = reply.get(4..4 + usize::from(count));
                let bytes = bytes.ok_or_else(|| Failure::Io("the reply has the wrong length".into()))?;
                Ok(bytes.iter().map(|byte| u16::from(*byte)).collect())
            }
            Wire::Mc { ascii } => {
                let reply = self.send(&mc::read(slot, count, ascii)?).await?;
                let cells = mc::cells(&reply, slot, count, ascii)?;
                // 워드 안의 비트는 워드를 읽어 골라낸다
                Ok(match slot.bit {
                    Some(bit) => vec![cells[0] >> bit & 1],
                    None => cells,
                })
            }
            Wire::Fins => {
                let reply = self.send(&fins::read(slot, count)).await?;
                fins::cells(&reply, slot, count)
            }
            Wire::Mewtocol => {
                let reply = self.send(mewtocol::read(slot, count).as_bytes()).await?;
                mewtocol::cells(&String::from_utf8_lossy(&reply), slot, count)
            }
            Wire::Custom => custom::cells(&self.body().await?, slot, count),
            _ => Err(Failure::Unmapped),
        }
    }

    pub async fn write_cells(&mut self, slot: Slot, cells: &[u16]) -> Result<(), Failure> {
        match self.wire {
            Wire::S7 => {
                let bytes: Vec<u8> = cells.iter().map(|cell| *cell as u8).collect();
                let (params, data) = s7::write(slot, &bytes);
                s7::check(&self.request(&params, &data).await?)
            }
            Wire::Mc { ascii } => self.send(&mc::write(slot, cells, ascii)?).await.map(drop),
            Wire::Fins => self.send(&fins::write(slot, cells)).await.map(drop),
            Wire::Mewtocol => self.send(mewtocol::write(slot, cells).as_bytes()).await.map(drop),
            Wire::Custom => {
                // 프레임에는 다른 항목도 들어 있어 지금 값을 읽어 함께 보낸다
                let writes = self.writes.clone();
                let mut written = writes.lock().await;
                let every = self.flow().map(|(every, _)| every);
                // 간격이 길면 새 프레임을 기다리지 못한다
                let quick = every.is_none_or(|every| every <= LONGEST_FLOW);
                if every.is_some() && quick {
                    self.feed.forget();
                }
                let mut body = self.body().await?;
                self.keep_frames();
                if let (false, Some(every)) = (quick, every) {
                    // 소켓에 쌓여 있던 프레임은 언제 만든 것인지 알 수 없어, 그사이 쓴 값을 위에 덮는다
                    written.retain(|wrote| wrote.at.elapsed() < every && wrote.body == body.len());
                    for wrote in written.iter() {
                        custom::put(&mut body, wrote.slot, &wrote.cells)?;
                    }
                }
                custom::put(&mut body, slot, cells)?;
                let frame = self.frame.as_ref().ok_or(Failure::Unmapped)?;
                let reply = self.send(&frame.seal(&body)).await?;
                if !quick {
                    written.retain(|wrote| wrote.slot != slot);
                    written.push(Wrote {
                        slot,
                        cells: cells.to_vec(),
                        body: body.len(),
                        at: Instant::now(),
                    });
                    return Err(Failure::Io(UNCONFIRMED.into()));
                }
                let count = cells.len() as u16;
                if every.is_none() {
                    let frame = self.frame.as_ref().ok_or(Failure::Unmapped)?;
                    if custom::cells(frame.open(&reply)?, slot, count)? == cells {
                        return Ok(());
                    }
                }
                // 답이나 첫 프레임은 값을 받기 전에 만든 것일 수 있다
                for _ in 0..2 {
                    self.keep_frames();
                    self.feed.forget();
                    if custom::cells(&self.body().await?, slot, count)? == cells {
                        return Ok(());
                    }
                }
                Err(Failure::Io(NOT_TAKEN.into()))
            }
            _ => Err(Failure::Unmapped),
        }
    }

    /// 사용자 정의 프레임을 받아 본문을 꺼낸다
    async fn body(&mut self) -> Result<Vec<u8>, Failure> {
        let frame = self.frame.as_ref().ok_or(Failure::Unmapped)?;
        let request = if frame.every().is_some() { Vec::new() } else { frame.request() };
        let reply = self.send(&request).await?;
        self.frame.as_ref().ok_or(Failure::Unmapped)?.open(&reply).map(<[u8]>::to_vec)
    }

    /// 요청하지 않아도 오는 프레임의 간격과 크기
    fn flow(&self) -> Option<(Duration, usize)> {
        match (&self.frame, &self.scale) {
            (Some(frame), _) => Some((frame.every()?, frame.size())),
            (_, Some(scale)) => Some((scale.every, scale.size())),
            _ => None,
        }
    }

    /// 자리가 있는 항목도 이름으로 읽는다
    pub fn reads_by_name(&self) -> bool {
        self.wire == Wire::Focas
    }

    /// 이름으로 찾는 항목 하나를 읽는다. 결과는 코덱의 워드다
    pub async fn read_tag(&mut self, point: &Point) -> Result<Vec<u16>, Failure> {
        if let Some(master) = self.master.clone() {
            let request = master.request(point, None, self.transaction.wrapping_add(1));
            let reply = self.send(&request.map_err(Failure::Io)?).await?;
            let value = master.value(&reply, point)?;
            return encode_with(point, Order::Abcd, &value, &[]).map_err(|_| Failure::WrongType);
        }
        if self.wire == Wire::Focas {
            let (value, raw) = focas::value(&self.send(&focas::request(point)?).await?, point)?;
            let shown = if raw { unscaled(point) } else { point.clone() };
            return encode_with(&shown, Order::Abcd, &value, &[]).map_err(|_| Failure::WrongType);
        }
        let value = match self.wire {
            Wire::Bacnet => Some(bacnet::value(&self.send(&bacnet::read(&point.at)?).await?, point)?),
            Wire::OpcUa => {
                let reply = self.send_opcua(point, None).await?;
                Some(self.settle(opcua::value(&reply, point.data_type)).await?)
            }
            Wire::Iec104 { common } => {
                let request = iec104::read_request(common, iec104::address(point)?);
                Some(iec104::value(&self.send(&request).await?, point)?)
            }
            Wire::Dnp3 { .. } => {
                let reply = self.send(&dnp3::read_request(point).map_err(Failure::Io)?).await?;
                Some(dnp3::decode(&reply, point)?)
            }
            Wire::Dlt645 { .. } => {
                let reply = self.send(&dlt645::read(point).map_err(Failure::Io)?).await?;
                Some(dlt645::value(&reply, point)?)
            }
            Wire::Cjt188 { kind, .. } => Some(cjt188::value(&self.send(&cjt188::read()).await?, point, kind)?),
            Wire::Iec61850 => {
                let request = mms::request(point, &self.ied, None).map_err(Failure::Io)?;
                Some(mms::value(&self.send(&request).await?, point)?)
            }
            _ => None,
        };
        // 이들은 배율을 적용한 값을 주고받는다
        let shown = match (self.wire, self.target.address()) {
            (Wire::Http, Some(address)) => Some(http::value(&self.send(&http::request(address, &point.at, None)).await?)?),
            (Wire::Coap { .. }, _) => {
                let reply = self.send(point.at.as_bytes()).await?;
                let (mark, body) = reply.split_first().ok_or_else(mismatch)?;
                Some(coap::value(body, *mark == 1)?)
            }
            (Wire::MtConnect, Some(address)) => {
                let request = http::request(address, mtconnect::CURRENT, None);
                Some(mtconnect::value(&self.send(&request).await?, point)?)
            }
            (Wire::Dds, _) => Some(dds::value(&self.send(dds::topic(point)).await?)),
            (Wire::Gb28181, _) => Some(gb28181::value(&self.send(gb28181::request(point)).await?, point)?),
            (Wire::OpenProtocol, _) => Some(openprotocol::value(&self.send(&[]).await?, point)?),
            (Wire::Sparkplug, _) => Some(sparkplug::value(&self.send(point.at.trim().as_bytes()).await?, point)?),
            (Wire::Toledo, _) => Some(toledo::value(&self.send(&[]).await?, point)?),
            _ => None,
        };
        if let Some(value) = shown {
            return encode_with(point, Order::Abcd, &value, &[]).map_err(|_| Failure::WrongType);
        }
        if let Wire::Mqtt { plain } = self.wire {
            let data = self.send(mqtt::topic(point).as_bytes()).await?;
            let value = mqtt::value(&data, plain)?;
            return encode_with(point, Order::Abcd, &value, &[]).map_err(|_| Failure::WrongType);
        }
        if let Some(value) = value {
            return encode_with(&unscaled(point), Order::Abcd, &value, &[]).map_err(|_| Failure::WrongType);
        }
        let result = match self.wire {
            Wire::Ads { .. } => self.read_ads(point).await,
            Wire::Enip => self.read_enip(point).await,
            _ => Err(Failure::Unmapped),
        };
        self.forget(point, &result);
        Ok(words(point, &result?))
    }

    pub async fn write_tag(&mut self, point: &Point, values: &[u16]) -> Result<(), Failure> {
        if let Some(master) = self.master.clone() {
            let value = decode_with(point, Order::Abcd, values);
            let request = master.request(point, Some(&value), self.transaction.wrapping_add(1));
            let reply = self.send(&request.map_err(Failure::Io)?).await?;
            return master.written(&reply);
        }
        if let Wire::Mqtt { plain } = self.wire {
            let data = mqtt::encode(&decode_with(point, Order::Abcd, values), plain);
            self.wanted = Some((point.clone(), values.to_vec()));
            return self.request(mqtt::set_topic(point).as_bytes(), &data).await.map(drop);
        }
        match (self.wire, self.target.address()) {
            (Wire::Http, Some(address)) => {
                let value = decode_with(point, Order::Abcd, values);
                return self.send(&http::request(address, &point.at, Some(&value))).await.map(drop);
            }
            (Wire::OpenProtocol, _) => {
                let request = openprotocol::select(&decode_with(point, Order::Abcd, values))?;
                return self.send(&request).await.map(drop);
            }
            (Wire::Sparkplug, _) => {
                let data = sparkplug::command(point, &decode_with(point, Order::Abcd, values))?;
                return self.request(point.at.trim().as_bytes(), &data).await.map(drop);
            }
            (Wire::Coap { plain }, _) => {
                let data = coap::encode(&decode_with(point, Order::Abcd, values), plain);
                return self.request(point.at.as_bytes(), &data).await.map(drop);
            }
            (Wire::Dnp3 { .. } | Wire::Dlt645 { .. } | Wire::Cjt188 { .. } | Wire::Iec61850, _) => {
                let value = plain(point, values);
                let request = match self.wire {
                    Wire::Dlt645 { password, .. } => dlt645::write(point, &value, password),
                    Wire::Cjt188 { kind, .. } => cjt188::write(point, &value, kind),
                    Wire::Iec61850 => mms::request(point, &self.ied, Some(&value)),
                    _ => dnp3::write_request(point, &value),
                };
                let request = request.map_err(Failure::Io)?;
                return self.send(&request).await.map(drop);
            }
            _ => {}
        }
        if let Wire::Iec104 { common } = self.wire {
            let value = plain(point, values);
            return self.send(&iec104::write_request(common, point, &value)?).await.map(drop);
        }
        if matches!(self.wire, Wire::Bacnet | Wire::OpcUa) {
            let value = plain(point, values);
            return if self.wire == Wire::Bacnet {
                self.send(&bacnet::write(&point.at, &value)?).await.map(drop)
            } else {
                let reply = self.send_opcua(point, Some(&value)).await?;
                self.settle(opcua::written(&reply)).await
            };
        }
        let mut data = image(point, values);
        let result = match self.wire {
            Wire::Ads { .. } => {
                if point.data_type == DataType::String {
                    data.push(0);
                }
                match self.ads_place(point).await {
                    Ok(place) => self.send(&ads::write(place, &data)).await,
                    Err(failure) => Err(failure),
                }
            }
            Wire::Enip => self.write_enip(point, &data).await,
            _ => Err(Failure::Unmapped),
        };
        self.forget(point, &result);
        result.map(drop)
    }

    /// 프로그램을 다시 내려받으면 번호가 바뀌므로, 거절당한 항목은 다음에 새로 묻는다
    fn forget(&mut self, point: &Point, result: &Result<Vec<u8>, Failure>) {
        if result.is_err() {
            self.tags.remove(&point.at);
        }
    }

    fn keep_frames(&mut self) {
        self.earlier.push((self.sent.clone(), self.received.clone()));
    }

    async fn ads_place(&mut self, point: &Point) -> Result<(u32, u32), Failure> {
        let name = match ads::target(&point.at)? {
            ads::Target::Index(group, offset) => return Ok((group, offset)),
            ads::Target::Name(name) => name,
        };
        if let Some(handle) = self.tags.get(&point.at) {
            return Ok(ads::by_handle(*handle));
        }
        let reply = self.send(&ads::handle(&name)).await?;
        let handle = u32::from_le_bytes(reply.try_into().map_err(|_| mismatch())?);
        self.keep_frames();
        self.tags.insert(point.at.clone(), handle);
        Ok(ads::by_handle(handle))
    }

    async fn read_ads(&mut self, point: &Point) -> Result<Vec<u8>, Failure> {
        let size = match point.data_type {
            DataType::Bool => 1,
            // STRING(n) 은 끝의 0 까지 n + 1 바이트다
            DataType::String => usize::from(point.length.unwrap_or(2)) + 1,
            kind => kind.bytes(),
        };
        let place = self.ads_place(point).await?;
        let data = self.send(&ads::read(place, size)).await?;
        if data.len() == size { Ok(data) } else { Err(Failure::WrongType) }
    }

    async fn read_enip(&mut self, point: &Point) -> Result<Vec<u8>, Failure> {
        let reply = self.send(&enip::read(&point.at)?).await?;
        let (kind, data) = enip::value(&reply, point.data_type)?;
        self.tags.insert(point.at.clone(), kind.into());
        Ok(data)
    }

    async fn write_enip(&mut self, point: &Point, data: &[u8]) -> Result<Vec<u8>, Failure> {
        let kind = match self.tags.get(&point.at) {
            Some(kind) => *kind,
            None => {
                self.read_enip(point).await?;
                self.keep_frames();
                self.tags.get(&point.at).copied().unwrap_or_default()
            }
        };
        self.send(&enip::write(&point.at, kind as u16, data)?).await
    }

    /// 쉬는 동안 서버가 세션을 버렸으면 다음 요청은 새로 접속해 보낸다
    async fn settle<T>(&mut self, result: Result<T, Failure>) -> Result<T, Failure> {
        if matches!(result, Err(Failure::Io(_))) {
            *self.line.stream.lock().await = None;
            self.local = None;
        }
        result
    }

    /// 요청에는 접속할 때 받은 번호가 들어가므로 먼저 접속한다
    async fn send_opcua(&mut self, point: &Point, value: Option<&Value>) -> Result<Vec<u8>, Failure> {
        let node = opcua::node_id(&point.at)?;
        self.connect().await?;
        if self.channel.is_stale() {
            let request = self.channel.channel();
            let reply = self.send(&request).await?;
            self.keep_frames();
            if let Err(failure) = self.channel.opened(&reply) {
                // 채널이 낡은 채로 접속을 두면 다음 요청도 같은 갱신에서 막힌다
                *self.line.stream.lock().await = None;
                self.local = None;
                return Err(failure);
            }
        }
        let request = match value {
            Some(value) => self.channel.write(&node, point.data_type, value),
            None => self.channel.read(&node),
        };
        self.send(&request).await
    }

    /// 워드 안의 비트를 하나만 쓰는 명령이 없는가
    pub fn writes_whole_words(&self) -> bool {
        matches!(self.wire, Wire::Mc { .. })
    }

    pub async fn send(&mut self, pdu: &[u8]) -> Result<Vec<u8>, Failure> {
        self.request(pdu, &[]).await
    }

    /// 요청 하나를 보내고 응답을 받는다. `data` 는 S7, MQTT, CoAP 에서만 쓴다.
    async fn request(&mut self, pdu: &[u8], data: &[u8]) -> Result<Vec<u8>, Failure> {
        self.sent.clear();
        self.received.clear();
        let line = self.line.clone();
        // 다른 클라이언트가 포트를 쓰는 동안은 기다리는 시간에 넣지 않는다
        let mut stream = line.stream.lock().await;
        if line.reader.swap(self.id, Ordering::Relaxed) != self.id {
            self.feed.cut();
        }
        let mut wait = self.patience() + self.refusal(&stream);
        if let Some((every, size)) = self.flow() {
            if self.feed.is_stale(every, size) {
                *stream = None;
            }
            wait += every.min(LONGEST_FLOW);
        }
        let result = timeout(wait, self.exchange(&mut stream, pdu, data))
            .await
            .unwrap_or(Err(Failure::Timeout));
        let serial = matches!(self.target, Target::Serial(_));
        if serial
            && self.wire != Wire::Toledo
            && result == Err(Failure::Timeout)
            && let Some(port) = stream.as_mut()
        {
            // 조금 늦은 응답이 다음 요청의 응답으로 읽히지 않게 회선이 조용해지기를 기다린다
            let silence = (self.wait / 4).min(Duration::from_millis(500));
            let _ = timeout(silence * 2, empty(port, silence)).await;
        }
        // 간격이 긴 기기는 접속한 뒤 한참 있다가 첫 프레임을 보낸다. 그때마다 끊으면 영영 받지 못한다
        let coming = self
            .flow()
            .is_some_and(|(every, _)| every > LONGEST_FLOW && !self.feed.is_silent(every * 2));
        if matches!(result, Err(Failure::Io(_))) || (!serial && !coming && result == Err(Failure::Timeout)) {
            // 늦게 도착한 응답이 다음 요청의 응답으로 읽히지 않게 연결을 버린다. 직렬 포트는 보내기 전에 비운다
            *stream = None;
            self.local = None;
            self.tags.clear();
        }
        result
    }

    async fn exchange(&mut self, line: &mut Option<Box<dyn Stream>>, pdu: &[u8], data: &[u8]) -> Result<Vec<u8>, Failure> {
        self.link(line).await?;
        let stream = line.as_mut().expect("just connected");
        self.transaction = self.transaction.wrapping_add(1);
        if let Target::Serial(device) = &self.target
            && self.wire != Wire::Toledo
        {
            quiet(stream, device).await?;
        }
        match self.wire {
            Wire::ModbusTcp => {}
            Wire::ModbusRtu | Wire::ModbusAscii | Wire::Mewtocol => return self.exchange_line(stream, pdu).await,
            Wire::Fins => {
                let (id, tcp) = (self.transaction as u8, matches!(self.target, Target::Tcp(_)));
                let request = fins::frame(self.nodes, id, pdu, tcp);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return fins::answer(stream, id, pdu, tcp, &mut self.received).await;
            }
            Wire::Ads { net_id, port } => {
                let own = match self.local.as_deref().and_then(|local| local.parse().ok()) {
                    Some(SocketAddr::V4(own)) => own.ip().octets(),
                    _ => [127, 0, 0, 1],
                };
                let id = u32::from(self.transaction);
                let request = ads::frame(net_id, port, own, id, pdu);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return ads::answer(stream, id, pdu, &mut self.received).await;
            }
            Wire::Enip => {
                let request = enip::frame(self.session, self.transaction, pdu);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return enip::answer(stream, self.transaction, pdu, &mut self.received).await;
            }
            Wire::Bacnet => {
                let id = self.transaction as u8;
                let request = bacnet::frame(id, pdu);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return bacnet::answer(stream, id, pdu, &mut self.received).await;
            }
            Wire::Iec104 { .. } => return iec104::exchange(stream, pdu, &mut self.sent, &mut self.received).await,
            Wire::Master => {
                let master = self.master.clone().ok_or(Failure::Unmapped)?;
                if matches!(self.target, Target::Serial(_)) {
                    // 직렬 회선에서는 깨움 바이트를 앞에 붙인다
                    stream.write_all(&[0xfe; 4]).await.map_err(io)?;
                }
                self.sent = pdu.to_vec();
                return master::exchange(stream, master.as_ref(), pdu, &mut self.received).await;
            }
            Wire::Toledo => {
                let scale = self.scale.as_ref().ok_or(Failure::Unmapped)?;
                self.received = self.feed.latest(stream, scale.every, |bytes| scale.find(bytes)).await?;
                return Ok(self.received.clone());
            }
            Wire::Custom => {
                let frame = self.frame.as_ref().ok_or(Failure::Unmapped)?;
                let size = frame.size();
                if frame.every().is_none() {
                    // 앞 응답이 맵보다 길었으면 남은 바이트가 이번 응답의 앞에 붙는다
                    empty(stream, Duration::ZERO).await?;
                }
                stream.write_all(pdu).await.map_err(io)?;
                self.sent = pdu.to_vec();
                if let Some(every) = frame.every() {
                    // 주기 전송은 쓴 프레임에 답하지 않는다
                    if pdu.is_empty() {
                        self.received = self.feed.latest(stream, every, |bytes| frame.find(bytes)).await?;
                        frame.open(&self.received)?;
                    }
                } else {
                    self.receive(stream, size).await?;
                    // 틀린 프레임이면 접속을 버려 다음 요청이 처음부터 읽게 한다
                    self.frame.as_ref().ok_or(Failure::Unmapped)?.open(&self.received)?;
                }
                return Ok(self.received.clone());
            }
            Wire::Http | Wire::MtConnect => {
                stream.write_all(pdu).await.map_err(io)?;
                self.sent = pdu.to_vec();
                return http::answer(stream, &mut self.received).await;
            }
            Wire::Coap { plain } => {
                let path = std::str::from_utf8(pdu).map_err(|_| mismatch())?;
                let body = (!data.is_empty()).then_some((data, plain));
                let (body, plain) = coap::exchange(stream, &mut self.transaction, path, body, &mut self.sent, &mut self.received).await?;
                // 형식을 앞에 붙여 돌려준다
                return Ok([&[u8::from(plain)], &body[..]].concat());
            }
            Wire::Dnp3 { address } => {
                return dnp3::exchange(stream, address, self.transaction, pdu, &mut self.sent, &mut self.received).await;
            }
            Wire::Dlt645 { address, .. } => {
                self.sent = dlt645::seal(&address, pdu);
                let open = |frame: &[u8]| dlt645::open(frame, &address, pdu);
                return dlt645::exchange(stream, &self.sent, &mut self.received, dlt645::parse, open).await;
            }
            Wire::Cjt188 { address, kind } => {
                let serial = self.transaction as u8;
                self.sent = cjt188::seal(kind, &address, serial, pdu);
                let open = |frame: &[u8]| cjt188::open(frame, &address, serial, pdu);
                return dlt645::exchange(stream, &self.sent, &mut self.received, cjt188::parse, open).await;
            }
            Wire::Iec61850 => return mms::exchange(stream, self.transaction, pdu, &mut self.sent, &mut self.received).await,
            Wire::Mqtt { plain } => {
                let topic = std::str::from_utf8(pdu).map_err(|_| mismatch())?;
                let Some(topic) = mqtt::written(topic) else {
                    return mqtt::read(stream, self.transaction, topic, &mut self.sent, &mut self.received).await;
                };
                let (point, values) = self.wanted.take().ok_or(Failure::Unmapped)?;
                let same = |data: &[u8]| {
                    let value = mqtt::value(data, plain).ok();
                    value.and_then(|value| encode_with(&point, Order::Abcd, &value, &[]).ok()).as_ref() == Some(&values)
                };
                // 기기가 알려 올 시간을 두고, 이 요청의 시간이 다 되기 전에 까닭을 알린다
                let rest = self.wait * 3 / 4;
                return mqtt::write(
                    stream,
                    self.transaction,
                    topic,
                    data,
                    same,
                    rest,
                    &mut self.sent,
                    &mut self.received,
                )
                .await;
            }
            Wire::Dds => return dds::exchange(stream, pdu, &mut self.received).await,
            Wire::Gb28181 => return gb28181::exchange(stream, pdu, &mut self.sent, &mut self.received).await,
            Wire::Focas => return focas::exchange(stream, pdu, &mut self.sent, &mut self.received).await,
            Wire::OpenProtocol => return openprotocol::exchange(stream, pdu, &mut self.sent, &mut self.received).await,
            Wire::Sparkplug => {
                let name = std::str::from_utf8(pdu).map_err(|_| mismatch())?;
                let place = self.place.as_ref().ok_or(Failure::Unmapped)?;
                return sparkplug::exchange(stream, self.transaction, place, name, data, &mut self.sent, &mut self.received).await;
            }
            Wire::OpcUa => {
                stream.write_all(pdu).await.map_err(io)?;
                self.sent = pdu.to_vec();
                return self.channel.answer(stream, &mut self.received).await;
            }
            Wire::Mc { ascii } => {
                let request = mc::frame(pdu, ascii);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return mc::answer(stream, ascii, &mut self.received).await;
            }
            Wire::S7 => {
                let request = s7::job(self.transaction, pdu, data);
                stream.write_all(&request).await.map_err(io)?;
                self.sent = request;
                return s7::answer(stream, self.transaction, &mut self.received).await;
            }
        }
        let id = self.transaction.to_be_bytes();
        let size = (pdu.len() as u16 + 1).to_be_bytes();
        let request = [&id[..], &[0, 0], &size, &[self.unit], pdu].concat();
        stream.write_all(&request).await.map_err(io)?;
        self.sent = request;
        let mut header = [0u8; 7];
        stream.read_exact(&mut header).await.map_err(io)?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        if header[..2] != id || !(3..=254).contains(&length) {
            return Err(mismatch());
        }
        let mut body = vec![0; length - 1];
        stream.read_exact(&mut body).await.map_err(io)?;
        self.received = [&header[..], &body].concat();
        if body[0] & 0x80 != 0 {
            Err(Failure::Exception(u16::from(body[1])))
        } else {
            Ok(body)
        }
    }

    /// 직렬 포트에서도 쓰는 프레임(RTU, ASCII, MEWTOCOL)
    async fn exchange_line(&mut self, stream: &mut Box<dyn Stream>, pdu: &[u8]) -> Result<Vec<u8>, Failure> {
        if self.wire == Wire::Mewtocol {
            let command = std::str::from_utf8(pdu).map_err(|_| mismatch())?;
            let request = mewtocol::frame(self.unit, command);
            stream.write_all(&request).await.map_err(io)?;
            self.sent = request;
            self.receive_until(stream, b'\r', mewtocol::LONG).await?;
            return mewtocol::answer(&self.received, self.unit, command).map(String::into_bytes);
        }
        let body = [&[self.unit], pdu].concat();
        if self.wire == Wire::ModbusAscii {
            let request = ascii::seal(&body);
            stream.write_all(&request).await.map_err(io)?;
            self.sent = request;
            self.receive_until(stream, b'\n', ascii::MAX_FRAME).await?;
            let reply = ascii::open(&self.received).ok_or_else(|| Failure::Io("the reply has a wrong checksum".into()))?;
            return self.unwrap(&reply, pdu);
        }
        let request = rtu::seal(&body);
        stream.write_all(&request).await.map_err(io)?;
        self.sent = request;
        self.receive(stream, 3).await?;
        let size = match self.received[1] {
            code if code & 0x80 != 0 => 5,
            1..=4 => usize::from(self.received[2]) + 5,
            _ => 8,
        };
        self.receive(stream, size).await?;
        let reply = &self.received;
        if rtu::crc(reply) != 0 {
            return Err(Failure::Io("the reply has a wrong checksum".into()));
        }
        self.unwrap(&reply[..size - 2], pdu)
    }

    /// 유닛 ID 와 PDU 로 된 응답에서 PDU 를 꺼낸다
    fn unwrap(&self, reply: &[u8], pdu: &[u8]) -> Result<Vec<u8>, Failure> {
        match reply {
            [unit, code, ..] if *unit != self.unit || code & 0x7f != pdu[0] => Err(mismatch()),
            [_, code, error, ..] if code & 0x80 != 0 => Err(Failure::Exception(u16::from(*error))),
            [_, body @ ..] if body.len() > 1 => Ok(body.to_vec()),
            _ => Err(Failure::Io("the reply has the wrong length".into())),
        }
    }

    async fn receive_until(&mut self, stream: &mut Box<dyn Stream>, end: u8, max: usize) -> Result<(), Failure> {
        while self.received.last() != Some(&end) {
            if self.received.len() >= max {
                return Err(mismatch());
            }
            self.receive(stream, self.received.len() + 1).await?;
        }
        Ok(())
    }

    /// 응답이 `size` 바이트가 될 때까지 받는다. 도중에 끊겨도 받은 만큼은 남는다
    async fn receive(&mut self, stream: &mut Box<dyn Stream>, size: usize) -> Result<(), Failure> {
        while self.received.len() < size {
            let mut part = [0u8; 256];
            let wanted = size - self.received.len();
            match stream.read(&mut part[..wanted.min(256)]).await.map_err(io)? {
                0 => return Err(Failure::Io("the connection was closed".into())),
                count => self.received.extend(&part[..count]),
            }
        }
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // 화면의 명령처럼 런타임 밖에서 버릴 때도 있어 접속할 때의 런타임을 쓴다
        if let Some(runtime) = self.runtime.take()
            && let Some(farewell) = self.farewell()
        {
            runtime.spawn(farewell);
        }
    }
}

/// 코덱의 워드를 배율 전의 값으로
pub(crate) fn plain(point: &Point, values: &[u16]) -> Value {
    decode_with(&unscaled(point), Order::Abcd, values)
}

/// 직렬 포트에서 앞 요청의 늦은 응답을 비운다
async fn quiet(stream: &mut Box<dyn Stream>, device: &DeviceConfig) -> Result<(), Failure> {
    // 프레임 사이에는 글자 3.5개만큼의 침묵이 있어야 한다. 19200 을 넘으면 1.75ms 다
    let baud = device.number("baud").filter(|baud| *baud > 0.0).unwrap_or(9600.0);
    tokio::time::sleep(Duration::from_secs_f64((3.5 * 11.0 / baud).max(0.00175))).await;
    empty(stream, Duration::ZERO).await
}

/// `silence` 동안 아무것도 오지 않을 때까지 읽어 버린다
async fn empty(stream: &mut Box<dyn Stream>, silence: Duration) -> Result<(), Failure> {
    let mut late = [0u8; 256];
    while let Ok(read) = timeout(silence, stream.read(&mut late)).await {
        if read.map_err(io)? == 0 {
            return Err(Failure::Io("the connection was closed".into()));
        }
    }
    Ok(())
}

/// 배율과 오프셋을 뺀 항목. 기기가 주고받는 값 그대로를 코덱으로 바꿀 때 쓴다
fn unscaled(point: &Point) -> Point {
    Point {
        scale: 1.0,
        offset: 0.0,
        ..point.clone()
    }
}

pub(crate) fn io(error: std::io::Error) -> Failure {
    Failure::Io(error.to_string())
}

pub(crate) fn mismatch() -> Failure {
    Failure::Io("the reply does not match the request".into())
}

/// 코덱의 워드를 태그가 전송되는 바이트로 바꾼다. 수치는 리틀엔디언이다
fn image(point: &Point, words: &[u16]) -> Vec<u8> {
    let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
    match point.data_type {
        DataType::Bool => vec![u8::from(words.iter().any(|word| *word != 0))],
        DataType::Int8 | DataType::Uint8 => vec![match point.byte.unwrap_or_default() {
            ByteSlot::High => bytes[0],
            ByteSlot::Low => bytes[1],
        }],
        DataType::String => {
            bytes.resize(usize::from(point.length.unwrap_or(2)), 0);
            bytes
        }
        _ => {
            bytes.reverse();
            bytes
        }
    }
}

/// `image` 의 반대
fn words(point: &Point, data: &[u8]) -> Vec<u16> {
    let bytes: Vec<u8> = match point.data_type {
        DataType::Bool => vec![0, u8::from(data.iter().any(|byte| *byte != 0))],
        DataType::Int8 | DataType::Uint8 => match point.byte.unwrap_or_default() {
            ByteSlot::High => vec![data[0], 0],
            ByteSlot::Low => vec![0, data[0]],
        },
        DataType::String => {
            // 끝의 0 다음에는 전에 쓰던 글자가 남아 있을 수 있다
            let end = data.iter().position(|byte| *byte == 0).unwrap_or(data.len());
            let mut text = data[..end].to_vec();
            text.resize(point.span() * 2, 0);
            text
        }
        _ => data.iter().rev().copied().collect(),
    };
    bytes.as_chunks().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio_serial::{SerialPort, SerialStream};

    /// 가상 직렬 포트(pty) 한 쌍. 속도를 0 으로 두면 pty 에 없는 속도 설정을 건너뛴다
    #[tokio::test]
    async fn clients_share_a_serial_port_and_skip_late_replies() {
        let (mut far, near) = SerialStream::pair().unwrap();
        let device: DeviceConfig = serde_json::from_value(json!({
            "id": "s", "name": "s", "map": "m", "port": 1, "unitId": 7, "protocol": "modbus-rtu",
            "options": {"serial": near.name().unwrap(), "baud": 0}
        }))
        .unwrap();
        drop(near);
        let wait = Duration::from_millis(400);
        let (mut one, mut two) = (Client::serial(device.clone(), wait), Client::serial(device, wait));
        one.connect().await.unwrap();
        let answers = tokio::spawn(async move {
            let mut request = [0u8; 8];
            for turn in 0..5 {
                far.read_exact(&mut request).await.unwrap();
                assert_eq!((rtu::crc(&request), request[0]), (0, 7));
                let reply = match turn {
                    0 | 1 | 4 => rtu::seal(&[7, 3, 2, 0x08, 0x99 + turn]),
                    2 => rtu::seal(&[7, 0x83, 2]),
                    _ => {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        rtu::seal(&[7, 3, 2, 0, 0])
                    }
                };
                far.write_all(&reply).await.unwrap();
            }
            far
        });
        let (first, second) = tokio::join!(one.read(Area::Holding, 0, 1), two.read(Area::Holding, 0, 1));
        let mut read = [first.unwrap()[0], second.unwrap()[0]];
        read.sort();
        assert_eq!(read, [0x0899, 0x089a]);
        assert!(one.local().is_some() && one.local() == two.local());
        assert_eq!(one.read(Area::Holding, 0, 1).await, Err(Failure::Exception(2)));
        assert_eq!(one.read(Area::Holding, 0, 1).await, Err(Failure::Timeout));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(two.read(Area::Holding, 0, 1).await, Ok(vec![0x089d]));
        answers.await.unwrap();
    }

    #[tokio::test]
    async fn clients_of_one_scale_do_not_join_two_frames() {
        let (mut far, near) = SerialStream::pair().unwrap();
        let device: DeviceConfig = serde_json::from_value(json!({
            "id": "s", "name": "s", "map": "m", "port": 1, "unitId": 1, "protocol": "toledo",
            "options": {"serial": near.name().unwrap(), "baud": 0, "checksum": false, "intervalMs": 20}
        }))
        .unwrap();
        drop(near);
        let wait = Duration::from_millis(400);
        let (mut one, mut two) = (Client::serial(device.clone(), wait), Client::serial(device, wait));
        one.connect().await.unwrap();
        two.connect().await.unwrap();
        let frame = |digit: u8| [&[2, 0x22, 0x20, 0x20][..], &[digit; 12], b"\r"].concat();
        let (head, tail) = (|digit| frame(digit)[..7].to_vec(), |digit| frame(digit)[7..].to_vec());
        far.write_all(&[frame(b'1'), head(b'2')].concat()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(one.send(&[]).await, Ok(frame(b'1')));
        far.write_all(&[tail(b'2'), frame(b'3'), head(b'4')].concat()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(two.send(&[]).await, Ok(frame(b'3')));
        // 첫째가 가진 2의 앞부분에 4의 뒷부분이 이어지면 없던 무게가 된다
        far.write_all(&tail(b'4')).await.unwrap();
        assert_eq!(one.send(&[]).await, Err(Failure::Timeout));
        far.write_all(&frame(b'5')).await.unwrap();
        assert_eq!(one.send(&[]).await, Ok(frame(b'5')));
    }
}
