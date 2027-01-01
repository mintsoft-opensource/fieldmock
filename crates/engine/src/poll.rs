use std::path::Path;
use std::time::{Duration, Instant};

pub use fieldmock_core::codec::type_name;
use fieldmock_core::codec::{decode, encode};
use fieldmock_core::{Access, Area, ByteSlot, DataType, Map, Point, Value, address};

use crate::bank::{Slot, TAGS, Unit};
use crate::client::{Client, Failure};
use crate::engine::Engine;
use crate::master;
use crate::protocol::custom::client::{Frame, accepts_writes};
use crate::protocol::{self, Endpoint};
use crate::verify::reachable;
use crate::workspace::DeviceConfig;

const RTU: &str = "modbus-rtu";
const S7: &str = "s7";
const MC: &str = "mc";
const ASCII: &str = "modbus-ascii";
const FINS: &str = "fins";
const MEWTOCOL: &str = "mewtocol";
const ADS: &str = "ads";
const ENIP: &str = "enip";
const BACNET: &str = "bacnet";
const OPCUA: &str = "opcua";
const IEC104: &str = "iec104";
const MQTT: &str = "mqtt";
const SPARKPLUG: &str = "sparkplug";
const FOCAS: &str = "focas";
const OPEN_PROTOCOL: &str = "open-protocol";
const DDS: &str = "dds";
const GB28181: &str = "gb28181";
const HTTP: &str = "http";
const COAP: &str = "coap";
const DNP3: &str = "dnp3";
const DLT645: &str = "dlt645";
const CJT188: &str = "cjt188";
const IEC61850: &str = "iec61850";
const MTCONNECT: &str = "mtconnect";
const CUSTOM: [&str; 2] = ["custom-tcp", "custom-udp"];
const TOLEDO: &str = "toledo";
const DLT698: &str = "dlt698";
const GDW1376: &str = "gdw1376";
const SL651: &str = "sl651";

/// 앱이 클라이언트가 되어 접속할 수 있는 프로토콜. 화면은 `ui/lib/protocols.tsx` 의 `TALKS` 다.
pub const TALKS: [&str; 31] = [
    protocol::DEFAULT,
    RTU,
    ASCII,
    S7,
    MC,
    FINS,
    MEWTOCOL,
    ADS,
    ENIP,
    OPCUA,
    BACNET,
    IEC104,
    MQTT,
    HTTP,
    COAP,
    DNP3,
    DLT645,
    CJT188,
    IEC61850,
    MTCONNECT,
    CUSTOM[0],
    CUSTOM[1],
    TOLEDO,
    DLT698,
    GDW1376,
    SL651,
    SPARKPLUG,
    FOCAS,
    OPEN_PROTOCOL,
    DDS,
    GB28181,
];

/// 수집기처럼 기기의 포트로 접속해 항목을 하나씩 읽는다. 엔진 안의 값은 보지 않는다.
pub struct Poll {
    pub device: DeviceConfig,
    pub client: Client,
    /// 이 컴퓨터에서 쓸 직렬 포트. 없으면 기기 설정의 포트를 쓴다
    port: Option<String>,
    map: Map,
    /// `map.points` 와 같은 순서의 자리
    slots: Vec<Slot>,
    /// 마지막 명령에서 보낸 요청과 받은 응답
    pub frames: Vec<(Vec<u8>, Vec<u8>)>,
}

pub struct Reading {
    /// 받은 레지스터 또는 비트
    pub raw: Vec<u16>,
    pub value: Value,
    pub took: Duration,
}

impl Poll {
    /// 폴더의 파일만 읽는다. 앱이 같은 폴더를 열고 있어도 된다.
    pub fn open(folder: &Path, id: &str, port: Option<&str>) -> Result<Self, String> {
        let (device, map) = load(folder, id, port)?;
        let slots = protocol::layout(&map);
        Ok(Poll {
            client: connect(&device, &map, &slots)?,
            port: port.map(String::from),
            device,
            slots,
            map,
            frames: Vec::new(),
        })
    }

    /// 여는 동안 바뀐 맵과 기기 설정을 다시 읽는다
    pub fn reload(&mut self, folder: &Path) -> Result<(), String> {
        let (device, map) = load(folder, &self.device.id, self.port.as_deref())?;
        let link = |device: &DeviceConfig| (device.address(), device.unit_id, device.protocol.clone(), device.options.clone());
        let slots = protocol::layout(&map);
        // 사용자 정의 프레임은 맵을 고치면 길이가 달라진다
        let sizes =
            |map: &Map, slots: &[Slot]| -> Vec<usize> { map.points.iter().zip(slots).map(|(point, slot)| slot.cells(point)).collect() };
        let moved =
            CUSTOM.contains(&device.protocol.as_str()) && (slots != self.slots || sizes(&map, &slots) != sizes(&self.map, &self.slots));
        if moved || link(&device) != link(&self.device) {
            self.client = connect(&device, &map, &slots)?;
        }
        self.slots = slots;
        (self.device, self.map) = (device, map);
        Ok(())
    }

