use std::collections::{HashMap, HashSet};
use std::time::Instant;

use fieldmock_core::codec::{decode, encode};
use fieldmock_core::{Access, Area, Map, Point, Unmapped, Value, source};
use serde::Serialize;

pub const ILLEGAL_FUNCTION: u8 = 1;
pub const ILLEGAL_ADDRESS: u8 = 2;
pub const ILLEGAL_VALUE: u8 = 3;

/// 실행 중인 기기 하나의 레지스터 상태
pub struct Bank {
    pub map: Map,
    pub frozen: bool,
    /// 비교 중에는 값을 멈춘다. 동시에 여러 비교가 돌 수 있어 개수로 센다.
    pub holds: usize,
    cells: HashMap<(Area, u16), u16>,
    writable: HashSet<(Area, u16)>,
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
        let mut bank = Bank {
            map: map.clone(),
            frozen,
            holds: 0,
            cells: HashMap::new(),
            writable: HashSet::new(),
            held: HashSet::new(),
            generated: HashMap::new(),
            started: Instant::now(),
        };
        let mut locked = HashSet::new();
        for point in &map.points {
            for address in point.address as usize..point.end() {
                let key = (point.area, address as u16);
                bank.cells.insert(key, 0);
                if point.access == Access::R || !point.area.is_client_writable() {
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

    fn store(&mut self, point: &Point, value: &Value) -> Result<(), String> {
        let words = encode(&self.map, point, value, &self.words(point))?;
        for (address, word) in (point.address..=u16::MAX).zip(words) {
            self.cells.insert((point.area, address), word);
        }
        Ok(())
    }

    pub fn registers(&self, area: Area, start: usize, count: usize) -> Option<Vec<u16>> {
        (start..start + count)
            .map(|address| self.cells.get(&(area, u16::try_from(address).ok()?)).copied())
            .collect()
    }

    fn words(&self, point: &Point) -> Vec<u16> {
        self.registers(point.area, point.address.into(), point.span()).unwrap_or_default()
    }

    pub fn value(&self, point: &Point) -> Value {
        decode(&self.map, point, &self.words(point))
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

    pub fn read(&self, area: Area, start: u16, count: u16) -> Result<Vec<u16>, u8> {
        let end = usize::from(start) + usize::from(count);
        if end > 65536 {
            return Err(ILLEGAL_ADDRESS);
        }
        (usize::from(start)..end)
            .map(|address| match self.cells.get(&(area, address as u16)) {
                Some(word) => Ok(*word),
                None if self.map.unmapped == Unmapped::Zero => Ok(0),
                None => Err(ILLEGAL_ADDRESS),
            })
            .collect()
    }

    /// 요청 단위로 전부 적용하거나 전부 거부한다.
    pub fn write(&mut self, area: Area, start: u16, words: &[u16]) -> Result<(), u8> {
        let end = usize::from(start) + words.len();
        if end > 65536 {
            return Err(ILLEGAL_ADDRESS);
        }
        let keys: Vec<_> = (usize::from(start)..end).map(|address| (area, address as u16)).collect();
        for key in &keys {
            let known = self.cells.contains_key(key);
            if (known && !self.writable.contains(key)) || (!known && self.map.unmapped == Unmapped::Error) {
                return Err(ILLEGAL_ADDRESS);
            }
        }
        for (key, word) in keys.into_iter().zip(words) {
            if let Some(cell) = self.cells.get_mut(&key) {
                *cell = *word;
            }
        }
        for point in &self.map.points {
            if point.area == area && usize::from(point.address) < end && point.end() > usize::from(start) {
                self.held.insert(point.name.clone());
            }
        }
        Ok(())
    }
}
