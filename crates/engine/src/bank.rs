use std::collections::{HashMap, HashSet};
use std::time::Instant;

use fieldmock_core::codec::{decode, encode};
use fieldmock_core::{Access, ByteSlot, DataType, Map, Point, Unmapped, Value, source};
use serde::Serialize;

/// 메모리 주소가 없는 항목(태그, 토픽, 객체)을 두는 공간
pub const TAGS: u16 = u16::MAX;

/// 한 주소가 담는 크기
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Bit,
    Byte,
    Word,
}

/// 항목이 놓이는 자리. `space` 는 프로토콜이 정한 메모리 영역 번호다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub space: u16,
    pub offset: u32,
    /// 바이트·워드 안의 비트 하나만 쓰는 bool 항목
    pub bit: Option<u8>,
    pub unit: Unit,
    /// 통신으로는 쓸 수 없는 영역
    pub locked: bool,
}

impl Slot {
    pub fn word(space: u16, offset: u32) -> Self {
        Slot {
            space,
            offset,
            bit: None,
            unit: Unit::Word,
            locked: false,
        }
    }

    pub fn byte(space: u16, offset: u32) -> Self {
        Slot {
            unit: Unit::Byte,
            ..Slot::word(space, offset)
        }
    }

    pub fn bit(space: u16, offset: u32) -> Self {
        Slot {
            unit: Unit::Bit,
            ..Slot::word(space, offset)
        }
    }

    /// 바이트·워드 주소 안의 비트
    pub fn bit_of(self, bit: u8) -> Self {
        Slot { bit: Some(bit), ..self }
    }

    pub fn locked(self) -> Self {
        Slot { locked: true, ..self }
    }

    /// 항목이 차지하는 주소 개수
    pub fn cells(&self, point: &Point) -> usize {
        match self.unit {
            _ if self.bit.is_some() => 1,
            Unit::Bit => 1,
            Unit::Word => point.span(),
            Unit::Byte if point.data_type == DataType::String => usize::from(point.length.unwrap_or(2)).max(1),
            Unit::Byte => point.data_type.bytes().max(1),
        }
    }

    /// 코덱의 16비트 워드를 이 자리의 단위로 나눈다
    pub fn cells_of(&self, point: &Point, words: Vec<u16>) -> Vec<u16> {
        let mut cells = match self.unit {
            Unit::Byte if point.data_type.bytes() == 1 => vec![match point.byte.unwrap_or_default() {
                ByteSlot::High => words[0] >> 8,
                ByteSlot::Low => words[0] & 0xff,
            }],
            Unit::Byte => words.into_iter().flat_map(u16::to_be_bytes).map(u16::from).collect(),
            _ => words,
        };
        cells.truncate(self.cells(point));
        cells
    }

    /// `cells_of` 의 반대. 비트 하나짜리 자리는 다루지 않는다.
    pub fn words_of(&self, point: &Point, cells: Vec<u16>) -> Vec<u16> {
        match self.unit {
            Unit::Byte if point.data_type.bytes() == 1 => vec![match point.byte.unwrap_or_default() {
                ByteSlot::High => cells[0] << 8,
                ByteSlot::Low => cells[0] & 0xff,
            }],
            Unit::Byte => cells
                .chunks(2)
                .map(|pair| u16::from_be_bytes([pair[0] as u8, pair.get(1).copied().unwrap_or(0) as u8]))
                .collect(),
            _ => cells,
        }
    }

    pub fn is_flag(&self) -> bool {
        self.unit == Unit::Bit || self.bit.is_some()
    }
}

/// 통신 요청을 받아들일 수 없는 이유. 프로토콜이 자기 오류 코드로 바꾼다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Unmapped,
    ReadOnly,
    /// 항목의 타입이나 범위에 맞지 않는 값
    Invalid,
}

