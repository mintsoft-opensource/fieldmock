//! 주소(`LD0/MMXU1.TotW.mag.f[MX]`)와 MMS 이름(`MMXU1$MX$TotW$mag$f`, IEC 61850-8-1 7.3), 그리고 값의 부호화

use std::collections::BTreeMap;

use fieldmock_core::{DataType, Map, Point, Value};

use super::ber::{int, read_int, tlv};
use crate::bank::Bank;
use crate::protocol::opcua::raw_value;

/// 제어(`CO`)와 제어 블록(`RP`, `BR`, `GO` 등)은 따로 정해진 구조가 필요해 받지 않는다.
const CONSTRAINTS: [&str; 12] = ["ST", "MX", "SP", "SV", "CF", "DC", "SG", "SE", "SR", "OR", "BL", "EX"];
/// MMS 이름의 최대 길이 (IEC 61850-8-1)
const MAX_NAME: usize = 64;

#[derive(Debug, PartialEq)]
pub struct Address {
    pub device: String,
    /// `MMXU1`, `MX`, `TotW`, `mag`, `f`
    pub path: Vec<String>,
}

pub fn parse(at: &str) -> Result<Address, String> {
    let wrong = || format!("\"{at}\" is not an address such as LD0/MMXU1.TotW.mag.f[MX]");
    let (reference, constraint) = at.trim().strip_suffix(']').and_then(|at| at.split_once('[')).ok_or_else(wrong)?;
    let (device, names) = reference.split_once('/').ok_or_else(wrong)?;
    let mut path: Vec<String> = names.split('.').map(String::from).collect();
    let valid = |name: &str| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if path.len() < 3 || !valid(device) || !path.iter().all(|name| valid(name)) {
        return Err(wrong());
    }
    if !CONSTRAINTS.contains(&constraint) {
        return Err(format!("the functional constraint must be one of {}", CONSTRAINTS.join(", ")));
    }
    path.insert(1, constraint.into());
    if path.join("$").len() > MAX_NAME || device.len() > MAX_NAME / 2 {
        return Err(format!("the address is longer than the {MAX_NAME} characters MMS allows"));
    }
    Ok(Address {
        device: device.into(),
        path,
    })
}

/// MMS 로 보내는 꼴
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Bool,
    Int(u8),
    Uint(u8),
    Float,
    Double,
    Text(u16),
    /// `q`: 13비트. 값의 비트 n 이 비트열의 n 번째다(0·1 유효성, 11 시험)
    Quality,
    /// `t`: UtcTime. uint32 는 초, uint64 는 밀리초
    Time {
        millis: bool,
    },
    /// 이중점: 0 중간, 1 열림, 2 닫힘, 3 이상
    Position,
}

pub fn kind(path: &[String], point: &Point) -> Kind {
    let last = path.last().map(String::as_str);
    let object = path.get(2).map_or("", String::as_str);
    let double = path.len() == 4 && last == Some("stVal") && (object.starts_with("Pos") || object.starts_with("DPCSO"));
    match point.data_type {
        DataType::Uint16 if last == Some("q") => Kind::Quality,
        DataType::Uint32 if last == Some("t") => Kind::Time { millis: false },
        DataType::Uint64 if last == Some("t") => Kind::Time { millis: true },
        kind if double && kind.is_integer() => Kind::Position,
        DataType::Bool => Kind::Bool,
        DataType::Int8 => Kind::Int(8),
        DataType::Int16 => Kind::Int(16),
        DataType::Int32 => Kind::Int(32),
        DataType::Int64 => Kind::Int(64),
        DataType::Uint8 => Kind::Uint(8),
        DataType::Uint16 => Kind::Uint(16),
        DataType::Uint32 => Kind::Uint(32),
        DataType::Uint64 => Kind::Uint(64),
        DataType::Float32 => Kind::Float,
        DataType::Float64 => Kind::Double,
        DataType::String => Kind::Text(point.length.unwrap_or(2)),
    }
}

