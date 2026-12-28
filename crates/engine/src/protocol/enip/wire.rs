//! 리틀엔디언 읽기와 CIP 경로

/// 모자라면 `None` 을 주는 읽기 창
#[derive(Clone, Copy)]
pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*taken)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
}

/// 요청 경로에서 읽어 낸 것. 이름은 소문자로 `.` 로 잇고, 마지막 이름 뒤의 번호만 `element` 에 둔다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Path {
    pub name: String,
    pub element: Option<u32>,
    pub class: Option<u32>,
    pub instance: Option<u32>,
    pub attribute: Option<u32>,
}

impl Path {
    pub fn parse(data: &[u8]) -> Option<Path> {
        let mut data = Bytes(data);
        let mut path = Path::default();
        while let Some(segment) = data.u8() {
            // 하위 2비트는 값의 크기다. 16·32비트 값 앞에는 채움 바이트가 있다
            let mut logical = || match segment & 3 {
                0 => data.u8().map(u32::from),
                1 => {
                    data.u8()?;
                    data.u16().map(u32::from)
                }
                2 => {
                    data.u8()?;
                    data.u32()
                }
                _ => None,
            };
            match segment {
                0x91 => {
                    let size = usize::from(data.u8()?);
                    let name = std::str::from_utf8(data.take(size)?).ok().filter(|name| !name.is_empty())?;
                    if size % 2 == 1 {
                        data.u8()?;
                    }
                    path.close();
                    if !path.name.is_empty() {
                        path.name.push('.');
                    }
                    path.name.push_str(&name.to_ascii_lowercase());
                }
                0x20..=0x22 => path.class = Some(logical()?),
                0x24..=0x26 => path.instance = Some(logical()?),
                0x28..=0x2A => {
                    let element = logical()?;
                    path.close();
                    path.element = Some(element);
                }
                0x30..=0x32 => path.attribute = Some(logical()?),
                _ => return None,
            }
        }
        Some(path)
    }

    /// 뒤에 다른 조각이 오면 앞의 번호는 이름의 일부다.
    fn close(&mut self) {
        if let Some(element) = self.element.take() {
            self.name.push_str(&format!("[{element}]"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_the_manual_are_read() {
        let named = |name: &str, element| Path {
            name: name.into(),
            element,
            ..Path::default()
        };
        // 1756-PM020 Read Tag Service
        assert_eq!(Path::parse(b"\x91\x0ATotalCount"), Some(named("totalcount", None)));
        let instance = Path {
            class: Some(0x6B),
            instance: Some(0xF68F),
            ..Path::default()
        };
        assert_eq!(Path::parse(&[0x20, 0x6B, 0x25, 0, 0x8F, 0xF6]), Some(instance));
        assert_eq!(Path::parse(b"\x91\x05parts\0\x28\x03"), Some(named("parts", Some(3))));
        assert_eq!(Path::parse(b"\x91\x05parts\0\x29\0\x01\x01"), Some(named("parts", Some(257))));
        let nested = b"\x91\x0CProgram:Main\x91\x02Ab\x28\x02\x91\x01c\0";
        assert_eq!(Path::parse(nested), Some(named("program:main.ab[2].c", None)));
        for bad in [
            &b"\x91\x0ATotal"[..],
            b"\x91\x00",
            b"\x91\x05parts",
            b"\x20",
            b"\x25\0\x01",
            b"\x34\x04",
            b"\x23\0\0",
        ] {
            assert_eq!(Path::parse(bad), None, "{bad:?}");
        }
    }
}
