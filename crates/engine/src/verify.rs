use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use fieldmock_core::codec::{decode, decode_with};
use fieldmock_core::compare::{Cause, differences, guess, same};
use fieldmock_core::{Point, Value};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::client::{Client, Failure};
use crate::engine::{Engine, Shared};
use crate::protocol;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verify {
    reader: String,
    /// 비우면 읽는 쪽과 같은 기준 맵에서 나온 기기. 그런 기기가 없으면 실행 중인 모든 기기
    #[serde(default)]
    devices: Vec<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
pub struct Compare {
    #[serde(default)]
    readings: Vec<Reading>,
    /// CSV(device,point,value) 또는 JSON 배열
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    tolerance: Option<f64>,
}

#[derive(Deserialize)]
struct Reading {
    device: String,
    point: String,
    value: Value,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    Match,
    Mismatch,
    Exception,
    Timeout,
    Unpaired,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    point: String,
    status: Status,
    expected: Option<String>,
    actual: Option<String>,
    causes: Vec<Cause>,
    /// 원인이 맵 비교로 확정된 것인지, 값으로 추정한 것인지
    certain: bool,
    detail: Option<String>,
}

impl Row {
    fn new(point: &str, status: Status) -> Self {
        Row {
            point: point.into(),
            status,
            expected: None,
            actual: None,
            causes: vec![],
            certain: false,
            detail: None,
        }
    }
}

fn report(id: &str, name: &str, rows: Vec<Row>) -> Json {
    let count = |status| rows.iter().filter(|row| row.status == status).count();
    let matched = count(Status::Match);
    // 설정이 다른데 지금 값이 우연히 같은 항목. 값이 바뀌면 틀리므로 통과로 보지 않는다
    let coincidences = rows
        .iter()
        .filter(|row| row.status == Status::Match && !row.causes.is_empty())
        .count();
    json!({
        "device": id,
        "name": name,
        "passed": !rows.is_empty() && matched == rows.len() && coincidences == 0,
        "matched": matched,
        "total": rows.len(),
        "coincidences": coincidences,
        "rows": rows,
    })
}

fn total(reports: Vec<Json>) -> Json {
    json!({"passed": !reports.is_empty() && reports.iter().all(|report| report["passed"] == true), "devices": reports})
}

/// 비교가 끝나거나 중단되면 값 멈춤을 푼다.
struct Hold {
    shared: Arc<Shared>,
    id: String,
}

impl Hold {
    fn new(shared: &Arc<Shared>, id: &str) -> Result<Self, String> {
        shared
            .state()
            .banks
            .get_mut(id)
            .ok_or_else(|| format!("device {id} is not running"))?
            .holds += 1;
        Ok(Hold {
            shared: shared.clone(),
            id: id.into(),
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(bank) = self.shared.state().banks.get_mut(&self.id) {
            bank.holds = bank.holds.saturating_sub(1);
        }
    }
}

impl Engine {
    pub(crate) async fn verify(&self, request: Verify) -> Result<Json, String> {
        let (reader, targets) = {
            let state = self.shared.state();
            let reader = state.runnable(&request.reader)?;
            let targets: Vec<_> = if request.devices.is_empty() {
                let running: Vec<_> = state
                    .devices
                    .iter()
                    .filter(|device| state.banks.contains_key(&device.id))
                    .cloned()
                    .collect();
                let root = state.root_of(&request.reader);
                let related: Vec<_> = running
                    .iter()
                    .filter(|device| state.root_of(&device.map) == root)
                    .cloned()
                    .collect();
                if related.is_empty() { running } else { related }
            } else {
                request
                    .devices
                    .iter()
                    .map(|id| state.device(id).cloned())
                    .collect::<Result<_, _>>()?
            };
            (reader, targets)
        };
        if targets.is_empty() {
            return Err("no device is running".into());
        }
        let wait = Duration::from_millis(request.timeout_ms.unwrap_or(1000).clamp(50, 30_000));
        let mut reports = Vec::new();
        for device in targets {
            let hold = Hold::new(&self.shared, &device.id)?;
            let (map, expected) = {
                let state = self.shared.state();
                let bank = state
                    .banks
                    .get(&device.id)
                    .ok_or_else(|| format!("device {} is not running", device.id))?;
                let expected: Vec<Value> = bank.map.points.iter().map(|point| bank.value(point)).collect();
                (bank.map.clone(), expected)
            };
            if map.family != reader.family {
                return Err(format!(
                    "map {} uses {} addresses, but {} runs a {} map",
                    reader.id, reader.family, device.name, map.family
                ));
            }
            // Modbus TCP 는 실제로 통신해 읽고, 나머지는 값 저장소를 읽는 쪽 맵의 주소와 타입으로 해석한다
            let wire = device.protocol == protocol::DEFAULT;
            let mut client = Client::new(reachable(device.address()), device.unit_id, wait);
            let mut rows = Vec::new();
            for point in &reader.points {
                let real = map.points.iter().zip(&expected).find(|(real, _)| real.name == point.name);
                let mut row = Row::new(&point.name, Status::Unpaired);
                let result = if wire {
                    client.read(point.area, point.address, point.span() as u16).await
                } else {
                    self.peek(&device.id, &reader, point)
                };
                // 태그형 주소는 값으로 오가므로 읽는 쪽의 바이트 순서가 결과를 바꾸지 않는다
                let tag = (!wire && is_tag(&reader.family, point)).then(|| tagged(&map, point)).flatten();
                let actual = result.as_ref().ok().map(|words| match tag {
                    Some(real) => decode_with(point, map.order_of(real), words),
                    None => decode(&reader, point, words),
                });
                row.actual = actual.as_ref().map(Value::to_string);
                if let Some((real, expected)) = real {
                    row.expected = Some(expected.to_string());
                    row.causes = differences(&reader, point, &map, real);
                    if tag.is_some() {
                        row.causes.retain(|cause| cause.kind != "order");
                    }
                    row.certain = true;
                    if let Some(actual) = &actual {
                        row.status = if same(real, expected, actual, None) {
                            Status::Match
                        } else {
                            Status::Mismatch
                        };
                    }
                } else {
                    row.detail = Some("missingInDevice".into());
                }
                match result {
                    Ok(_) => {}
                    Err(Failure::Exception(code)) => {
                        row.detail.get_or_insert(format!("exception {code}"));
                        if real.is_some() {
                            row.status = Status::Exception;
                        }
                    }
                    Err(Failure::Unmapped | Failure::WrongType | Failure::Status(_)) => {
                        row.detail.get_or_insert("unmapped".into());
                        if real.is_some() {
                            row.status = Status::Exception;
                        }
                    }
                    Err(Failure::Timeout) => row.status = Status::Timeout,
                    Err(Failure::Io(error)) => {
                        row.status = Status::Timeout;
                        row.detail = Some(error);
                    }
                }
                if row.status == Status::Timeout {
                    // 응답이 없으면 맵 차이가 원인이라고 말할 수 없다
                    row.causes.clear();
                    row.certain = false;
                }
                rows.push(row);
            }
            for (point, expected) in map.points.iter().zip(&expected) {
                if reader.point(&point.name).is_none() {
                    let mut row = Row::new(&point.name, Status::Unpaired);
                    row.expected = Some(expected.to_string());
                    row.detail = Some("missingInReader".into());
                    rows.push(row);
                }
            }
            drop(hold);
            reports.push(report(&device.id, &device.name, rows));
        }
        Ok(total(reports))
    }

    /// 읽는 쪽 맵의 항목 하나를 기기의 값 저장소에서 읽는다. 태그형 주소는 같은 주소의 항목을 찾는다.
    fn peek(&self, id: &str, reader: &fieldmock_core::Map, point: &Point) -> Result<Vec<u16>, Failure> {
        let state = self.shared.state();
        let bank = state.banks.get(id).ok_or(Failure::Timeout)?;
        let located = protocol::family(&reader.family).and_then(|(family, _)| family.locate(point).ok());
        let words = match located {
            Some(Some(slot)) => bank.words_for(point, slot),
            Some(None) => tagged(&bank.map, point).and_then(|real| bank.window(real, 0)),
            None => None,
        };
        words.ok_or(Failure::Unmapped)
    }

    pub(crate) fn compare_readings(&self, request: Compare) -> Result<Json, String> {
        let mut readings = request.readings;
        if let Some(text) = request.text {
            readings.extend(parse(&text)?);
        }
        if readings.is_empty() {
            return Err("there are no readings to compare".into());
        }
        if request.tolerance.is_some_and(|tolerance| !tolerance.is_finite() || tolerance < 0.0) {
            return Err("the tolerance must be 0 or more".into());
        }
        let state = self.shared.state();
        let mut groups: Vec<(String, Vec<Reading>)> = Vec::new();
        for reading in readings {
            match groups.iter_mut().find(|(device, _)| *device == reading.device) {
                Some((_, group)) => group.push(reading),
                None => groups.push((reading.device.clone(), vec![reading])),
            }
        }
        let mut reports = Vec::new();
        for (key, group) in groups {
            let device = state
                .devices
                .iter()
                .find(|device| device.id == key)
                .or_else(|| state.devices.iter().find(|device| device.name == key));
            let device = device.ok_or_else(|| format!("no device named {key}"))?;
            let bank = state.banks.get(&device.id).ok_or_else(|| format!("device {key} is not running"))?;
            if !bank.frozen {
                return Err(format!(
                    "freeze the values of {key} before collecting, so both sides see the same moment"
                ));
            }
            let mut rows = Vec::new();
            for reading in &group {
                rows.push(match bank.map.point(&reading.point) {
                    Some(point) => compare(bank, point, &reading.value, request.tolerance),
                    None => {
                        let mut row = Row::new(&reading.point, Status::Unpaired);
                        row.actual = Some(reading.value.to_string());
                        row.detail = Some("missingInDevice".into());
                        row
                    }
                });
            }
            for point in bank
                .map
                .points
                .iter()
                .filter(|point| !group.iter().any(|reading| reading.point == point.name))
            {
                let mut row = Row::new(&point.name, Status::Unpaired);
                row.expected = Some(bank.value(point).to_string());
                row.detail = Some("missingInReader".into());
                rows.push(row);
            }
            reports.push(report(&device.id, &device.name, rows));
        }
        Ok(total(reports))
    }
}

fn compare(bank: &crate::bank::Bank, point: &Point, actual: &Value, tolerance: Option<f64>) -> Row {
    let expected = bank.value(point);
    let mut row = Row::new(&point.name, Status::Match);
    if !same(point, &expected, actual, tolerance) {
        row.status = Status::Mismatch;
        row.causes = guess(&bank.map, point, actual, |start, _| {
            bank.window(point, start as i64 - i64::from(point.address))
        });
    }
    row.expected = Some(expected.to_string());
    row.actual = Some(actual.to_string());
    row
}

fn parse(text: &str) -> Result<Vec<Reading>, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with('[') {
        return serde_json::from_str(text).map_err(|error| format!("cannot read the JSON readings: {error}"));
    }
    let mut reader = csv::ReaderBuilder::new().trim(csv::Trim::All).from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|error| error.to_string())?
        .iter()
        .map(str::to_lowercase)
        .collect();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header == name)
            .ok_or("the CSV needs the columns device, point and value")
    };
    let (device, point, value) = (column("device")?, column("point")?, column("value")?);
    reader
        .records()
        .map(|record| {
            let record = record.map_err(|error| error.to_string())?;
            let cell = |index: usize| record.get(index).unwrap_or("").to_string();
            Ok(Reading {
                device: cell(device),
                point: cell(point),
                value: Value::Text(cell(value)),
            })
        })
        .collect()
}

/// 모든 주소로 연 포트(0.0.0.0)는 루프백으로 접속한다.
pub(crate) fn reachable(address: SocketAddr) -> SocketAddr {
    let ip = match address.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, address.port())
}

fn is_tag(family: &str, point: &Point) -> bool {
    protocol::family(family).is_some_and(|(family, _)| matches!(family.locate(point), Ok(None)))
}

/// 기기의 맵에서 같은 주소를 쓰는 항목
fn tagged<'a>(map: &'a fieldmock_core::Map, point: &Point) -> Option<&'a Point> {
    let at = protocol::canonical(&map.family, &point.at);
    map.points.iter().find(|real| protocol::canonical(&map.family, &real.at) == at)
}
