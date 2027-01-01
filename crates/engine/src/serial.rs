use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SerialPort {
    pub path: String,
    /// USB 제품 이름이나 라즈베리 파이 기본 시리얼 표시. 모르면 비어 있다
    pub label: String,
}

#[cfg(target_os = "linux")]
pub fn list() -> Vec<SerialPort> {
    linux::scan("/sys/class/tty".as_ref(), "/dev".as_ref())
}

#[cfg(not(target_os = "linux"))]
pub fn list() -> Vec<SerialPort> {
    use tokio_serial::SerialPortType;
    let mut ports: Vec<_> = tokio_serial::available_ports()
        .unwrap_or_default()
        .into_iter()
        // macOS 의 tty.* 는 같은 포트의 cu.* 와 달리 상대가 연결될 때까지 열리지 않는다
        .filter(|port| !port.port_name.starts_with("/dev/tty."))
        .map(|port| SerialPort {
            path: port.port_name,
            label: match port.port_type {
                SerialPortType::UsbPort(usb) => usb.product.unwrap_or_else(|| "USB".into()),
                _ => String::new(),
            },
        })
        .collect();
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    ports
}

/// libudev 없이 sysfs 로 찾는다
#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux {
    use super::SerialPort;
    use std::{fs, path::Path};

    pub fn scan(tty: &Path, dev: &Path) -> Vec<SerialPort> {
        // 라즈베리 파이 OS 는 GPIO 14·15 핀의 포트를 /dev/serial0 으로 이어 둔다. 실제 이름은 모델마다 다르다
        let pins = fs::read_link(dev.join("serial0"))
            .ok()
            .and_then(|to| Some(to.file_name()?.to_string_lossy().into_owned()));
        let mut ports: Vec<_> = fs::read_dir(tty)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let device = fs::canonicalize(entry.path().join("device")).ok()?;
                // PC 는 없는 포트도 ttyS0~31 로 만들고 종류를 0 으로 둔다
                let absent = fs::read_to_string(entry.path().join("type")).is_ok_and(|kind| kind.trim() == "0");
                if absent || pins.as_ref() == Some(&name) {
                    return None;
                }
                let usb = name.starts_with("ttyUSB") || name.starts_with("ttyACM");
                let product = device
                    .ancestors()
                    .take(4)
                    .find_map(|dir| fs::read_to_string(dir.join("product")).ok());
                Some(SerialPort {
                    path: dev.join(&name).to_string_lossy().into_owned(),
                    label: if usb {
                        product.map_or("USB".into(), |product| product.trim().into())
                    } else {
                        String::new()
                    },
                })
            })
            .collect();
        ports.sort_by(|a, b| a.path.cmp(&b.path));
        if let Some(name) = pins {
            let path = dev.join("serial0").to_string_lossy().into_owned();
            ports.insert(
                0,
                SerialPort {
                    path,
                    label: format!("Raspberry Pi GPIO, {name}"),
                },
            );
        }
        ports
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn finds_raspberry_pi_and_usb_ports() {
        let root = tempfile::tempdir().unwrap();
        let (tty, dev, hw) = (root.path().join("tty"), root.path().join("dev"), root.path().join("hw"));
        fs::create_dir_all(&dev).unwrap();
        let add = |name: &str, device: Option<&str>, kind: Option<&str>| {
            fs::create_dir_all(tty.join(name)).unwrap();
            if let Some(device) = device {
                fs::create_dir_all(hw.join(device)).unwrap();
                symlink(hw.join(device), tty.join(name).join("device")).unwrap();
            }
            if let Some(kind) = kind {
                fs::write(tty.join(name).join("type"), kind).unwrap();
            }
        };
        add("ttyS0", Some("uart"), Some("5\n"));
        add("ttyS1", Some("none"), Some("0\n"));
        add("ttyAMA0", Some("pl011"), Some("32\n"));
        add("ttyUSB0", Some("1-1/1-1:1.0/ttyUSB0"), None);
        add("tty1", None, None);
        fs::write(hw.join("1-1/product"), "USB-RS485\n").unwrap();
        symlink("ttyS0", dev.join("serial0")).unwrap();

        let found: Vec<_> = linux::scan(&tty, &dev)
            .into_iter()
            .map(|port| (port.path.rsplit('/').next().unwrap().to_owned(), port.label))
            .collect();
        let expected = [("serial0", "Raspberry Pi GPIO, ttyS0"), ("ttyAMA0", ""), ("ttyUSB0", "USB-RS485")];
        assert_eq!(found, expected.map(|(path, label)| (path.to_owned(), label.to_owned())));
    }
}