#[derive(Debug, PartialEq)]
pub enum Node {
    Leaf { name: String, kind: Kind },
    Branch(Vec<(String, Node)>),
}

#[derive(Debug)]
pub struct Domain {
    root: Node,
    /// 모든 이름. 정렬하면 부모가 자식보다 앞선다(`$` 가 글자·숫자보다 작다).
    pub names: Vec<String>,
}

/// MMS 도메인(IED 이름 + 논리 장치)과 그 안의 변수
#[derive(Debug, Default)]
pub struct Model {
    pub domains: BTreeMap<String, Domain>,
    /// 다른 항목과 겹쳐 놓지 못한 항목
    pub misplaced: Vec<String>,
}

impl Model {
    pub fn new(map: &Map, ied: &str) -> Self {
        let mut model = Model::default();
        for point in &map.points {
            let Ok(address) = parse(&point.at) else { continue };
            let domain = model.domains.entry(format!("{ied}{}", address.device)).or_insert_with(|| Domain {
                root: Node::Branch(Vec::new()),
                names: Vec::new(),
            });
            let leaf = Node::Leaf {
                name: point.name.clone(),
                kind: kind(&address.path, point),
            };
            if !place(&mut domain.root, &address.path, leaf) {
                model.misplaced.push(point.name.clone());
            }
        }
        for domain in model.domains.values_mut() {
            list(&domain.root, "", &mut domain.names);
            domain.names.sort_unstable();
        }
        model
    }

    pub fn find(&self, domain: &str, item: &str) -> Option<&Node> {
        item.split('$').try_fold(&self.domains.get(domain)?.root, |node, name| match node {
            Node::Branch(children) => children.iter().find(|(child, _)| child == name).map(|(_, child)| child),
            Node::Leaf { .. } => None,
        })
    }
}

fn place(node: &mut Node, path: &[String], leaf: Node) -> bool {
    let (Node::Branch(children), Some((name, rest))) = (node, path.split_first()) else {
        return false;
    };
    let row = children.iter().position(|(child, _)| child == name);
    match (row.and_then(|row| children.get_mut(row)), rest.is_empty()) {
        (Some(_), true) => false,
        (None, true) => {
            children.push((name.clone(), leaf));
            true
        }
        (Some((_, child)), false) => place(child, rest, leaf),
        (None, false) => {
            let mut child = Node::Branch(Vec::new());
            let placed = place(&mut child, rest, leaf);
            children.push((name.clone(), child));
            placed
        }
    }
}

fn list(node: &Node, prefix: &str, names: &mut Vec<String>) {
    let Node::Branch(children) = node else { return };
    for (name, child) in children {
        let full = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}${name}")
        };
        list(child, &full, names);
        names.push(full);
    }
}

impl Node {
    /// `Data` (ISO 9506-2 14.4.2)
    pub fn data(&self, bank: &Bank) -> Vec<u8> {
        match self {
            Node::Branch(children) => super::ber::group(0xa2, &children.iter().map(|(_, child)| child.data(bank)).collect::<Vec<_>>()),
            Node::Leaf { name, kind } => {
                let value = bank.map.point(name).map(|point| raw_value(bank, point));
                kind.encode(&value.unwrap_or(Value::Int(0)))
            }
        }
    }

    /// `TypeDescription` (ISO 9506-2 14.4.1)
    pub fn description(&self) -> Vec<u8> {
        match self {
            Node::Branch(children) => {
                let one = |(name, child): &(String, Node)| {
                    let parts = [tlv(0x80, name.as_bytes()), tlv(0xa1, &child.description())];
                    super::ber::group(0x30, &parts)
                };
                tlv(0xa2, &super::ber::group(0xa1, &children.iter().map(one).collect::<Vec<_>>()))
            }
            Node::Leaf { kind, .. } => kind.description(),
        }
    }
}