/// 실행 중인 기기 하나의 값 저장소. 모든 프로토콜이 이것 하나를 읽고 쓴다.
pub struct Bank {
    pub map: Map,
    pub frozen: bool,
    /// 비교 중에는 값을 멈춘다. 동시에 여러 비교가 돌 수 있어 개수로 센다.
    pub holds: usize,
    /// 맵이 바뀔 때마다 오른다. 주소 색인을 만들어 둔 프로토콜이 다시 만들 때를 안다.
    pub revision: u64,
    /// 재현하는 장애. 기기를 멈추면 저장소와 함께 사라진다
    pub fault: Option<crate::fault::Fault>,
    slots: Vec<Slot>,
    index: HashMap<String, usize>,
    cells: HashMap<(u16, u32), u16>,
    writable: HashSet<(u16, u32)>,
    held: HashSet<String>,
    generated: HashMap<String, f64>,
    started: Instant,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointView {
    pub name: String,
    pub value: Value,
    pub text: String,
    pub raw: Vec<u16>,
    pub held: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bits: Vec<BitView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BitView {
    pub name: String,
    pub value: u16,
    pub label: Option<String>,
}

impl Bank {
    pub fn new(map: Map, frozen: bool) -> Self {
        let slots = crate::protocol::layout(&map);
        Bank::with_slots(map, slots, frozen)
    }

    /// `slots` 는 `map.points` 와 같은 순서다.
    pub fn with_slots(map: Map, slots: Vec<Slot>, frozen: bool) -> Self {
        let mut bank = Bank {
            index: map
                .points
                .iter()
                .enumerate()
                .map(|(row, point)| (point.name.clone(), row))
                .collect(),
            map: map.clone(),
            frozen,
            holds: 0,
            revision: 0,
            fault: None,
            slots,
            cells: HashMap::new(),
            writable: HashSet::new(),
            held: HashSet::new(),
            generated: HashMap::new(),
            started: Instant::now(),
        };
        let mut locked = HashSet::new();
        for (point, slot) in map.points.iter().zip(bank.slots.clone()) {
            for key in keys(&slot, point) {
                bank.cells.insert(key, 0);
                if point.access == Access::R || slot.locked {
                    locked.insert(key);
                }
            }
        }
        bank.writable = bank.cells.keys().filter(|key| !locked.contains(key)).copied().collect();
        for point in &map.points {
            bank.generate(point, 0.0);
        }
        bank
    }

    /// 맵을 바꾼다. 이름이 같은 항목은 실제 값을 유지하고, 담을 수 없으면 초기값으로 되돌려 이름을 돌려준다.
    pub fn replace_map(&mut self, map: Map) -> Vec<String> {
        let mut next = Bank::new(map, self.frozen);
        next.holds = self.holds;
        next.started = self.started;
        next.revision = self.revision + 1;
        next.fault = self.fault.clone();
        let mut reset = Vec::new();
        for point in next.map.points.clone() {
            let Some(old) = self.map.point(&point.name) else { continue };
            let value = self.value(old);
            let same_kind = matches!(value, Value::Text(_)) == matches!(next.value(&point), Value::Text(_));
            if same_kind && next.store(&point, &value).is_ok() {
                if self.held.contains(&point.name) {
                    next.held.insert(point.name.clone());
                }
                if let Some(number) = self.generated.get(&point.name) {
                    next.generated.insert(point.name.clone(), *number);
                }
            } else {
                reset.push(point.name.clone());
            }
        }
        *self = next;
        reset
    }

    /// 항목이 하나도 없는 같은 기기. 거절할 요청을 여기에 대면 프로토콜이 없는 주소의 오류로 답한다
    pub fn blank(&self) -> Self {
        let map = Map {
            points: Vec::new(),
            unmapped: Unmapped::Error,
            ..self.map.clone()
        };
        Bank {
            revision: u64::MAX,
            ..Bank::with_slots(map, Vec::new(), true)
        }
    }

    pub fn tick(&mut self) {
        if self.frozen || self.holds > 0 {
            return;
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        for point in self.map.points.clone() {
            if point.source.is_some() && !self.held.contains(&point.name) {
                self.generate(&point, elapsed);
            }
        }
    }

    fn generate(&mut self, point: &Point, elapsed: f64) {
        let (value, number) = source::next(point, elapsed, self.generated.get(&point.name).copied());
        if let Some(number) = number {
            self.generated.insert(point.name.clone(), number);
        }
        let _ = self.store(point, &value);
    }

    /// 항목의 자리. 이름으로 찾으므로 다른 맵의 항목을 넘기면 `None` 이다.
    pub fn slot(&self, point: &Point) -> Option<Slot> {
        self.index.get(&point.name).map(|row| self.slots[*row])
    }

    fn store(&mut self, point: &Point, value: &Value) -> Result<(), String> {
        let slot = self.slot(point).ok_or_else(|| format!("no point named {}", point.name))?;
        let key = (slot.space, slot.offset);
        if slot.is_flag() {
            let on = value
                .as_bool()
                .ok_or_else(|| format!("{}: \"{value}\" is not a true/false value", point.name))?;
            let cell = self.cells.entry(key).or_insert(0);
            *cell = match slot.bit {
                Some(bit) => (*cell & !(1u16 << (bit % 16))) | (u16::from(on) << (bit % 16)),
                None => u16::from(on),
            };
            return Ok(());
        }
        let words = encode(&self.map, point, value, &self.words_at(point, slot).unwrap_or_default())?;
        for (offset, cell) in (slot.offset..).zip(slot.cells_of(point, words)) {
            self.cells.insert((slot.space, offset), cell);
        }
        Ok(())
    }

    /// 코덱이 다루는 16비트 워드로 본 항목의 값. 주소가 비어 있으면 `None`.
    fn words_at(&self, point: &Point, slot: Slot) -> Option<Vec<u16>> {
        let cells = self.peek(slot.space, slot.offset, slot.cells(point))?;
        Some(match slot.bit {
            Some(bit) => vec![cells[0] >> (bit % 16) & 1],
            None => slot.words_of(point, cells),
        })
    }

    /// 있는 그대로의 주소 값. 맵에 없는 주소가 끼어 있으면 `None`.
    pub fn peek(&self, space: u16, start: u32, count: usize) -> Option<Vec<u16>> {
        (0..count)
            .map(|step| self.cells.get(&(space, start.checked_add(u32::try_from(step).ok()?)?)).copied())
            .collect()
    }

    fn words(&self, point: &Point) -> Vec<u16> {
        self.slot(point).and_then(|slot| self.words_at(point, slot)).unwrap_or_default()
    }

    /// 항목을 `delta` 만큼 옮긴 자리에서 읽은 워드. 판독 비교가 주소 밀림을 추정할 때 쓴다.
    pub fn window(&self, point: &Point, delta: i64) -> Option<Vec<u16>> {
        let slot = self.slot(point)?;
        let offset = u32::try_from(i64::from(slot.offset) + delta).ok()?;
        self.words_at(point, Slot { offset, ..slot })
    }

    /// 다른 맵의 항목을 이 기기의 `slot` 자리에서 읽었을 때의 워드
    pub fn words_for(&self, point: &Point, slot: Slot) -> Option<Vec<u16>> {
        self.words_at(point, slot)
    }

    pub fn value(&self, point: &Point) -> Value {
        match self.slot(point) {
            Some(slot) if slot.is_flag() => Value::Bool(self.words(point).first().is_some_and(|word| *word != 0)),
            _ => decode(&self.map, point, &self.words(point)),
        }
    }

    /// 이름으로 읽는다. 태그·객체형 프로토콜이 쓴다.
    pub fn get(&self, name: &str) -> Option<Value> {
        self.map.point(name).map(|point| self.value(point))
    }

    /// 통신으로 들어온 쓰기. 읽기 전용 항목은 거부하고, 쓴 값은 값 생성이 덮지 않게 고정한다.
    pub fn set(&mut self, name: &str, value: &Value) -> Result<(), Fault> {
        let point = self.map.point(name).cloned().ok_or(Fault::Unmapped)?;
        if point.access == Access::R || self.slot(&point).is_none_or(|slot| slot.locked) {
            return Err(Fault::ReadOnly);
        }
        self.store(&point, value).map_err(|_| Fault::Invalid)?;
        self.held.insert(point.name);
        Ok(())
    }

    /// 사용자가 값을 고정한다. 읽기 전용 항목도 시뮬레이터 쪽에서는 바꿀 수 있다.
    pub fn hold(&mut self, name: &str, value: &Value) -> Result<(), String> {
        let point = self.map.point(name).cloned().ok_or_else(|| format!("no point named {name}"))?;
        self.store(&point, value)?;
        self.held.insert(name.into());
        Ok(())
    }

    pub fn release(&mut self, name: &str) -> Result<(), String> {
        let point = self.map.point(name).cloned().ok_or_else(|| format!("no point named {name}"))?;
        self.held.remove(name);
        if !self.frozen && self.holds == 0 {
            self.generate(&point, self.started.elapsed().as_secs_f64());
        }
        Ok(())
    }

    pub fn views(&self) -> Vec<PointView> {
        self.map
            .points
            .iter()
            .map(|point| {
                let value = self.value(point);
                let number = value.as_i128().unwrap_or(0) as u16;
                let bits = point.bits.iter().map(|bit| {
                    let value = ((u32::from(number) >> bit.bit) & ((1u32 << bit.width) - 1)) as u16;
                    BitView {
                        name: bit.name.clone(),
                        value,
                        label: bit.labels.get(&value).cloned(),
                    }
                });
                PointView {
                    name: point.name.clone(),
                    text: value.to_string(),
                    raw: self.words(point),
                    held: self.held.contains(&point.name),
                    bits: bits.collect(),
                    value,
                }
            })
            .collect()
    }

    /// 통신으로 들어온 메모리 읽기. `space` 의 단위(비트·바이트·워드)로 돌려준다.
    pub fn read(&self, space: u16, start: u32, count: usize) -> Result<Vec<u16>, Fault> {
        (0..count)
            .map(|step| {
                let address = u32::try_from(step)
                    .ok()
                    .and_then(|step| start.checked_add(step))
                    .ok_or(Fault::Unmapped)?;
                match self.cells.get(&(space, address)) {
                    Some(cell) => Ok(*cell),
                    None if self.map.unmapped == Unmapped::Zero => Ok(0),
                    None => Err(Fault::Unmapped),
                }
            })
            .collect()
    }

    /// 통신으로 들어온 메모리 쓰기. 요청 단위로 전부 적용하거나 전부 거부한다.
    pub fn write(&mut self, space: u16, start: u32, cells: &[u16]) -> Result<(), Fault> {
        let end = u64::from(start) + cells.len() as u64;
        if end > u64::from(u32::MAX) + 1 {
            return Err(Fault::Unmapped);
        }
        let keys: Vec<_> = (0..cells.len()).map(|step| (space, start + step as u32)).collect();
        for key in &keys {
            match (self.cells.contains_key(key), self.map.unmapped) {
                (true, _) if !self.writable.contains(key) => return Err(Fault::ReadOnly),
                (false, Unmapped::Error) => return Err(Fault::Unmapped),
                _ => {}
            }
        }
        for (key, value) in keys.into_iter().zip(cells) {
            if let Some(cell) = self.cells.get_mut(&key) {
                *cell = *value;
            }
        }
        for (point, slot) in self.map.points.iter().zip(&self.slots) {
            let first = u64::from(slot.offset);
            if slot.space == space && first < end && first + slot.cells(point) as u64 > u64::from(start) {
                self.held.insert(point.name.clone());
            }
        }
        Ok(())
    }
}

fn keys(slot: &Slot, point: &Point) -> impl Iterator<Item = (u16, u32)> {
    let space = slot.space;
    (slot.offset..).take(slot.cells(point)).map(move |offset| (space, offset))
}

#[cfg(test)]
mod tests {
    use fieldmock_core::{MapDoc, Order};
    use serde_json::json;

    use super::*;

    fn bank(points: serde_json::Value, slots: Vec<Slot>) -> Bank {
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "test", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::with_slots(map, slots, false)
    }

    #[test]
    fn a_byte_addressed_space_holds_big_endian_values_and_single_bits() {
        let points = json!([
            {"name": "speed", "at": "DB1.DBD0", "type": "float32"},
            {"name": "level", "at": "DB1.DBB4", "type": "uint8"},
            {"name": "run", "at": "DB1.DBX5.3", "type": "bool"},
            {"name": "label", "at": "DB1.DBB6", "type": "string", "length": 3}
        ]);
        let slots = vec![Slot::byte(1, 0), Slot::byte(1, 4), Slot::byte(1, 5).bit_of(3), Slot::byte(1, 6)];
        let mut bank = bank(points, slots);
        bank.hold("speed", &Value::Float(1.5)).unwrap();
        bank.hold("level", &Value::Int(200)).unwrap();
        bank.hold("run", &Value::Bool(true)).unwrap();
        bank.hold("label", &Value::Text("abc".into())).unwrap();
        assert_eq!(bank.read(1, 0, 9), Ok(vec![0x3f, 0xc0, 0, 0, 200, 0b1000, 0x61, 0x62, 0x63]));
        assert_eq!(bank.get("speed"), Some(Value::Float(1.5)));
        assert_eq!(bank.get("run"), Some(Value::Bool(true)));
        assert_eq!(bank.get("label"), Some(Value::Text("abc".into())));
        assert_eq!(bank.read(1, 9, 1), Err(Fault::Unmapped));
        bank.write(1, 5, &[0]).unwrap();
        assert_eq!(bank.get("run"), Some(Value::Bool(false)));
    }

    #[test]
    fn word_order_applies_to_any_word_space() {
        let mut bank = bank(
            json!([{"name": "total", "at": "D100", "type": "uint32", "order": "CDAB"}]),
            vec![Slot::word(7, 100)],
        );
        bank.hold("total", &Value::Int(0x0001_0002)).unwrap();
        assert_eq!(bank.read(7, 100, 2), Ok(vec![2, 1]));
        assert_eq!(bank.map.order_of(&bank.map.points[0]), Order::Cdab);
    }

    #[test]
    fn a_client_write_by_name_respects_access_and_type() {
        let points = json!([
            {"name": "setpoint", "at": "ns=2;s=Setpoint", "type": "int16"},
            {"name": "serial", "at": "ns=2;s=Serial", "type": "uint16", "access": "r"}
        ]);
        let mut bank = bank(points, vec![Slot::word(TAGS, 0), Slot::word(TAGS, 1)]);
        assert_eq!(bank.set("setpoint", &Value::Int(-5)), Ok(()));
        assert_eq!(bank.get("setpoint"), Some(Value::Int(-5)));
        assert_eq!(bank.set("setpoint", &Value::Int(70_000)), Err(Fault::Invalid));
        assert_eq!(bank.set("serial", &Value::Int(1)), Err(Fault::ReadOnly));
        assert_eq!(bank.set("missing", &Value::Int(1)), Err(Fault::Unmapped));
        assert!(bank.views()[0].held);
    }
}
