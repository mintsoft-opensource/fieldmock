use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use fieldmock_core::compare::differences;
use fieldmock_core::import::Options;
use fieldmock_core::sheet;
use fieldmock_core::variant::{Op, apply_with, combine_with, variant_id};
use fieldmock_core::{Map, MapDoc, Value, Variant, valid_id};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use tokio::task::JoinHandle;

use crate::bank::Bank;
use crate::book;
use crate::fault::{self, Fault};
use crate::frames::FrameLog;
use crate::protocol::transport::connections;
use crate::protocol::{self, Context, Endpoint, Key, Running, check};
use crate::time::now;
use crate::workspace::{DeviceConfig, Entry, Files, Stamp};

const TICK: Duration = Duration::from_millis(250);
const MAX_DEVICES: usize = 500;
/// 앱이 편집 중 표시를 새로 보내지 않으면 앱이 끝난 것으로 본다
const DIRTY_FOR: Duration = Duration::from_secs(90);

/// 요청한 쪽. 앱 화면만 삭제와 편집 상태 알림을 할 수 있다.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    App,
    Tool,
}

pub struct Shared {
    state: Mutex<State>,
}

impl Shared {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}

pub struct State {
    files: Files,
    maps: BTreeMap<String, Entry>,
    broken: BTreeMap<String, String>,
    pub devices: Vec<DeviceConfig>,
    devices_error: Option<String>,
    pub banks: HashMap<String, Bank>,
    /// 기기별 안내: 시작 실패 이유나 반영하지 못한 맵 변경
    notes: HashMap<String, String>,
    pub frames: FrameLog,
    dirty: HashSet<String>,
    dirty_at: Instant,
    freeze_all: bool,
    stamps: BTreeMap<PathBuf, Stamp>,
}

impl State {
    pub fn device(&self, id: &str) -> Result<&DeviceConfig, String> {
        self.devices
            .iter()
            .find(|device| device.id == id)
            .ok_or_else(|| format!("no device with id {id}"))
    }

    pub fn resolve(&self, id: &str) -> Result<Map, String> {
        if let Some(error) = self.broken.get(id) {
            return Err(format!("map {id} cannot be read: {error}"));
        }
        let entry = self.maps.get(id).ok_or_else(|| format!("no map with id {id}"))?;
        self.resolve_doc(&entry.doc, &mut vec![id.to_string()])
    }

    fn resolve_doc(&self, doc: &MapDoc, path: &mut Vec<String>) -> Result<Map, String> {
        let variant = match doc {
            MapDoc::Base(map) => return Ok(map.clone()),
            MapDoc::Variant(variant) => variant,
        };
        if path.contains(&variant.base) {
            return Err(format!("{} is based on itself", variant.base));
        }
        let entry = self
            .maps
            .get(&variant.base)
            .ok_or_else(|| format!("the base map {} is missing", variant.base))?;
        path.push(variant.base.clone());
        let base = self.resolve_doc(&entry.doc, path)?;
        Ok(Map {
            id: variant.id.clone(),
            name: variant.name.clone(),
            description: variant.description.clone(),
            created: variant.created.clone(),
            ..apply_with(&base, &variant.ops, &|at, by| protocol::shift(&base.family, at, by))?
        })
    }

    pub fn runnable(&self, id: &str) -> Result<Map, String> {
        let map = self.resolve(id)?;
        match check(&map).as_slice() {
            [] => Ok(map),
            [first, ..] => Err(format!("map {id}: {}", first.message)),
        }
    }

    /// 맵이 바뀐 뒤 실행 중인 기기에 반영한다. 오류가 있는 맵은 반영하지 않는다.
    fn refresh_banks(&mut self) {
        for device in self.devices.clone() {
            if !self.banks.contains_key(&device.id) {
                continue;
            }
            match self.runnable(&device.map) {
                Ok(map) => {
                    let bank = self.banks.get_mut(&device.id).expect("checked above");
                    self.notes.remove(&device.id);
                    if bank.map != map {
                        let reset = bank.replace_map(map);
                        if !reset.is_empty() {
                            self.notes
                                .insert(device.id, format!("values reset because they no longer fit: {}", reset.join(", ")));
                        }
                    }
                }
                Err(error) => {
                    self.notes.insert(device.id, format!("still running the previous map. {error}"));
                }
            }
        }
    }