impl Kind {
    fn description(self) -> Vec<u8> {
        match self {
            Kind::Bool => tlv(0x83, &[]),
            // 음수는 "최대 n" 이라는 뜻이다
            Kind::Quality => int(0x84, -13),
            Kind::Position => int(0x84, -2),
            Kind::Int(bits) => int(0x85, bits.into()),
            Kind::Uint(bits) => int(0x86, bits.into()),
            Kind::Float => tlv(0xa7, &[2, 1, 32, 2, 1, 8]),
            Kind::Double => tlv(0xa7, &[2, 1, 64, 2, 1, 11]),
            Kind::Text(length) => int(0x8a, -i128::from(length)),
            Kind::Time { .. } => tlv(0x91, &[]),
        }
    }

    pub fn encode(self, value: &Value) -> Vec<u8> {
        let whole = value.as_i128().unwrap_or(0);
        let real = value.as_f64().unwrap_or(0.0);
        match self {
            Kind::Bool => tlv(0x83, &[if value.as_bool().unwrap_or(false) { 0xff } else { 0 }]),
            Kind::Int(_) => int(0x85, whole),
            Kind::Uint(_) => int(0x86, whole),
            // 첫 바이트는 지수의 비트 수다
            Kind::Float => tlv(0x87, &[&[8], &(real as f32).to_be_bytes()[..]].concat()),
            Kind::Double => tlv(0x87, &[&[11], &real.to_be_bytes()[..]].concat()),
            Kind::Text(_) => {
                let printable = |letter: char| if (' '..='~').contains(&letter) { letter as u8 } else { b'?' };
                tlv(0x8a, &value.to_string().chars().map(printable).collect::<Vec<_>>())
            }
            Kind::Quality => {
                let bits = (whole as u16).reverse_bits() & 0xfff8;
                tlv(0x84, &[&[3], &bits.to_be_bytes()[..]].concat())
            }
            Kind::Position => tlv(0x84, &[6, (whole as u8 & 3) << 6]),
            Kind::Time { millis } => {
                let whole = whole.max(0) as u64;
                let (seconds, rest) = if millis { (whole / 1000, whole % 1000) } else { (whole, 0) };
                let fraction = ((rest << 24).div_ceil(1000)) as u32;
                // 마지막 바이트: 시각 정확도 10비트(약 1ms), 오류 표시 없음
                let time = [&(seconds as u32).to_be_bytes()[..], &fraction.to_be_bytes()[1..], &[10]].concat();
                tlv(0x91, &time)
            }
        }
    }

