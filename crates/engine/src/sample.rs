use std::path::Path;

use crate::time::now;
use crate::workspace::parse_map;

const FILES: [(&str, &str); 7] = [
    ("maps/power-meter.yaml", include_str!("../sample/maps/power-meter.yaml")),
    ("maps/temp-sensor.yaml", include_str!("../sample/maps/temp-sensor.yaml")),
    ("maps/solar-inverter.yaml", include_str!("../sample/maps/solar-inverter.yaml")),
    ("maps/pcs.yaml", include_str!("../sample/maps/pcs.yaml")),
    ("maps/bss.yaml", include_str!("../sample/maps/bss.yaml")),
    ("maps/ess.yaml", include_str!("../sample/maps/ess.yaml")),
    ("workspace.yaml", include_str!("../sample/workspace.yaml")),
];

/// 예시 맵과 기기를 만든다. 이미 있는 작업 폴더에는 쓰지 않는다.
pub fn create(root: &Path) -> Result<(), String> {
    if root.join("maps").exists() || root.join("workspace.yaml").exists() {
        return Err(format!("{} already is a FieldMock folder", root.display()));
    }
    std::fs::create_dir_all(root.join("maps")).map_err(|error| error.to_string())?;
    let created = format!("schema: 1\ncreated: {}\n", now());
    for (name, text) in FILES {
        let text = if name.starts_with("maps/") {
            text.replacen("schema: 1\n", &created, 1)
        } else {
            text.into()
        };
        std::fs::write(root.join(name), text).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// 새 맵을 만들 때 고를 수 있는 예시 맵
pub fn maps() -> Result<Vec<serde_json::Value>, String> {
    FILES
        .iter()
        .filter(|(name, _)| name.starts_with("maps/"))
        .map(|(_, text)| serde_json::to_value(parse_map(text)?).map_err(|error| error.to_string()))
        .collect()
}