    /// 접속하는 곳. 직렬 포트면 이쪽 포트의 이름이다
    pub fn place(&self) -> String {
        match endpoint(&self.device) {
            Ok(Endpoint::Serial(port) | Endpoint::Client(port)) => port,
            _ => self.device.address().to_string(),
        }
    }

    pub fn points(&self) -> &[Point] {
        &self.map.points
    }

    pub fn address(&self, point: &Point) -> String {
        if self.is_modbus() {
            address::format(point.area, point.address, self.map.notation)
        } else {
            point.at.trim().to_string()
        }
    }

    /// 목록의 번호, 이름, 화면에 보이는 주소 가운데 하나로 찾는다
    pub fn find(&self, text: &str) -> Option<usize> {
        let points = self.points();
        points
            .iter()
            .position(|point| point.name == text)
            .or_else(|| text.parse::<usize>().ok()?.checked_sub(1).filter(|index| *index < points.len()))
            .or_else(|| points.iter().position(|point| self.address(point).eq_ignore_ascii_case(text)))
    }

    pub fn is_modbus(&self) -> bool {
        self.map.is_modbus()
    }

    /// 쓰기만 되는 항목이 있다. IEC 104 의 명령에는 읽는 방법이 없다
    pub fn readable(&self, point: &Point) -> bool {
        self.device.protocol != IEC104 || !protocol::iec104::client::is_command(&point.at)
    }

    pub fn writable(&self, point: &Point) -> bool {
        point.access == Access::Rw && self.unlockable(point)
    }

    /// 맵에서 허용하기만 하면 쓸 수 있는 영역인가
    pub fn unlockable(&self, point: &Point) -> bool {
        if self.is_modbus() {
            return point.area.is_client_writable();
        }
        if self.device.protocol == BACNET && !protocol::bacnet::client::writable(&point.at) {
            return false;
        }
        if self.device.protocol == IEC104 && self.readable(point) {
            return false;
        }
        if self.device.protocol == OPEN_PROTOCOL && !protocol::openprotocol::client::writable(&point.at) {
            return false;
        }
        if self.device.protocol == DNP3 && !protocol::dnp3::client::writable(&point.at) {
            return false;
        }
        if self.device.protocol == DLT645 && !protocol::dlt645::client::writable(point) {
            return false;
        }
        if [MTCONNECT, TOLEDO, GDW1376, SL651, FOCAS, DDS, GB28181].contains(&self.device.protocol.as_str()) {
            return false;
        }
        if CUSTOM.contains(&self.device.protocol.as_str()) && !accepts_writes(&self.device) {
            return false;
        }
        if self.device.protocol == CJT188 && !protocol::cjt188::client::writable(point, protocol::cjt188::client::kind(&self.device)) {
            return false;
        }
        let row = self.map.points.iter().position(|other| other.name == point.name);
        row.is_some_and(|row| !self.slots[row].locked)
    }

    /// 값을 이 항목의 레지스터로 바꾼다. 담을 수 없으면 오류다.
    pub fn encode(&self, index: usize, value: &str) -> Result<Vec<u16>, String> {
        let (point, value) = (&self.map.points[index], Value::Text(value.into()));
        if !self.is_modbus() && self.slots[index].is_flag() {
            let on = value
                .as_bool()
                .ok_or_else(|| format!("{}: \"{value}\" is not a true/false value", point.name))?;
            return Ok(vec![u16::from(on)]);
        }
        let raw = encode(&self.map, point, &value, &[])?;
        // 계량기는 자리를 넘는 값을 잘라 받으므로 보내기 전에 알린다
        if self.device.protocol == DLT645 {
            protocol::dlt645::client::data(point, &crate::client::plain(point, &raw))?;
        }
        if self.device.protocol == IEC61850 {
            protocol::iec61850::client::fits(point, &crate::client::plain(point, &raw))?;
        }
        if self.device.protocol == CJT188 {
            let kind = protocol::cjt188::client::kind(&self.device);
            protocol::cjt188::client::write(point, &crate::client::plain(point, &raw), kind)?;
        }
        Ok(raw)
    }

    pub async fn read(&mut self, index: usize) -> Result<Reading, Failure> {
        self.frames.clear();
        let start = Instant::now();
        let slot = (!self.is_modbus()).then(|| self.slots[index]);
        let raw = self.exchange(index, slot, None).await?;
        Ok(self.reading(index, raw, start))
    }

