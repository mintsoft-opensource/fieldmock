//! 프로토콜 하나는 이 폴더의 모듈 하나다. 모듈은 `Protocol` 을 구현하고 `registry.rs` 에 한 번 등록된다.
//! 값은 모두 `Bank` 에 있고, 프로토콜은 `Context` 로 자기 기기의 `Bank` 를 읽고 쓰며 프레임을 남긴다.

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use fieldmock_core::validate::{Issue, issue, validate};
use fieldmock_core::{DataType, Map, Point};
use serde::Serialize;
use serde_json::{Value as Json, json};
use tokio::task::JoinHandle;

use crate::bank::{Bank, Slot, TAGS};
use crate::engine::Shared;
use crate::fault::{Act, Kind, Want};
use crate::frames::{Frame, hex};
use crate::workspace::DeviceConfig;

mod registry;
pub mod transport;

pub mod ads;
pub mod bacnet;
pub mod cjt188;
pub mod coap;
pub mod custom;
pub mod dds;
pub mod dlt645;
pub mod dlt698;
pub mod dnp3;
pub mod enip;
pub mod ethercat;
pub mod fins;
pub mod focas;
pub mod gb28181;
pub mod gdw1376;
pub mod http;
pub mod iec104;
pub mod iec61850;
pub mod mc;
pub mod mewtocol;
pub mod modbus;
pub mod mqtt;
pub mod mtconnect;
pub mod opcda;
pub mod opcua;
pub mod openprotocol;
pub mod profinet;
pub mod s7;
pub mod s7plus;
pub mod sl651;
pub mod sparkplug;
pub mod toledo;

/// `protocol` 을 적지 않은 기기(0.0.1 의 workspace.yaml)가 쓰는 프로토콜
pub const DEFAULT: &str = "modbus-tcp";

pub type Starting = Pin<Box<dyn Future<Output = Result<Running, String>> + Send>>;

