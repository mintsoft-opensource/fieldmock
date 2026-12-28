use std::path::Path;

const FILES: [(&str, &str); 3] = [
    ("maps/power-meter.yaml", include_str!("../sample/maps/power-meter.yaml")),
    ("maps/temp-sensor.yaml", include_str!("../sample/maps/temp-sensor.yaml")),
    ("workspace.yaml", include_str!("../sample/workspace.yaml")),
];

/// 예시 맵과 기기를 만든다. 이미 있는 작업 폴더에는 쓰지 않는다.
pub fn create(root: &Path) -> Result<(), String> {
    if root.join("maps").exists() || root.join("workspace.yaml").exists() {
        return Err(format!("{} already is a FieldMock folder", root.display()));
    }
    std::fs::create_dir_all(root.join("maps")).map_err(|error| error.to_string())?;
    for (name, text) in FILES {
        std::fs::write(root.join(name), text).map_err(|error| error.to_string())?;
    }
    Ok(())
}