    fn check_not_dirty(&self, id: &str, origin: Origin) -> Result<(), String> {
        if origin == Origin::Tool && self.dirty.contains(id) && self.dirty_at.elapsed() < DIRTY_FOR {
            return Err(format!(
                "conflict: map {id} has unsaved edits in the FieldMock app. Ask the user to save or discard them first"
            ));
        }
        Ok(())
    }

    fn store_devices(&mut self, devices: Vec<DeviceConfig>) -> Result<(), String> {
        if let Some(error) = &self.devices_error {
            return Err(format!("workspace.yaml cannot be read, so it was not overwritten: {error}"));
        }
        self.files.save_devices(&devices)?;
        self.devices = devices;
        self.wrote(self.files.devices_path());
        Ok(())
    }

    /// 변형이면 맨 위 기준 맵의 ID
    pub fn root_of(&self, id: &str) -> String {
        let mut current = id;
        for _ in 0..self.maps.len() {
            match self.maps.get(current).and_then(|entry| entry.doc.base()) {
                Some(base) => current = base,
                None => break,
            }
        }
        current.into()
    }

    /// 바깥에서 바뀐 파일이 있으면 다시 읽는다. 파일을 쓰기 전에도 불러 바깥 변경을 덮어쓰지 않게 한다.
    fn sync(&mut self) {
        let stamps = self.files.stamps();
        if stamps == self.stamps {
            return;
        }
        self.stamps = stamps;
        (self.maps, self.broken) = self.files.load_maps();
        match self.files.load_devices() {
            Ok(devices) => {
                self.devices_error = None;
                let same = |old: &DeviceConfig, new: &DeviceConfig| {
                    let (old, new) = (old.clone(), new.clone());
                    old == DeviceConfig {
                        name: old.name.clone(),
                        map: old.map.clone(),
                        ..new
                    }
                };
                self.banks.retain(|id, _| {
                    self.devices
                        .iter()
                        .any(|old| old.id == *id && devices.iter().any(|new| same(old, new)))
                });
                self.devices = devices;
            }
            Err(error) => self.devices_error = Some(error),
        }
        self.refresh_banks();
    }

    /// 방금 쓴 파일만 아는 것으로 표시한다. 그 사이 바뀐 다른 파일은 다음 `sync` 에서 읽는다.
    fn wrote(&mut self, path: PathBuf) {
        match self.files.stamps().remove(&path) {
            Some(stamp) => self.stamps.insert(path, stamp),
            None => self.stamps.remove(&path),
        };
    }
}

fn free_id(devices: &[DeviceConfig], base: &str) -> String {
    let taken = |id: &str| devices.iter().any(|device| device.id == id);
    if !taken(base) {
        base.into()
    } else {
        (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).expect("unbounded")
    }
}

type Servers = HashMap<Key, Running>;