pub trait Protocol: Send + Sync + 'static {
    /// 화면과 MCP 가 보는 설명. 기기 설정 양식과 주소 도움말이 여기서 나온다.
    fn meta(&self) -> Meta;

    /// 항목의 주소를 읽는다. 메모리형 프로토콜은 자리를 돌려주고, 태그·객체형은 문법만 확인하고 `None` 을 돌려준다.
    /// 같은 `family` 의 프로토콜은 같은 결과를 내야 한다.
    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        if point.at.trim().is_empty() {
            return Err("the point needs an address".into());
        }
        Ok(None)
    }

    /// 변형의 주소 이동. 숫자 주소가 없는 프로토콜은 `None` 이다.
    fn shift(&self, _at: &str, _by: i64) -> Option<String> {
        None
    }

    /// 기기가 여는 곳. 같은 프로토콜의 기기가 같은 곳을 쓰면 서버 하나를 함께 쓴다(`Meta::shared`).
    fn endpoint(&self, device: &DeviceConfig) -> Result<Endpoint, String> {
        endpoint_of(&self.meta(), device)
    }

    /// 한 서버를 함께 쓰는 기기를 구분하는 값. 기본은 `unitId`, 그것을 쓰지 않는 프로토콜은 `options.address` 다.
    fn station(&self, device: &DeviceConfig) -> String {
        match self.meta().unit {
            Some(_) => device.unit_id.to_string(),
            None => device.text("address").unwrap_or_default().to_string(),
        }
    }

    /// 서버(또는 바깥으로 나가는 클라이언트)를 띄운다. 돌려준 `Running` 을 버리면 멈춰야 한다.
    fn start(&self, ctx: Context) -> Starting {
        let meta = self.meta();
        drop(ctx);
        Box::pin(async move {
            Err(match meta.support {
                Support::NotFeasible => unfeasible(&meta),
                _ => format!("{} is not implemented in this build", meta.name),
            })
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Support {
    /// 보통의 클라이언트가 접속해 읽고 쓴다
    Full,
    /// 일부 서비스만 된다. `Meta::note` 가 범위를 말한다
    Partial,
    /// 이 구조로는 만들 수 없다. `Meta::note` 가 이유를 말한다
    NotFeasible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Transport {
    Tcp,
    Udp,
    Serial,
    /// 바깥 서버(브로커, 주국)로 접속해 나간다
    Client,
    /// 이더넷 2계층. 0.0.2 에는 구현이 없다
    Raw,
}

impl Transport {
    fn name(self) -> &'static str {
        match self {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
            Transport::Serial => "serial",
            Transport::Client => "client",
            Transport::Raw => "raw",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    Text,
    Number,
    Select,
    Flag,
}

/// 기기 설정 양식의 칸 하나. 값은 `DeviceConfig::options[key]` 에 들어간다.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub default: Json,
    pub choices: Vec<&'static str>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub required: bool,
    pub help: &'static str,
}

impl Field {
    fn new(key: &'static str, label: &'static str, kind: FieldKind, default: Json) -> Self {
        Field {
            key,
            label,
            kind,
            default,
            choices: Vec::new(),
            min: None,
            max: None,
            required: false,
            help: "",
        }
    }

    pub fn text(key: &'static str, label: &'static str, default: &str) -> Self {
        Field::new(key, label, FieldKind::Text, json!(default))
    }

    pub fn number(key: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> Self {
        Field {
            min: Some(min),
            max: Some(max),
            ..Field::new(key, label, FieldKind::Number, json!(default))
        }
    }

    /// 첫 선택지가 기본값이다.
    pub fn select(key: &'static str, label: &'static str, choices: &[&'static str]) -> Self {
        Field {
            choices: choices.to_vec(),
            ..Field::new(key, label, FieldKind::Select, json!(choices.first()))
        }
    }

    pub fn flag(key: &'static str, label: &'static str, default: bool) -> Self {
        Field::new(key, label, FieldKind::Flag, json!(default))
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub fn help(mut self, help: &'static str) -> Self {
        self.help = help;
        self
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    pub label: &'static str,
    pub min: u8,
    pub max: u8,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub id: &'static str,
    pub name: &'static str,
    /// 맵의 `family` 와 같아야 그 맵으로 기기를 띄울 수 있다
    pub family: &'static str,
    pub support: Support,
    /// 이 빌드에 구현이 들어 있는지
    pub ready: bool,
    /// 지원 범위나 만들 수 없는 이유
    pub note: &'static str,
    pub transports: Vec<Transport>,
    /// 규격의 포트
    pub standard_port: Option<u16>,
    /// 새 기기에 채우는 포트. 관리자 권한이 필요 없는 번호다
    pub default_port: Option<u16>,
    /// 여러 기기가 한 포트를 함께 쓰는지. `unit` 이 있으면 `unitId` 로, 없으면 `options.address` 로 구분된다
    pub shared: bool,
    /// `unitId` 의 뜻. 없으면 이 프로토콜은 `unitId` 를 쓰지 않는다
    pub unit: Option<Station>,
    pub fields: Vec<Field>,
    /// 주소 문법. `modbus` 는 영역과 0부터 시작하는 주소를 쓰고 나머지는 `Point::at` 에 적는다
    pub address: &'static str,
    pub examples: Vec<&'static str>,
    /// 새 맵의 32·64비트 기본 순서
    pub order: &'static str,
    /// 판독 비교 방식: `wire` 는 내장 클라이언트로 실제 통신, `store` 는 값 저장소를 읽는 쪽 맵으로 해석
    pub verify: &'static str,
    /// 재현할 수 있는 장애. 이 기기가 여는 곳에서 되는 것은 `faults` 함수가 고른다
    pub faults: Vec<Kind>,
}

impl Meta {
    pub fn new(id: &'static str, name: &'static str, family: &'static str, support: Support) -> Self {
        Meta {
            id,
            name,
            family,
            support,
            ready: false,
            note: "",
            transports: Vec::new(),
            standard_port: None,
            default_port: None,
            shared: false,
            unit: None,
            fields: Vec::new(),
            address: "",
            examples: Vec::new(),
            order: "ABCD",
            verify: "store",
            faults: Vec::new(),
        }
    }

    fn over(mut self, transport: Transport, standard: u16, default: u16) -> Self {
        self.transports.push(transport);
        if standard != 0 {
            self.standard_port.get_or_insert(standard);
        }
        if default != 0 {
            self.default_port.get_or_insert(default);
        }
        self
    }

    pub fn tcp(self, standard: u16, default: u16) -> Self {
        self.over(Transport::Tcp, standard, default)
    }

    pub fn udp(self, standard: u16, default: u16) -> Self {
        self.over(Transport::Udp, standard, default)
    }

    /// 직렬 포트. 설정 칸(`serial`, `baud`, `dataBits`, `parity`, `stopBits`)이 함께 붙는다.
    pub fn serial(mut self) -> Self {
        self.fields.extend(transport::serial_fields());
        self.over(Transport::Serial, 0, 0)
    }

    /// 바깥 서버로 나가는 접속. 대상은 `options.target` (`host:port`) 이다.
    pub fn client(mut self, target: &'static str) -> Self {
        self.fields
            .push(Field::text("target", "Server address", target).help("host:port of the server this device connects to"));
        self.over(Transport::Client, 0, 0)
    }

    pub fn raw(self) -> Self {
        self.over(Transport::Raw, 0, 0)
    }

    /// 여러 기기가 한 서버를 함께 쓰고 `unitId` 로 구분된다.
    pub fn shared(mut self, label: &'static str, min: u8, max: u8) -> Self {
        self.shared = true;
        self.unit = Some(Station { label, min, max });
        self
    }

    /// 여러 기기가 한 서버를 함께 쓰고 `options.address` 로 구분된다.
    pub fn multidrop(mut self) -> Self {
        self.shared = true;
        self
    }

    pub fn field(mut self, field: Field) -> Self {
        self.fields.push(field);
        self
    }

    pub fn address(mut self, syntax: &'static str, examples: &[&'static str]) -> Self {
        self.address = syntax;
        self.examples = examples.to_vec();
        self
    }

    pub fn order(mut self, order: &'static str) -> Self {
        self.order = order;
        self
    }

    pub fn note(mut self, note: &'static str) -> Self {
        self.note = note;
        self
    }

    pub fn verify(mut self, verify: &'static str) -> Self {
        self.verify = verify;
        self
    }

    pub fn faults(mut self, faults: &[Kind]) -> Self {
        self.faults = faults.to_vec();
        self
    }

    pub fn ready(mut self) -> Self {
        self.ready = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Endpoint {
    Tcp(SocketAddr),
    Udp(SocketAddr),
    /// 직렬 포트 이름 (`COM3`, `/dev/ttyUSB0`)
    Serial(String),
    /// 접속해 나갈 서버 (`host:port`)
    Client(String),
    /// 네트워크 인터페이스 이름
    Raw(String),
}

impl Endpoint {
    /// 이 컴퓨터 밖에서 닿지 않는 곳인지. 아니면 앱에서 사용자가 직접 골라야 한다.
    pub fn is_local(&self) -> bool {
        match self {
            Endpoint::Tcp(address) | Endpoint::Udp(address) => address.ip().is_loopback(),
            Endpoint::Client(target) => {
                let host = target.rsplit_once(':').map_or(target.as_str(), |(host, _)| host);
                let host = host.trim_start_matches('[').trim_end_matches(']');
                host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
            }
            Endpoint::Serial(_) | Endpoint::Raw(_) => false,
        }
    }

    /// 한 번에 한 서버만 잡을 수 있는 자원인지
    pub fn is_exclusive(&self) -> bool {
        !matches!(self, Endpoint::Client(_))
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::Tcp(address) => write!(f, "{address}"),
            Endpoint::Udp(address) => write!(f, "udp {address}"),
            Endpoint::Serial(port) => write!(f, "serial port {port}"),
            Endpoint::Client(target) => write!(f, "server {target}"),
            Endpoint::Raw(interface) => write!(f, "interface {interface}"),
        }
    }
}

/// `options.transport` 가 있으면 그것을, 없으면 `serial`·`interface` 가 적힌 쪽을,
/// 그것도 없으면 `Meta::transports` 에서 직렬·2계층이 아닌 첫 번째를 고른다.
pub fn endpoint_of(meta: &Meta, device: &DeviceConfig) -> Result<Endpoint, String> {
    let has = |transport| meta.transports.contains(&transport);
    let transport = match device.text("transport") {
        Some(name) => *meta
            .transports
            .iter()
            .find(|transport| transport.name() == name)
            .ok_or_else(|| format!("{} does not run over {name}", meta.name))?,
        None if has(Transport::Serial) && device.text("serial").is_some() => Transport::Serial,
        None if has(Transport::Raw) && device.text("interface").is_some() => Transport::Raw,
        None => *meta
            .transports
            .iter()
            .find(|transport| !matches!(transport, Transport::Serial | Transport::Raw))
            .or(meta.transports.first())
            .ok_or_else(|| format!("{} cannot be run: {}", meta.name, meta.note))?,
    };
    let option = |key: &str, what: &str| {
        let default = || meta.fields.iter().find(|field| field.key == key)?.default.as_str();
        device
            .text(key)
            .or_else(default)
            .filter(|text| !text.is_empty())
            .map(String::from)
            .ok_or_else(|| format!("{} needs {what}", meta.name))
    };
    Ok(match transport {
        Transport::Tcp => Endpoint::Tcp(device.address()),
        Transport::Udp => Endpoint::Udp(device.address()),
        Transport::Serial => Endpoint::Serial(option("serial", "a serial port")?),
        Transport::Client => Endpoint::Client(option("target", "the address of the server to connect to")?),
        Transport::Raw => Endpoint::Raw(option("interface", "a network interface")?),
    })
}

/// 서버 하나를 가리킨다. 포트를 함께 쓰지 않는 프로토콜은 기기마다 서버가 따로다.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub protocol: &'static str,
    pub endpoint: Endpoint,
    pub device: Option<String>,
}

/// 기기가 앉는 자리: 서버와 그 안에서의 구분 값
pub struct Seat {
    pub key: Key,
    pub station: String,
    by_unit: bool,
}

impl Seat {
    /// 두 기기를 함께 띄울 수 없으면 이유를 말한다. `name` 은 먼저 자리를 잡은 기기의 이름이다.
    pub fn clash(&self, other: &Seat, name: &str, device: &DeviceConfig) -> Option<String> {
        if self.key.endpoint != other.key.endpoint || !self.key.endpoint.is_exclusive() {
            return None;
        }
        if self.key != other.key {
            return Some(format!("{name} already uses {}", self.key.endpoint));
        }
        if self.station != other.station {
            return None;
        }
        Some(if self.by_unit {
            format!("{name} already uses unit {} on port {}", device.unit_id, device.port)
        } else {
            format!("{name} already uses address {} on {}", self.station, self.key.endpoint)
        })
    }
}

pub fn all() -> &'static [&'static dyn Protocol] {
    registry::ALL
}

pub fn metas() -> &'static [Meta] {
    static METAS: LazyLock<Vec<Meta>> = LazyLock::new(|| registry::ALL.iter().map(|protocol| protocol.meta()).collect());
    &METAS
}

/// 화면과 도구에 주는 목록. 설명에 어떤 기능이 맞는지를 더한다.
pub fn list() -> Vec<Json> {
    let traits = |protocol: &dyn Protocol, meta: &Meta| {
        let points = meta.examples.iter().map(|at| Point::tag("p", at, DataType::Uint16));
        // 메모리형이면 바이트 순서와 없는 주소의 응답을 정할 수 있다
        let memory = meta.family == "modbus" || points.clone().any(|point| matches!(protocol.locate(&point), Ok(Some(_))));
        let shift = meta.family == "modbus" || points.clone().any(|point| protocol.shift(&point.at, 1).is_some());
        (memory, shift)
    };
    metas()
        .iter()
        .zip(registry::ALL)
        .map(|(meta, protocol)| {
            let (memory, shift) = traits(*protocol, meta);
            let mut out = serde_json::to_value(meta).unwrap_or_default();
            out["memory"] = json!(memory);
            out["shift"] = json!(shift);
            out
        })
        .collect()
}

/// 이 기기에서 재현할 수 있는 장애. 접속이 없는 곳은 끊을 수 없다
pub fn faults(device: &DeviceConfig) -> Vec<Kind> {
    let Ok((protocol, meta)) = get(&device.protocol) else {
        return Vec::new();
    };
    let connected = matches!(protocol.endpoint(device), Ok(Endpoint::Tcp(_) | Endpoint::Client(_)));
    meta.faults
        .iter()
        .copied()
        .filter(|kind| *kind != Kind::Close || connected)
        .collect()
}

/// 기기 설정의 `options` 가 프로토콜이 아는 칸과 맞는지 본다.
pub fn check_options(device: &DeviceConfig) -> Result<(), String> {
    let (_, meta) = get(&device.protocol)?;
    if let Some(unit) = &meta.unit
        && !(unit.min..=unit.max).contains(&device.unit_id)
    {
        return Err(format!(
            "{}: {} is outside {} to {}",
            unit.label, device.unit_id, unit.min, unit.max
        ));
    }
    for (key, value) in &device.options {
        if key == "transport" {
            continue;
        }
        let known = meta.fields.iter().find(|field| field.key == key);
        let field = known.ok_or_else(|| format!("{} has no option named {key}", meta.name))?;
        let text = value.as_str().map_or_else(|| value.to_string(), |text| text.trim().to_string());
        match field.kind {
            FieldKind::Number => {
                let number = device.number(key).filter(|number| number.is_finite());
                let number = number.ok_or_else(|| format!("{}: \"{text}\" is not a number", field.label))?;
                let (min, max) = (field.min.unwrap_or(f64::MIN), field.max.unwrap_or(f64::MAX));
                if number < min || number > max {
                    return Err(format!("{}: {text} is outside {min} to {max}", field.label));
                }
            }
            FieldKind::Select if !field.choices.contains(&text.as_str()) => {
                return Err(format!("{}: choose one of {}", field.label, field.choices.join(", ")));
            }
            // 숫자로 두면 앞의 0 이 사라지고, 읽는 쪽은 값이 없다고 본다
            FieldKind::Text if !value.is_string() => {
                return Err(format!("{}: put {text} in quotes", field.label));
            }
            FieldKind::Flag if !matches!(text.as_str(), "true" | "false") => {
                return Err(format!("{}: \"{text}\" is not a true/false value", field.label));
            }
            _ => {}
        }
    }
    let default = |field: &Field| field.default.as_str().is_some_and(|text| !text.is_empty());
    match meta
        .fields
        .iter()
        .find(|field| field.required && !default(field) && device.text(field.key).is_none() && device.number(field.key).is_none())
    {
        Some(field) => Err(format!("{} needs a value for {}", meta.name, field.label)),
        None => Ok(()),
    }
}

pub fn get(id: &str) -> Result<(&'static dyn Protocol, &'static Meta), String> {
    metas()
        .iter()
        .position(|meta| meta.id == id)
        .map(|index| (registry::ALL[index], &metas()[index]))
        .ok_or_else(|| format!("unknown protocol {id}"))
}

/// 주소 체계를 맡은 프로토콜
pub fn family(name: &str) -> Option<(&'static dyn Protocol, &'static Meta)> {
    let index = metas().iter().position(|meta| meta.family == name)?;
    Some((registry::ALL[index], &metas()[index]))
}

fn unfeasible(meta: &Meta) -> String {
    format!("{} cannot be simulated: {}", meta.name, meta.note)
}

pub fn seat(device: &DeviceConfig) -> Result<Seat, String> {
    let (protocol, meta) = get(&device.protocol)?;
    if meta.support == Support::NotFeasible {
        return Err(unfeasible(meta));
    }
    let endpoint = protocol.endpoint(device)?;
    Ok(Seat {
        key: Key {
            protocol: meta.id,
            endpoint,
            device: (!meta.shared).then(|| device.id.clone()),
        },
        station: protocol.station(device),
        by_unit: meta.unit.is_some(),
    })
}

pub fn shift(family_name: &str, at: &str, by: i64) -> Option<String> {
    family(family_name)?.0.shift(at, by)
}

/// 같은 객체를 다르게 적은 주소(`ai:01`, `AI:1`)를 한 가지 글자로 바꾼다
pub fn canonical(family_name: &str, at: &str) -> String {
    shift(family_name, at.trim(), 0).unwrap_or_else(|| at.trim().into())
}

/// 항목마다 값 저장소의 자리를 정한다. 주소가 없거나 읽을 수 없는 항목도 값은 가질 수 있게 태그 자리를 준다.
pub fn layout(map: &Map) -> Vec<Slot> {
    let protocol = family(&map.family).map(|(protocol, _)| protocol);
    let mut next = 0u32;
    map.points
        .iter()
        .map(|point| {
            protocol
                .and_then(|protocol| protocol.locate(point).ok().flatten())
                .unwrap_or_else(|| {
                    let slot = Slot::word(TAGS, next);
                    next = next.saturating_add(point.span() as u32);
                    slot
                })
        })
        .collect()
}

/// 맵 검사. 공통 규칙은 core 가, 주소 문법과 겹침은 프로토콜이 본다.
pub fn check(map: &Map) -> Vec<Issue> {
    let mut issues = validate(map);
    if map.is_modbus() {
        return issues;
    }
    let Some((protocol, _)) = family(&map.family) else {
        issues.push(issue(
            "family",
            vec![],
            &map.family,
            format!("no protocol uses {} addresses", map.family),
        ));
        return issues;
    };
    let mut placed: Vec<(usize, &Point, Slot)> = Vec::new();
    let mut tags = BTreeSet::new();
    for (row, point) in map.points.iter().enumerate().filter(|(_, point)| !point.at.trim().is_empty()) {
        match protocol.locate(point) {
            Err(error) => issues.push(issue("at", vec![row], &point.at, format!("{}: {error}", point.name))),
            Ok(Some(slot)) => {
                if (slot.bit.is_some() || slot.unit == crate::bank::Unit::Bit) && point.data_type != DataType::Bool {
                    let message = format!("{}: a bit address holds a bool point only", point.name);
                    issues.push(issue("bitArea", vec![row], &point.at, message));
                }
                placed.push((row, point, slot));
            }
            Ok(None) => {
                if !tags.insert(canonical(&map.family, &point.at)) {
                    let message = format!("{}: the address {} is used more than once", point.name, point.at.trim());
                    issues.push(issue("overlap", vec![row], &point.at, message));
                }
            }
        }
    }
    placed.sort_by_key(|(row, _, slot)| (slot.space, slot.offset, *row));
    for (index, (row, point, slot)) in placed.iter().enumerate() {
        let end = u64::from(slot.offset) + slot.cells(point) as u64;
        for (other_row, other, other_slot) in &placed[index + 1..] {
            if other_slot.space != slot.space || u64::from(other_slot.offset) >= end {
                break;
            }
            let separate_bits = matches!((slot.bit, other_slot.bit), (Some(a), Some(b)) if a != b);
            if !separate_bits {
                let message = format!("{} and {} overlap at {}", point.name, other.name, other.at.trim());
                issues.push(issue(
                    "overlap",
                    vec![*row, *other_row],
                    format!("{} · {}", point.name, other.name),
                    message,
                ));
            }
        }
    }
    issues
}

/// 상대가 보낸 긴 경로나 토픽이 로그에 그대로 쌓이지 않게 한다
fn shorten(mut summary: String) -> String {
    const MAX: usize = 300;
    if let Some((end, _)) = summary.char_indices().nth(MAX) {
        summary.truncate(end);
        summary.push('…');
        summary.shrink_to_fit();
    }
    summary
}

/// 프레임 로그 한 줄에 넣을 내용
#[derive(Default)]
pub struct Record<'a> {
    pub peer: String,
    pub unit: u8,
    pub device: Option<String>,
    pub request: &'a [u8],
    pub response: Option<&'a [u8]>,
    pub summary: String,
    /// 프로토콜의 오류 코드
    pub exception: Option<u8>,
    /// 응답하지 않은 이유: `unknownUnit` | `malformed`
    pub problem: Option<&'static str>,
    /// 서버가 스스로 보낸 것, 받았다는 확인, 접속을 맺고 끊는 절차다. 기록에는 남기고 클라이언트의 요청으로 세지 않는다
    pub unasked: bool,
    /// 이 요청에 일어난 장애
    pub act: Act,
}

/// 서버 하나가 엔진을 보는 창. 복제해서 접속마다 들고 다닌다.
#[derive(Clone)]
pub struct Context {
    shared: Arc<Shared>,
    key: Key,
}

impl Context {
    pub(crate) fn new(shared: Arc<Shared>, key: Key) -> Self {
        Context { shared, key }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.key.endpoint
    }

    fn serves(&self, device: &DeviceConfig) -> bool {
        device.protocol == self.key.protocol && seat(device).is_ok_and(|seat| seat.key == self.key)
    }

    /// 이 서버가 맡은, 실행 중인 기기의 설정
    pub fn devices(&self) -> Vec<DeviceConfig> {
        let state = self.shared.state();
        let running = |device: &&DeviceConfig| state.banks.contains_key(&device.id) && self.serves(device);
        state.devices.iter().filter(running).cloned().collect()
    }

    /// `pick` 이 고른 기기의 값 저장소로 `run` 을 부른다. 그런 기기가 없으면 `None`.
    /// 엔진 전체를 잠그므로 `run` 안에서 기다리거나 오래 걸리는 일을 하지 않는다.
    pub fn with<R>(&self, pick: impl Fn(&DeviceConfig) -> bool, run: impl FnOnce(&DeviceConfig, &mut Bank) -> R) -> Option<R> {
        let mut state = self.shared.state();
        let state = &mut *state;
        let device = state
            .devices
            .iter()
            .find(|device| state.banks.contains_key(&device.id) && self.serves(device) && pick(device))?;
        Some(run(device, state.banks.get_mut(&device.id)?))
    }

    /// `unitId` 로 고른 기기
    pub fn unit<R>(&self, unit: u8, run: impl FnOnce(&DeviceConfig, &mut Bank) -> R) -> Option<R> {
        self.with(|device| device.unit_id == unit, run)
    }

    /// 포트를 함께 쓰지 않는 프로토콜의 기기 하나
    pub fn only<R>(&self, run: impl FnOnce(&DeviceConfig, &mut Bank) -> R) -> Option<R> {
        self.with(|_| true, run)
    }

    /// `want` 를 하려는 요청에 일어날 장애를 정한다
    pub fn act(&self, pick: impl Fn(&DeviceConfig) -> bool, want: impl Into<Option<Want>>) -> Act {
        let want = want.into();
        self.with(pick, |_, bank| bank.fault.as_ref().map(|fault| fault.roll(want)))
            .flatten()
            .unwrap_or_default()
    }

    /// `with` 와 같지만 기기에 걸린 장애를 겪는다. 거절하거나 끊을 요청은 빈 저장소가 받아 값을 바꾸지 않는다.
    pub fn ask<R>(
        &self,
        pick: impl Fn(&DeviceConfig) -> bool,
        want: impl Into<Option<Want>>,
        run: impl FnOnce(&DeviceConfig, &mut Bank) -> R,
    ) -> Option<(R, Act)> {
        let want = want.into();
        self.with(pick, |device, bank| {
            let act = bank.fault.as_ref().map(|fault| fault.roll(want)).unwrap_or_default();
            let done = if act.rejects() {
                run(device, &mut bank.blank())
            } else {
                run(device, bank)
            };
            (done, act)
        })
    }

    /// 스스로 값을 내보내는 기기가 지금 보내지 않아야 하는지
    pub fn holds_back(&self) -> Act {
        self.act(|_| true, Want::Read)
    }

    pub fn log(&self, record: Record) {
        self.shared.state().frames.push(Frame {
            seq: 0,
            time: 0,
            protocol: self.key.protocol,
            peer: record.peer,
            listener: self.key.endpoint.to_string(),
            unit: record.unit,
            device: record.device,
            request: hex(record.request),
            response: record.response.filter(|_| !record.act.mutes()).map(hex),
            summary: shorten(record.summary),
            exception: record.exception,
            problem: record.problem,
            fault: record.act.kind(),
            unasked: record.unasked,
        });
    }
}

/// 떠 있는 서버. 버리면 멈춘다.
pub struct Running(JoinHandle<()>);

impl Running {
    /// 서버의 모든 일을 품은 태스크 하나를 넘긴다. 하위 태스크는 `JoinSet` 에 두어 함께 끝나게 한다.
    pub fn new(task: JoinHandle<()>) -> Self {
        Running(task)
    }

    /// 포트가 실제로 닫힐 때까지 기다린다.
    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}
