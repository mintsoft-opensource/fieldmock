use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

const CAPACITY: usize = 5000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub seq: u64,
    pub time: u64,
    pub protocol: &'static str,
    pub peer: String,
    pub listener: String,
    pub unit: u8,
    pub device: Option<String>,
    pub request: String,
    pub response: Option<String>,
    pub summary: String,
    pub exception: Option<u8>,
    /// 응답하지 않은 이유: unknownUnit | malformed
    pub problem: Option<&'static str>,
}

#[derive(Default)]
pub struct FrameLog {
    next: u64,
    entries: VecDeque<Frame>,
}

impl FrameLog {
    pub fn push(&mut self, mut frame: Frame) {
        self.next += 1;
        frame.seq = self.next;
        frame.time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(frame);
    }

    pub fn after(&self, seq: u64, limit: usize, device: Option<&str>) -> Vec<Frame> {
        let wanted = |frame: &&Frame| frame.seq > seq && device.is_none_or(|device| frame.device.as_deref() == Some(device));
        let mut frames: Vec<Frame> = self.entries.iter().rev().filter(wanted).take(limit).cloned().collect();
        frames.reverse();
        frames
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn total(&self) -> u64 {
        self.next
    }
}

/// 로그 한 줄에 남기는 바이트 수. 넘는 부분은 `…` 로 줄인다.
pub const MAX_LOGGED: usize = 2048;

pub fn hex(bytes: &[u8]) -> String {
    let mut text = bytes
        .iter()
        .take(MAX_LOGGED)
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if bytes.len() > MAX_LOGGED {
        text.push_str(" …");
    }
    text
}