pub struct Engine {
    pub(crate) shared: Arc<Shared>,
    /// 시작·정지를 한 번에 하나씩 처리한다
    net: Arc<tokio::sync::Mutex<Servers>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[derive(Deserialize)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveMap {
    map: Json,
    #[serde(default)]
    expected_rev: Option<String>,
    #[serde(default)]
    create: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Variants {
    base: String,
    axes: Vec<Vec<Op>>,
    #[serde(default)]
    devices: Option<VariantDevices>,
    #[serde(default)]
    preview: bool,
}

/// 변형에서 가장 많이 달라진 항목. 화면이 'D100 → D101' 처럼 보여 준다.
/// 도구는 이 컴퓨터 밖에 닿는 기기를 만들 수 없다
fn allowed(device: &DeviceConfig, origin: Origin) -> Result<(), String> {
    if origin != Origin::Tool {
        return Ok(());
    }
    if !device.host.is_loopback() {
        return Err("only the FieldMock app can open a device to the network. Ask the user to change it in the device settings".into());
    }
    if !protocol::seat(device)?.key.endpoint.is_local() {
        return Err(
            "only the FieldMock app can attach a device to a serial port, a network interface or another computer. Ask the user to add it in the app"
                .into(),
        );
    }
    Ok(())
}

fn example(base: &Map, variant: &Map) -> Option<Json> {
    let changed = base
        .points
        .iter()
        .rev()
        .filter_map(|point| Some((point, differences(base, point, variant, variant.point(&point.name)?))));
    let (point, causes) = changed.max_by_key(|(_, causes)| causes.len())?;
    (!causes.is_empty()).then(|| json!({"point": point.name, "causes": causes}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VariantDevices {
    port: u16,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    first_unit: Option<u8>,
    #[serde(default)]
    start: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveDevice {
    device: Json,
    #[serde(default)]
    create: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetFault {
    device: String,
    #[serde(default)]
    fault: Option<Fault>,
}

#[derive(Deserialize)]
struct Write {
    device: String,
    point: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frames {
    #[serde(default)]
    after: u64,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    device: Option<String>,
}

fn params<T: DeserializeOwned>(value: Json) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid parameters: {error}"))
}

impl Engine {
    pub fn open(root: &Path) -> Result<Self, String> {
        let files = Files::new(root);
        let (maps, broken) = files.load_maps();
        let (devices, devices_error) = match files.load_devices() {
            Ok(devices) => (devices, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let stamps = files.stamps();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                files,
                maps,
                broken,
                devices,
                devices_error,
                banks: HashMap::new(),
                notes: HashMap::new(),
                frames: FrameLog::default(),
                dirty: HashSet::new(),
                dirty_at: Instant::now(),
                freeze_all: false,
                stamps,
            }),
        });
        let net = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let ticking = shared.clone();
        let tick = tokio::spawn(async move {
            let mut timer = tokio::time::interval(TICK);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                timer.tick().await;
                ticking.state().banks.values_mut().for_each(Bank::tick);
            }
        });
        let watching = (shared.clone(), net.clone());
        let watch = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                reload_if_changed(&watching.0, &watching.1).await;
            }
        });
        Ok(Engine {
            shared,
            net,
            tasks: vec![tick, watch],
        })
    }

    pub async fn call(&self, method: &str, value: Json, origin: Origin) -> Result<Json, String> {
        match method {
            "snapshot" => Ok(self.snapshot()),
            "sample_maps" => Ok(json!({"maps": crate::sample::maps()?})),
            "list_serial_ports" => Ok(json!({"ports": crate::serial::list()})),
            "protocols" => Ok(json!({"protocols": protocol::list()})),
            "get_map" => self.get_map(&params::<ById>(value)?.id),
            "check_map" => self.check_map(value),
            "save_map" => self.save_map(params(value)?, origin),
            "delete_map" => self.delete_map(&params::<ById>(value)?.id, origin),
            "set_dirty" => self.set_dirty(value, origin),
            "create_variants" => self.create_variants(params(value)?, origin).await,
            "import_file" => import_file(value).await,
            "export_map" => export_map(value).await,
            "save_device" => self.save_device(params(value)?, origin).await,
            "delete_device" => self.delete_device(&params::<ById>(value)?.id, origin).await,
            "start_device" => self.start(&params::<ById>(value)?.id).await.map(|()| json!({"running": true})),
            "stop_device" => self.stop(&params::<ById>(value)?.id).await.map(|()| json!({"running": false})),
            "start_all" => self.start_all().await,
            "stop_all" => self.stop_all().await,
            "read_points" => self.read_points(&params::<ById>(value)?.id),
            "write_point" => self.write_point(params(value)?),
            "release_point" => self.release_point(value),
            "freeze_values" => self.freeze(value, true),
            "unfreeze_values" => self.freeze(value, false),
            "set_fault" => self.set_fault(params(value)?),
            "verify" => self.verify(params(value)?).await,
            "compare_readings" => self.compare_readings(params(value)?),
            "get_frames" => {
                let Frames { after, limit, device } = params(value)?;
                Ok(json!({"frames": self.shared.state().frames.after(after, limit.unwrap_or(100).min(1000), device.as_deref())}))
            }
            "get_clients" => self.clients(&params::<ById>(value)?.id),
            "clear_frames" => {
                self.shared.state().frames.clear();
                Ok(Json::Null)
            }
            _ => Err(format!("unknown method {method}")),
        }
    }

    /// 장애를 켜거나(`fault`) 끈다(`fault` 없음). 저장하지 않으며 기기를 멈추면 사라진다
    fn set_fault(&self, request: SetFault) -> Result<Json, String> {
        let mut state = self.shared.state();
        let kinds = protocol::faults(state.device(&request.device)?);
        if let Some(fault) = &request.fault {
            fault.check()?;
            fault::allowed(&kinds, fault)?;
        }
        let bank = state
            .banks
            .get_mut(&request.device)
            .ok_or_else(|| format!("device {} is not running", request.device))?;
        bank.fault = request.fault;
        Ok(json!({"device": request.device, "fault": bank.fault, "available": kinds}))
    }

    /// 기기에 접속했거나 요청을 보낸 상대
    fn clients(&self, id: &str) -> Result<Json, String> {
        let state = self.shared.state();
        let endpoint = protocol::seat(state.device(id)?)?.key.endpoint;
        let open = match endpoint {
            Endpoint::Tcp(address) => Some(connections(address)),
            _ => None,
        };
        Ok(json!({"clients": state.frames.clients(&endpoint.to_string(), id, open)}))
    }

    fn snapshot(&self) -> Json {
        let state = self.shared.state();
        let maps = state.maps.iter().map(|(id, entry)| {
            let (family, points, issues, error) = match state.resolve(id) {
                Ok(map) => (Some(map.family.clone()), map.points.len(), check(&map).len(), None),
                Err(error) => (None, 0, 0, Some(error)),
            };
            let modified = state.stamps.get(&state.files.map_path(id)).and_then(|(time, _)| time.duration_since(UNIX_EPOCH).ok());
            json!({"id": id, "family": family, "name": entry.doc.name(), "description": entry.doc.description(), "created": entry.doc.created(),
                "modified": modified.map(|since| since.as_millis() as u64), "base": entry.doc.base(), "rev": entry.rev, "points": points, "issues": issues, "error": error})
        });
        let devices = state.devices.iter().map(|device| {
            let bank = state.banks.get(&device.id);
            json!({
                "config": device,
                "running": bank.is_some(),
                "frozen": bank.is_some_and(|bank| bank.frozen),
                "fault": bank.and_then(|bank| bank.fault.as_ref()),
                "faults": protocol::faults(device),
                "note": state.notes.get(&device.id),
            })
        });
        json!({
            "maps": maps.collect::<Vec<_>>(),
            "brokenMaps": state.broken.iter().map(|(id, error)| json!({"id": id, "error": error})).collect::<Vec<_>>(),
            "devices": devices.collect::<Vec<_>>(),
            "devicesError": state.devices_error,
            "frames": state.frames.total(),
        })
    }

    fn get_map(&self, id: &str) -> Result<Json, String> {
        let state = self.shared.state();
        let entry = state.maps.get(id).ok_or_else(|| state.resolve(id).err().unwrap_or_default())?;
        Ok(described(&state, &entry.doc, Some(&entry.rev)))
    }

    fn check_map(&self, value: Json) -> Result<Json, String> {
        let doc = MapDoc::from_json(value.get("map").cloned().unwrap_or_default())?;
        Ok(described(&self.shared.state(), &doc, None))
    }

    fn save_map(&self, request: SaveMap, origin: Origin) -> Result<Json, String> {
        let mut doc = MapDoc::from_json(request.map)?;
        let id = doc.id().to_string();
        if !valid_id(&id) {
            return Err("the id must be 1-64 lowercase letters, digits, - or _".into());
        }
        let mut state = self.shared.state();
        state.check_not_dirty(&id, origin)?;
        state.sync();
        // 크기와 수정 시각이 같은 채로 바뀐 파일도 있을 수 있어 저장 직전에는 내용까지 읽는다
        let (maps, broken) = state.files.load_maps();
        state.maps = maps;
        state.broken = broken;
        let current = state.maps.get(&id).map(|entry| entry.rev.clone());
        if request.create && (current.is_some() || state.files.map_exists(&id)) {
            return Err(format!("a map with id {id} already exists"));
        }
        if !request.create && current.is_none() {
            return Err(format!("no readable map with id {id}"));
        }
        if request.expected_rev.is_some() && request.expected_rev != current {
            return Err(format!("conflict: map {id} was changed elsewhere"));
        }
        // 만든 때는 처음 저장할 때 한 번만 적고, 복제나 편집이 바꾸지 못하게 한다
        doc.set_created(match state.maps.get(&id) {
            Some(entry) => entry.doc.created().map(String::from),
            None => Some(now()),
        });
        state.resolve_doc(&doc, &mut vec![id.clone()])?;
        let entry = state.files.save_map(&doc)?;
        let rev = entry.rev.clone();
        let path = state.files.map_path(&id);
        state.wrote(path);
        state.maps.insert(id, entry);
        state.refresh_banks();
        Ok(described(&state, &doc, Some(&rev)))
    }

    fn delete_map(&self, id: &str, origin: Origin) -> Result<Json, String> {
        if origin != Origin::App {
            return Err("maps can only be deleted in the FieldMock app".into());
        }
        let mut state = self.shared.state();
        state.sync();
        if !state.maps.contains_key(id) && !state.broken.contains_key(id) {
            return Err(format!("no map with id {id}"));
        }
        let users: Vec<String> = state
            .maps
            .values()
            .filter(|entry| entry.doc.base() == Some(id))
            .map(|entry| entry.doc.id().to_string())
            .chain(
                state
                    .devices
                    .iter()
                    .filter(|device| device.map == id)
                    .map(|device| device.id.clone()),
            )
            .collect();
        if !users.is_empty() {
            return Err(format!("{id} is used by {}", users.join(", ")));
        }
        state.files.delete_map(id)?;
        state.maps.remove(id);
        state.broken.remove(id);
        state.dirty.remove(id);
        let path = state.files.map_path(id);
        state.wrote(path);
        Ok(Json::Null)
    }

    fn set_dirty(&self, value: Json, origin: Origin) -> Result<Json, String> {
        #[derive(Deserialize)]
        struct Dirty {
            ids: HashSet<String>,
        }
        if origin == Origin::App {
            let ids = params::<Dirty>(value)?.ids;
            let mut state = self.shared.state();
            state.dirty = ids;
            state.dirty_at = Instant::now();
        }
        Ok(Json::Null)
    }

    async fn create_variants(&self, request: Variants, origin: Origin) -> Result<Json, String> {
        let mut created = Vec::new();
        let mut to_start = Vec::new();
        {
            let mut state = self.shared.state();
            if !request.preview {
                state.sync();
            }
            let base = state.resolve(&request.base)?;
            let combos = combine_with(&base, &request.axes, &|at, by| protocol::shift(&base.family, at, by))?;
            let wanted_protocol = match request.devices.as_ref().map(|devices| devices.protocol.as_deref()) {
                Some(Some(id)) => Some(protocol::get(id)?.1),
                Some(None) => Some(
                    protocol::family(&base.family)
                        .ok_or_else(|| format!("no protocol uses {} addresses", base.family))?
                        .1,
                ),
                None => None,
            };
            if let Some(meta) = wanted_protocol
                && meta.family != base.family
            {
                return Err(wrong_family(&base, meta));
            }
            let (first_unit, last_unit) = wanted_protocol
                .and_then(|meta| meta.unit.as_ref())
                .map_or((1, 247), |unit| (unit.min.max(1), unit.max.min(247)));
            let mut devices = state.devices.clone();
            let mut unit = request
                .devices
                .as_ref()
                .and_then(|devices| devices.first_unit)
                .unwrap_or(first_unit);
            let mut docs: Vec<(MapDoc, bool)> = Vec::new();
            for combo in combos {
                let id = variant_id(&request.base, &combo.label, |id| {
                    state.maps.contains_key(id) || state.files.map_exists(id) || docs.iter().any(|(doc, _)| doc.id() == id)
                });
                let name = format!("{} {}", base.name, combo.label);
                let doc = MapDoc::Variant(Variant {
                    schema: 1,
                    id: id.clone(),
                    name: name.clone(),
                    description: String::new(),
                    created: Some(now()),
                    base: request.base.clone(),
                    ops: combo.ops,
                });
                let (issues, error, example) = match state.resolve_doc(&doc, &mut vec![id.clone()]) {
                    Ok(map) => (check(&map), None, example(&base, &map)),
                    Err(error) => (Vec::new(), Some(error), None),
                };
                let mut device = None;
                if let Some(wanted) = &request.devices
                    && issues.is_empty()
                    && error.is_none()
                {
                    let meta = wanted_protocol.expect("set with the devices");
                    // 포트를 함께 쓰는 프로토콜은 국번을, 아니면 포트를 올려 가며 자리를 찾는다
                    let mut port = wanted.port;
                    if meta.unit.is_some() {
                        let used = |unit: u8| devices.iter().any(|device| device.port == port && device.unit_id == unit);
                        while used(unit) {
                            unit = unit
                                .checked_add(1)
                                .filter(|unit| *unit <= last_unit)
                                .ok_or("there are not enough free unit ids on this port")?;
                        }
                    } else {
                        while devices.iter().any(|device| device.port == port) {
                            port = port.checked_add(1).ok_or("there are not enough free ports")?;
                        }
                    }
                    let config: DeviceConfig = params(json!({
                        "id": free_id(&devices, &id), "name": name, "map": id, "protocol": meta.id, "port": port, "unitId": unit,
                        "host": devices.iter().find(|device| device.port == port).map_or("127.0.0.1".into(), |device| device.host.to_string()),
                    }))?;
                    protocol::check_options(&config)?;
                    allowed(&config, origin)?;
                    device = Some(config.clone());
                    devices.push(config);
                }
                created.push(
                    json!({"id": id, "label": combo.label, "issues": issues, "error": error.clone(), "device": device, "example": example}),
                );
                docs.push((doc, error.is_some()));
            }
            if devices.len() > MAX_DEVICES {
                return Err(format!("a workspace holds up to {MAX_DEVICES} devices"));
            }
            if request.preview {
                return Ok(json!({"variants": created}));
            }
            if devices.len() != state.devices.len() {
                if request.devices.as_ref().is_some_and(|devices| devices.start) {
                    to_start = devices[state.devices.len()..].iter().map(|device| device.id.clone()).collect();
                }
                state.store_devices(devices)?;
            }
            // 풀 수 없는 변형은 이유만 알리고 파일로 남기지 않는다
            for (doc, _) in docs.into_iter().filter(|(_, broken)| !broken) {
                let entry = state.files.save_map(&doc)?;
                let path = state.files.map_path(doc.id());
                state.wrote(path);
                state.maps.insert(doc.id().into(), entry);
            }
        }
        let mut errors = Vec::new();
        for id in to_start {
            if let Err(error) = self.start(&id).await {
                errors.push(json!({"id": id, "error": error}));
            }
        }
        Ok(json!({"variants": created, "startErrors": errors}))
    }

    async fn save_device(&self, request: SaveDevice, origin: Origin) -> Result<Json, String> {
        let mut raw = request.device;
        // 포트를 적지 않은 새 기기는 프로토콜의 기본 포트를 쓴다
        if raw.get("port").is_none()
            && let Some(port) = protocol::get(raw["protocol"].as_str().unwrap_or(protocol::DEFAULT))
                .ok()
                .and_then(|(_, meta)| meta.default_port)
        {
            raw["port"] = json!(port);
        }
        let mut device: DeviceConfig = params(raw)?;
        device.name = device.name.trim().to_string();
        if !valid_id(&device.id) || device.name.is_empty() || device.port == 0 {
            return Err("a device needs a lowercase id, a name and a port".into());
        }
        let (_, meta) = protocol::get(&device.protocol)?;
        protocol::check_options(&device)?;
        allowed(&device, origin)?;
        let restart: Vec<String> = {
            let mut state = self.shared.state();
            state.sync();
            if !state.maps.contains_key(&device.map) {
                return Err(format!("no map with id {}", device.map));
            }
            if let Ok(map) = state.resolve(&device.map)
                && map.family != meta.family
            {
                return Err(wrong_family(&map, meta));
            }
            let mut devices = state.devices.clone();
            if request.create {
                if devices.len() >= MAX_DEVICES {
                    return Err(format!("a workspace holds up to {MAX_DEVICES} devices"));
                }
                device.id = free_id(&devices, &device.id);
                // 이미 네트워크에 연 포트에 더하는 기기는 그 설정을 따른다
                if let Some(other) = devices
                    .iter()
                    .find(|other| other.host.is_unspecified() && other.mixes_with(&device))
                {
                    device.host = other.host;
                }
                devices.push(device.clone());
            } else {
                let slot = devices.iter_mut().find(|other| other.id == device.id);
                *slot.ok_or_else(|| format!("no device with id {}", device.id))? = device.clone();
            }
            // 접속 범위는 포트마다 하나뿐이라 같은 포트의 기기를 함께 바꾼다
            for other in &mut devices {
                if other.mixes_with(&device) {
                    other.host = device.host;
                }
            }
            // 읽을 수 없는 설정의 다른 기기는 시작할 때 이유를 말한다
            let seats: Vec<_> = devices.iter().map(|one| protocol::seat(one).ok()).collect();
            let mine = protocol::seat(&device)?;
            for (index, one) in devices.iter().enumerate() {
                let Some(seat) = &seats[index] else { continue };
                if seat.key.endpoint != mine.key.endpoint {
                    continue;
                }
                for (other, other_seat) in devices[..index].iter().zip(&seats) {
                    let Some(other_seat) = other_seat else { continue };
                    let (first, second) = if other.id == device.id { (one, other) } else { (other, one) };
                    if let Some(error) = other_seat.clash(seat, &first.name, second) {
                        return Err(error);
                    }
                }
            }
            if state.banks.contains_key(&device.id) {
                state.runnable(&device.map)?;
            }
            let changed = devices
                .iter()
                .filter(|new| state.devices.iter().any(|old| old.id == new.id && old != *new));
            let restart = changed
                .map(|new| new.id.clone())
                .filter(|id| state.banks.contains_key(id))
                .collect();
            state.store_devices(devices)?;
            restart
        };
        for id in &restart {
            self.stop(id).await?;
        }
        for id in &restart {
            self.start(id).await?;
        }
        let running = self.shared.state().banks.contains_key(&device.id);
        Ok(json!({"device": device, "running": running}))
    }

    async fn delete_device(&self, id: &str, origin: Origin) -> Result<Json, String> {
        if origin != Origin::App {
            return Err("devices can only be deleted in the FieldMock app".into());
        }
        self.stop(id).await?;
        let mut state = self.shared.state();
        state.sync();
        let devices = state.devices.iter().filter(|device| device.id != id).cloned().collect();
        state.store_devices(devices)?;
        state.notes.remove(id);
        Ok(Json::Null)
    }

    pub async fn start(&self, id: &str) -> Result<(), String> {
        let mut net = self.net.lock().await;
        let result = self.start_locked(id, &mut net).await;
        let mut state = self.shared.state();
        match &result {
            Ok(()) => state.notes.remove(id),
            Err(error) => state.notes.insert(id.into(), error.clone()),
        };
        result
    }

    async fn start_locked(&self, id: &str, net: &mut Servers) -> Result<(), String> {
        let (key, starter) = {
            let mut state = self.shared.state();
            let device = state.device(id)?;
            if state.banks.contains_key(id) {
                return Ok(());
            }
            let (starter, meta) = protocol::get(&device.protocol)?;
            protocol::check_options(device)?;
            let seat = protocol::seat(device)?;
            let running = |other: &&DeviceConfig| other.id != id && state.banks.contains_key(&other.id);
            for other in state.devices.iter().filter(running) {
                if let Some(error) = protocol::seat(other).ok().and_then(|taken| taken.clash(&seat, &other.name, device)) {
                    return Err(error);
                }
            }
            let listens = matches!(seat.key.endpoint, protocol::Endpoint::Tcp(_) | protocol::Endpoint::Udp(_));
            let mixed = |other: &&DeviceConfig| listens && state.banks.contains_key(&other.id) && other.mixes_with(device);
            if let Some(other) = state.devices.iter().find(mixed) {
                return Err(format!(
                    "{} uses port {} with another listening address; devices on one port need the same one",
                    other.name, device.port
                ));
            }
            let map = state.runnable(&device.map)?;
            if map.family != meta.family {
                return Err(wrong_family(&map, meta));
            }
            // 서버가 뜨면서 값을 읽을 수 있게 저장소를 먼저 둔다
            let bank = Bank::new(map, state.freeze_all);
            state.banks.insert(id.into(), bank);
            (seat.key, starter)
        };
        if let std::collections::hash_map::Entry::Vacant(place) = net.entry(key.clone()) {
            match starter.start(Context::new(self.shared.clone(), key)).await {
                Ok(server) => {
                    place.insert(server);
                }
                Err(error) => {
                    self.shared.state().banks.remove(id);
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> Result<(), String> {
        let mut net = self.net.lock().await;
        {
            let mut state = self.shared.state();
            state.device(id)?;
            state.banks.remove(id);
            state.notes.remove(id);
        }
        close_idle(&self.shared, &mut net).await;
        Ok(())
    }

    async fn start_all(&self) -> Result<Json, String> {
        let ids: Vec<String> = self.shared.state().devices.iter().map(|device| device.id.clone()).collect();
        let mut errors = Vec::new();
        for id in &ids {
            if let Err(error) = self.start(id).await {
                errors.push(json!({"id": id, "error": error}));
            }
        }
        Ok(json!({"started": ids.len() - errors.len(), "errors": errors}))
    }

    async fn stop_all(&self) -> Result<Json, String> {
        let mut net = self.net.lock().await;
        self.shared.state().banks.clear();
        close_idle(&self.shared, &mut net).await;
        Ok(Json::Null)
    }

    fn read_points(&self, id: &str) -> Result<Json, String> {
        let state = self.shared.state();
        state.device(id)?;
        let bank = state.banks.get(id).ok_or_else(|| format!("device {id} is not running"))?;
        Ok(json!({"frozen": bank.frozen, "map": bank.map.id, "points": bank.views()}))
    }

    fn write_point(&self, request: Write) -> Result<Json, String> {
        let mut state = self.shared.state();
        let bank = state
            .banks
            .get_mut(&request.device)
            .ok_or_else(|| format!("device {} is not running", request.device))?;
        bank.hold(&request.point, &request.value)?;
        let point = bank.map.point(&request.point).expect("held above");
        let value = bank.value(point);
        Ok(json!({"text": value.to_string(), "value": value}))
    }

    fn release_point(&self, value: Json) -> Result<Json, String> {
        #[derive(Deserialize)]
        struct Release {
            device: String,
            point: String,
        }
        let Release { device, point } = params(value)?;
        let mut state = self.shared.state();
        state
            .banks
            .get_mut(&device)
            .ok_or_else(|| format!("device {device} is not running"))?
            .release(&point)?;
        Ok(Json::Null)
    }

    fn freeze(&self, value: Json, on: bool) -> Result<Json, String> {
        #[derive(Deserialize)]
        struct Target {
            #[serde(default)]
            device: Option<String>,
        }
        let mut state = self.shared.state();
        match params::<Target>(value)?.device {
            Some(id) => {
                state
                    .banks
                    .get_mut(&id)
                    .ok_or_else(|| format!("device {id} is not running"))?
                    .frozen = on
            }
            None => {
                state.freeze_all = on;
                state.banks.values_mut().for_each(|bank| bank.frozen = on);
            }
        }
        Ok(json!({"frozen": on}))
    }
}

fn described(state: &State, doc: &MapDoc, rev: Option<&str>) -> Json {
    match state.resolve_doc(doc, &mut vec![doc.id().to_string()]) {
        Ok(map) => json!({"map": doc, "rev": rev, "resolved": map, "issues": check(&map), "error": null}),
        Err(error) => json!({"map": doc, "rev": rev, "resolved": null, "issues": [], "error": error}),
    }
}

/// CSV 나 엑셀에서 항목을 읽는다. 큰 파일은 시간이 걸려 다른 요청을 막지 않는 곳에서 읽는다
async fn import_file(value: Json) -> Result<Json, String> {
    #[derive(Deserialize)]
    struct Import {
        /// Base64
        data: String,
        options: Options,
    }
    let Import { data, options } = params(value)?;
    let read = move || {
        let bytes = BASE64.decode(data).map_err(|_| "data must be Base64")?;
        serde_json::to_value(book::preview(&bytes, &options)?).map_err(|error| error.to_string())
    };
    tokio::task::spawn_blocking(read).await.map_err(|error| error.to_string())?
}

/// 맵을 엑셀이나 CSV 파일의 내용으로 바꾼다. 저장하지 않은 편집도 내보낼 수 있게 맵을 통째로 받는다
async fn export_map(value: Json) -> Result<Json, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Format {
        Xlsx,
        Csv,
    }
    #[derive(Deserialize)]
    struct Export {
        map: Map,
        format: Format,
        #[serde(default)]
        korean: bool,
    }
    let Export { map, format, korean } = params(value)?;
    let write = move || match format {
        Format::Xlsx => book::xlsx(&map, korean),
        Format::Csv => sheet::csv(&map, korean),
    };
    let bytes = tokio::task::spawn_blocking(write).await.map_err(|error| error.to_string())??;
    Ok(json!({"data": BASE64.encode(bytes)}))
}

fn wrong_family(map: &Map, meta: &protocol::Meta) -> String {
    format!(
        "map {} uses {} addresses, but {} needs a {} map",
        map.id, map.family, meta.name, meta.family
    )
}

/// 실행 중인 기기가 없는 서버를 멈춘다.
async fn close_idle(shared: &Shared, net: &mut Servers) {
    let used: HashSet<Key> = {
        let state = shared.state();
        state
            .devices
            .iter()
            .filter(|device| state.banks.contains_key(&device.id))
            .filter_map(|device| protocol::seat(device).ok())
            .map(|seat| seat.key)
            .collect()
    };
    let idle: Vec<Key> = net.keys().filter(|key| !used.contains(key)).cloned().collect();
    for key in idle {
        if let Some(server) = net.remove(&key) {
            server.stop().await;
        }
    }
}

async fn reload_if_changed(shared: &Shared, net: &tokio::sync::Mutex<Servers>) {
    let mut net = net.lock().await;
    shared.state().sync();
    close_idle(shared, &mut net).await;
}
