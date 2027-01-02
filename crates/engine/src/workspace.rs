use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use fieldmock_core::{MapDoc, valid_id};
use serde::{Deserialize, Serialize};

pub type Stamp = (SystemTime, u64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceConfig {
    pub id: String,
    pub name: String,
    pub map: String,
    #[serde(default = "modbus_tcp", skip_serializing_if = "is_modbus_tcp")]
    pub protocol: String,
    #[serde(default = "localhost")]
    pub host: IpAddr,
    #[serde(default = "port")]
    pub port: u16,
    #[serde(default = "unit")]
    pub unit_id: u8,
    /// 프로토콜마다 다른 설정. 쓸 수 있는 키는 프로토콜 메타데이터의 `fields` 가 알려준다.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, serde_json::Value>,
}

impl DeviceConfig {
    pub fn address(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.options.get(key)?.as_str().map(str::trim).filter(|text| !text.is_empty())
    }

    /// 숫자로 적었거나 숫자로 읽히는 글자인 설정
    pub fn number(&self, key: &str) -> Option<f64> {
        let value = self.options.get(key)?;
        value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
    }

    pub fn flag(&self, key: &str) -> bool {
        self.options.get(key).is_some_and(|value| value == true || value == "true")
    }

    /// 한 포트를 함께 쓸 수 없는 두 주소. 하나라도 모든 주소(0.0.0.0)로 열면 다른 쪽을 가린다.
    pub fn mixes_with(&self, other: &DeviceConfig) -> bool {
        self.port == other.port && self.host != other.host && (self.host.is_unspecified() || other.host.is_unspecified())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceFile {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    devices: Vec<DeviceConfig>,
}

#[derive(Clone)]
pub struct Entry {
    pub doc: MapDoc,
    pub rev: String,
}

pub struct Files {
    root: PathBuf,
}

impl Files {
    pub fn new(root: &Path) -> Self {
        Files { root: root.to_path_buf() }
    }

    fn maps(&self) -> PathBuf {
        self.root.join("maps")
    }

    pub fn map_path(&self, id: &str) -> PathBuf {
        self.maps().join(format!("{id}.yaml"))
    }

    pub fn devices_path(&self) -> PathBuf {
        self.root.join("workspace.yaml")
    }

    /// 파일이 바뀌었는지 싸게 알아보기 위한 수정 시각과 크기
    pub fn stamps(&self) -> BTreeMap<PathBuf, Stamp> {
        let maps = std::fs::read_dir(self.maps())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| map_id(path).is_some());
        maps.chain([self.devices_path()])
            .filter_map(|path| {
                let meta = std::fs::metadata(&path).ok()?;
                Some((path, (meta.modified().ok()?, meta.len())))
            })
            .collect()
    }

    /// 읽을 수 없는 파일은 건너뛰고 이유를 따로 돌려준다.
    pub fn load_maps(&self) -> (BTreeMap<String, Entry>, BTreeMap<String, String>) {
        let (mut entries, mut problems) = (BTreeMap::new(), BTreeMap::new());
        for path in self.stamps().into_keys().filter(|path| *path != self.devices_path()) {
            let Some(id) = map_id(&path) else { continue };
            match read_map(&path, &id) {
                Ok(entry) => {
                    entries.insert(id, entry);
                }
                Err(error) => {
                    problems.insert(id, error);
                }
            }
        }
        (entries, problems)
    }

    pub fn save_map(&self, doc: &MapDoc) -> Result<Entry, String> {
        std::fs::create_dir_all(self.maps()).map_err(|error| error.to_string())?;
        let text = serde_yaml_ng::to_string(doc).map_err(|error| error.to_string())?;
        write(&self.map_path(doc.id()), &text)?;
        Ok(Entry {
            doc: doc.clone(),
            rev: revision(&text),
        })
    }

    pub fn map_exists(&self, id: &str) -> bool {
        self.map_path(id).exists()
    }

    pub fn delete_map(&self, id: &str) -> Result<(), String> {
        std::fs::remove_file(self.map_path(id)).map_err(|error| error.to_string())
    }

    pub fn load_devices(&self) -> Result<Vec<DeviceConfig>, String> {
        let text = match std::fs::read_to_string(self.devices_path()) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let file: WorkspaceFile = serde_yaml_ng::from_str(&text).map_err(|error| error.to_string())?;
        if file.schema > 1 {
            return Err(format!("unsupported schema {}", file.schema));
        }
        for (index, device) in file.devices.iter().enumerate() {
            if !valid_id(&device.id) || file.devices[..index].iter().any(|other| other.id == device.id) {
                return Err(format!("device id \"{}\" is invalid or used twice", device.id));
            }
        }
        Ok(file.devices)
    }

    pub fn save_devices(&self, devices: &[DeviceConfig]) -> Result<(), String> {
        let file = WorkspaceFile {
            schema: 1,
            devices: devices.to_vec(),
        };
        write(
            &self.devices_path(),
            &serde_yaml_ng::to_string(&file).map_err(|error| error.to_string())?,
        )
    }
}

fn map_id(path: &Path) -> Option<String> {
    (path.extension()? == "yaml").then(|| path.file_stem()?.to_str().map(String::from))?
}

fn read_map(path: &Path, id: &str) -> Result<Entry, String> {
    if !valid_id(id) {
        return Err("the file name must use lowercase letters, digits, - or _".into());
    }
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let doc = parse_map(&text)?;
    if doc.id() != id {
        return Err(format!("the file name is {id} but the id inside is {}", doc.id()));
    }
    Ok(Entry { doc, rev: revision(&text) })
}

pub(crate) fn parse_map(text: &str) -> Result<MapDoc, String> {
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|error| error.to_string())?;
    MapDoc::from_json(to_json(value)?)
}

/// YAML 은 숫자 키(`labels: { 0: 정지 }`)를 허용하므로 문자열 키로 바꾼다.
fn to_json(value: serde_yaml_ng::Value) -> Result<serde_json::Value, String> {
    use serde_yaml_ng::Value as Yaml;
    Ok(match value {
        Yaml::Mapping(map) => {
            let pairs = map.into_iter().map(|(key, value)| {
                let key = match key {
                    Yaml::String(key) => key,
                    Yaml::Number(key) => key.to_string(),
                    _ => return Err("map keys must be text or numbers".to_string()),
                };
                Ok((key, to_json(value)?))
            });
            serde_json::Value::Object(pairs.collect::<Result<_, _>>()?)
        }
        Yaml::Sequence(items) => serde_json::Value::Array(items.into_iter().map(to_json).collect::<Result<_, _>>()?),
        other => serde_json::to_value(other).map_err(|error| error.to_string())?,
    })
}

fn revision(text: &str) -> String {
    digest(text.as_bytes())
}

/// FNV-1a. 앱과 CLI 가 다른 Rust 버전으로 빌드돼도 같은 값이 나와야 해서 표준 해시를 쓰지 않는다.
pub fn digest(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// 쓰다가 중단돼도 원래 파일이 남도록 임시 파일을 만든 뒤 바꾼다.
fn write(path: &Path, text: &str) -> Result<(), String> {
    let temporary = path.with_extension("yaml.tmp");
    std::fs::write(&temporary, text)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn modbus_tcp() -> String {
    crate::protocol::DEFAULT.into()
}
fn is_modbus_tcp(protocol: &String) -> bool {
    protocol == crate::protocol::DEFAULT
}
fn localhost() -> IpAddr {
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}
fn port() -> u16 {
    5020
}
fn unit() -> u8 {
    1
}
