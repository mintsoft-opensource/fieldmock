//! 사용자 정의 프레임을 받는 쪽. 프레임 하나에 모든 항목이 들어 있어 쓸 때도 프레임을 통째로 보낸다.

use std::net::SocketAddr;
use std::ops::Range;
use std::time::Duration;

use fieldmock_core::Point;

use super::{Layout, SPACE};
use crate::bank::Slot;
use crate::client::Failure;
use crate::workspace::DeviceConfig;

pub struct Frame {
    layout: Layout,
    body: usize,
    /// UDP 로 주기 전송을 받을 이쪽 주소
    pub target: Option<SocketAddr>,
}

impl Frame {
    /// `slots` 는 `points` 와 같은 순서다
    pub fn new(device: &DeviceConfig, points: &[Point], slots: &[Slot]) -> Result<Self, String> {
        let layout = Layout::new(device)?;
        let body = layout.length(points.iter().zip(slots.iter().copied()))?;
        let target = if device.protocol == "custom-udp" {
            super::udp::push_target(device, &layout)?
        } else {
            None
        };
        Ok(Frame { layout, body, target })
    }

    /// 요청하지 않아도 이 간격으로 프레임이 온다
    pub fn every(&self) -> Option<Duration> {
        self.layout.push.then_some(self.layout.interval)
    }

    pub fn size(&self) -> usize {
        self.layout.size(self.body)
    }

    /// 앞부분만 정해져 있으면 나머지는 00 으로 채운다. 아무 요청에나 답하는 기기에는 00 하나를 보낸다
    pub fn request(&self) -> Vec<u8> {
        let mut request = self.layout.prefix.clone();
        request.resize(self.layout.request.max(request.len()).max(1), 0);
        request
    }

    pub fn open<'a>(&self, frame: &'a [u8]) -> Result<&'a [u8], Failure> {
        self.layout.open(frame, self.body).map_err(Failure::Io)
    }

    /// 쌓인 바이트에서 프레임 하나의 자리. 도중에 접속했거나 바이트를 잃었어도 다음 프레임을 찾는다
    pub fn find(&self, bytes: &[u8]) -> Option<Range<usize>> {
        let size = self.size();
        let mut starts = 0..(bytes.len() + 1).saturating_sub(size);
        let start = starts.find(|start| self.open(&bytes[*start..start + size]).is_ok());
        // 온전한 프레임이 들어 있을 만큼 왔는데 없으면 설정이 다르다. 그 이유는 여는 쪽이 알린다
        let start = start.or_else(|| (bytes.len() >= size * 2).then_some(0))?;
        Some(start..start + size)
    }

    pub fn seal(&self, body: &[u8]) -> Vec<u8> {
        self.layout.seal(body)
    }
}

/// 받은 본문에서 항목의 바이트. 비트면 0 이나 1 하나다
pub fn cells(body: &[u8], slot: Slot, count: u16) -> Result<Vec<u16>, Failure> {
    let start = slot.offset as usize;
    let bytes = body.get(start..start + usize::from(count)).filter(|_| slot.space == SPACE);
    let bytes = bytes.ok_or(Failure::Unmapped)?;
    Ok(match slot.bit {
        Some(bit) => vec![u16::from(bytes[0] >> bit & 1)],
        None => bytes.iter().map(|byte| u16::from(*byte)).collect(),
    })
}

pub fn put(body: &mut [u8], slot: Slot, cells: &[u16]) -> Result<(), Failure> {
    let start = slot.offset as usize;
    let count = if slot.bit.is_some() { 1 } else { cells.len() };
    let place = body.get_mut(start..start + count).ok_or(Failure::Unmapped)?;
    match slot.bit {
        Some(bit) => place[0] = place[0] & !(1 << bit) | u8::from(cells[0] != 0) << bit,
        None => place.iter_mut().zip(cells).for_each(|(byte, cell)| *byte = *cell as u8),
    }
    Ok(())
}

pub fn accepts_writes(device: &DeviceConfig) -> bool {
    device.flag("writes")
}