    /// `encode` 로 바꾼 값을 쓰고, 실제로 보낸 값을 돌려준다
    pub async fn write(&mut self, index: usize, mut raw: Vec<u16>) -> Result<Reading, Failure> {
        self.frames.clear();
        let start = Instant::now();
        let point = &self.map.points[index];
        let slot = self.slots[index];
        if let (Unit::Word, Some(bit), false) = (slot.unit, slot.bit, !self.client.writes_whole_words()) {
            // 워드 안의 비트는 그 워드를 읽어 비트만 바꿔 쓴다
            let whole = Slot { bit: None, ..slot };
            let word = self.exchange(index, Some(whole), None).await?[0] & !(1 << bit) | raw[0] << bit;
            self.exchange(index, Some(whole), Some(&[word])).await?;
            return Ok(self.reading(index, raw, start));
        }
        let words = if self.is_modbus() {
            !point.area.is_bit()
        } else {
            slot.unit == Unit::Word && slot.space != TAGS
        };
        let slot = (!self.is_modbus()).then_some(slot);
        if words && matches!(point.data_type, DataType::Int8 | DataType::Uint8) {
            // 레지스터의 나머지 반쪽은 다른 항목일 수 있어 그대로 두어야 한다
            let mask = match point.byte.unwrap_or_default() {
                ByteSlot::High => 0xff00,
                ByteSlot::Low => 0x00ff,
            };
            let current = self.exchange(index, slot, None).await?;
            raw[0] = raw[0] & mask | current[0] & !mask;
        }
        self.exchange(index, slot, Some(&raw)).await?;
        Ok(self.reading(index, raw, start))
    }

    fn reading(&self, index: usize, raw: Vec<u16>, start: Instant) -> Reading {
        Reading {
            took: start.elapsed(),
            value: if !self.is_modbus() && self.slots[index].is_flag() {
                Value::Bool(raw.first().is_some_and(|bit| *bit != 0))
            } else {
                decode(&self.map, &self.map.points[index], &raw)
            },
            raw,
        }
    }

    /// 요청 하나를 보낸다. 값이 있으면 쓰고 없으면 읽는다.
    async fn exchange(&mut self, index: usize, slot: Option<Slot>, values: Option<&[u16]>) -> Result<Vec<u16>, Failure> {
        let point = &self.map.points[index];
        let linked = self.client.local().is_some();
        let mut result = once(&mut self.client, point, slot, values).await;
        let waiting = matches!(&result, Err(Failure::Io(text)) if answered(text));
        if linked && matches!(result, Err(Failure::Io(_))) && !waiting {
            // 서버를 껐다 켜면 전에 맺은 연결은 끊겨 있다. 같은 값을 다시 써도 결과는 같다.
            result = once(&mut self.client, point, slot, values).await;
        }
        self.frames.append(&mut self.client.earlier);
        self.frames.push((self.client.sent.clone(), self.client.received.clone()));
        result
    }
}

/// 접속은 되어 있고, 기기가 거절했거나 올 것이 아직 오지 않았다는 까닭인가
pub fn answered(reason: &str) -> bool {
    use protocol::gb28181::client::{NO_ALARM, NO_ANSWER};
    let known = [
        protocol::openprotocol::client::NOTHING_YET,
        NO_ALARM,
        NO_ANSWER,
        crate::client::NOT_TAKEN,
        crate::client::UNCONFIRMED,
    ];
    known.contains(&reason) || reason.starts_with(protocol::cjt188::client::OTHER_UNIT)
}

/// `slot` 이 있으면 그 자리로, 없으면 Modbus 주소로 읽고 쓴다
async fn once(client: &mut Client, point: &Point, slot: Option<Slot>, values: Option<&[u16]>) -> Result<Vec<u16>, Failure> {
    if slot.is_some_and(|slot| slot.space == TAGS) || client.reads_by_name() {
        return match values {
            Some(values) => client.write_tag(point, values).await.map(|()| values.to_vec()),
            None => client.read_tag(point).await,
        };
    }
    if let Some(slot) = slot {
        let Some(values) = values else {
            let cells = client.read_cells(slot, slot.cells(point) as u16).await?;
            return Ok(if slot.is_flag() { cells } else { slot.words_of(point, cells) });
        };
        let cells = if slot.is_flag() {
            values.to_vec()
        } else {
            slot.cells_of(point, values.to_vec())
        };
        return client.write_cells(slot, &cells).await.map(|()| values.to_vec());
    }
    match values {
        Some(values) => client.write(point.area, point.address, values).await.map(|()| values.to_vec()),
        None => client.read(point.area, point.address, point.span() as u16).await,
    }
}