    /// 받은 `Data` 를 배율 적용 전의 값으로. 타입이 다르면 `None`.
    pub fn decode(self, tag: u32, content: &[u8]) -> Option<Value> {
        match (self, tag) {
            (Kind::Bool, 0x83) => match content {
                [byte] => Some(Value::Bool(*byte != 0)),
                _ => None,
            },
            (Kind::Int(_), 0x85) => read_int(content).map(Value::from_i128),
            (Kind::Uint(_), 0x86) => read_int(content).filter(|value| *value >= 0).map(Value::from_i128),
            (Kind::Float, 0x87) => {
                let digits = content.strip_prefix(&[8])?.try_into().ok()?;
                Some(Value::Float(f32::from_be_bytes(digits).into()))
            }
            (Kind::Double, 0x87) => {
                let digits = content.strip_prefix(&[11])?.try_into().ok()?;
                Some(Value::Float(f64::from_be_bytes(digits)))
            }
            (Kind::Text(_), 0x8a) => String::from_utf8(content.to_vec()).ok().map(Value::Text),
            (Kind::Quality, 0x84) => match content {
                [3, high, low] => Some(Value::Int((u16::from_be_bytes([*high, *low]) & 0xfff8).reverse_bits().into())),
                _ => None,
            },
            (Kind::Position, 0x84) => match content {
                [6, bits] => Some(Value::Int((bits >> 6).into())),
                _ => None,
            },
            (Kind::Time { millis }, 0x91) => {
                let bytes: [u8; 8] = content.try_into().ok()?;
                let whole = u64::from_be_bytes(bytes);
                let (seconds, fraction) = (whole >> 32, whole >> 8 & 0xff_ffff);
                Some(Value::Uint(if millis {
                    seconds * 1000 + ((fraction * 1000) >> 24)
                } else {
                    seconds
                }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::iec61850::ber::take;

    #[test]
    fn addresses_become_mms_names() {
        let address = parse(" LD0/MMXU1.TotW.mag.f[MX] ").unwrap();
        assert_eq!(
            (address.device.as_str(), address.path.join("$").as_str()),
            ("LD0", "MMXU1$MX$TotW$mag$f")
        );
        for bad in [
            "",
            "LD0/MMXU1.TotW.mag.f",
            "LD0/MMXU1.TotW[MX]",
            "MMXU1.TotW.mag.f[MX]",
            "/MMXU1.TotW.mag[MX]",
            "LD0/MMXU1..mag[MX]",
            "LD0/MMXU1.TotW.m$g[MX]",
            "LD0/CSWI1.Pos.Oper.ctlVal[CO]",
            "LD0/MMXU1.TotW.mag.f[mx]",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&format!("LD0/MMXU1.TotW.{}[MX]", "a".repeat(60))).is_err());
    }

    /// 값의 부호화는 ISO 9506-2 의 `Data` 와 IEC 61850-8-1 8장의 표로 손으로 만들었다.
    #[test]
    fn values_are_encoded_as_mms_data() {
        let cases: [(Kind, Value, &[u8]); 12] = [
            (Kind::Bool, Value::Bool(true), &[0x83, 1, 0xff]),
            (Kind::Int(16), Value::Int(-300), &[0x85, 2, 0xfe, 0xd4]),
            (Kind::Uint(8), Value::Int(200), &[0x86, 2, 0, 200]),
            (Kind::Float, Value::Float(1.5), &[0x87, 5, 8, 0x3f, 0xc0, 0, 0]),
            (Kind::Double, Value::Float(1.5), &[0x87, 9, 11, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]),
            (Kind::Text(8), Value::Text("abc".into()), &[0x8a, 3, 0x61, 0x62, 0x63]),
            (Kind::Quality, Value::Int(0), &[0x84, 3, 3, 0, 0]),
            // 유효성 invalid (01) 과 test (비트 11)
            (Kind::Quality, Value::Int(0b1000_0000_0010), &[0x84, 3, 3, 0x40, 0x10]),
            (Kind::Position, Value::Int(1), &[0x84, 2, 6, 0x40]),
            (Kind::Position, Value::Int(2), &[0x84, 2, 6, 0x80]),
            (Kind::Time { millis: false }, Value::Uint(1), &[0x91, 8, 0, 0, 0, 1, 0, 0, 0, 10]),
            (
                Kind::Time { millis: true },
                Value::Uint(1500),
                &[0x91, 8, 0, 0, 0, 1, 0x80, 0, 0, 10],
            ),
        ];
        for (kind, value, bytes) in cases {
            assert_eq!(kind.encode(&value), bytes, "{kind:?}");
            let (tag, content) = take(&mut &*bytes).unwrap();
            let back = kind.decode(tag, content).unwrap();
            assert_eq!((back.as_f64(), back.to_string()), (value.as_f64(), value.to_string()), "{kind:?}");
            assert_eq!(kind.decode(0x89, content), None);
            assert_eq!(kind.decode(tag, &[]).filter(|_| !matches!(kind, Kind::Text(_))), None);
        }
        for millis in 0..1000 {
            let kind = Kind::Time { millis: true };
            let bytes = kind.encode(&Value::Uint(millis));
            assert_eq!(kind.decode(0x91, &bytes[2..]), Some(Value::Uint(millis)));
        }
    }
}