fn load(folder: &Path, id: &str, port: Option<&str>) -> Result<(DeviceConfig, Map), String> {
    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let engine = Engine::open(folder)?;
    let state = engine.shared.state();
    let mut device = state.device(id)?.clone();
    if !TALKS.contains(&device.protocol.as_str()) {
        return Err(format!(
            "poll can only read {} devices, but {id} uses {}",
            TALKS.join(", "),
            device.protocol
        ));
    }
    if let Some(port) = port {
        if !matches!(endpoint(&device)?, Endpoint::Serial(_)) {
            return Err(format!("{id} does not use a serial port"));
        }
        device.options.insert("serial".into(), port.into());
    }
    let map = state.runnable(&device.map)?;
    Ok((device, map))
}

fn connect(device: &DeviceConfig, map: &Map, slots: &[Slot]) -> Result<Client, String> {
    let wait = Duration::from_secs(2);
    let address = reachable(device.address());
    let endpoint = endpoint(device)?;
    if let Some(master) = master::of(device)? {
        return Ok(match endpoint {
            Endpoint::Serial(_) => Client::serial(device.clone(), wait),
            Endpoint::Client(target) => Client::listen(target, &device.protocol, master, wait),
            _ => Client::station(address, master, wait),
        });
    }
    Ok(match endpoint {
        Endpoint::Serial(_) => Client::serial(device.clone(), wait),
        endpoint if device.protocol == MC => {
            let ascii = device.text("frame") == Some("3e-ascii");
            Client::mc(address, matches!(endpoint, Endpoint::Udp(_)), ascii, wait)
        }
        endpoint if device.protocol == FINS => {
            let node = device.number("node").unwrap_or(1.0) as u8;
            Client::fins(address, matches!(endpoint, Endpoint::Udp(_)), node, wait)
        }
        _ if device.protocol == ADS => {
            let port = device.number("amsPort").unwrap_or(851.0) as u16;
            Client::ads(address, protocol::ads::client::net_id(device)?, port, wait)
        }
        Endpoint::Client(target) if device.protocol == DDS => Client::dds(device, target, wait),
        Endpoint::Client(target) if device.protocol == GB28181 => Client::gb28181(device, target, wait),
        Endpoint::Client(target) => {
            let found = std::net::ToSocketAddrs::to_socket_addrs(&target);
            let address = found.ok().and_then(|mut found| found.next());
            broker(address.ok_or_else(|| format!("cannot find the server {target}"))?, device, wait)
        }
        _ if [MQTT, SPARKPLUG].contains(&device.protocol.as_str()) => broker(address, device, wait),
        _ if device.protocol == FOCAS => Client::focas(address, wait),
        _ if device.protocol == OPEN_PROTOCOL => Client::open_protocol(address, wait),
        _ if device.protocol == HTTP => Client::http(address, wait),
        _ if device.protocol == MTCONNECT => Client::mtconnect(address, wait),
        _ if device.protocol == TOLEDO => Client::toledo(address, device, wait),
        endpoint if CUSTOM.contains(&device.protocol.as_str()) => {
            let frame = Frame::new(device, &map.points, slots)?;
            Client::custom(address, matches!(endpoint, Endpoint::Udp(_)), frame, wait)
        }
        _ if device.protocol == COAP => Client::coap(address, device.text("payload") != Some("json"), wait),
        _ if device.protocol == DNP3 => Client::dnp3(address, protocol::dnp3::client::station(device), wait),
        _ if device.protocol == DLT645 || device.protocol == CJT188 => Client::meter_over_tcp(address, device, wait),
        _ if device.protocol == IEC61850 => Client::iec61850(address, protocol::iec61850::ied(device), wait),
        _ if device.protocol == IEC104 => {
            let common = device.number("commonAddress").unwrap_or(1.0) as u16;
            Client::iec104(address, common, wait)
        }
        _ if device.protocol == BACNET => Client::bacnet(address, wait),
        _ if device.protocol == OPCUA => Client::opcua(address, wait),
        _ if device.protocol == ENIP => Client::enip(address, wait),
        _ if device.protocol == MEWTOCOL => Client::mewtocol_over_tcp(address, device.unit_id, wait),
        _ if device.protocol == ASCII => Client::ascii_over_tcp(address, device.unit_id, wait),
        _ if device.protocol == S7 => Client::s7(address, wait),
        _ if device.protocol == RTU => Client::rtu_over_tcp(address, device.unit_id, wait),
        _ => Client::new(address, device.unit_id, wait),
    })
}

fn broker(address: std::net::SocketAddr, device: &DeviceConfig, wait: Duration) -> Client {
    if device.protocol == SPARKPLUG {
        Client::sparkplug(address, device, wait)
    } else {
        Client::mqtt(address, device, wait)
    }
}

fn endpoint(device: &DeviceConfig) -> Result<Endpoint, String> {
    protocol::get(&device.protocol)?.0.endpoint(device)
}

pub fn function(area: Area) -> u8 {
    match area {
        Area::Coil => 1,
        Area::Discrete => 2,
        Area::Holding => 3,
        Area::Input => 4,
    }
}
