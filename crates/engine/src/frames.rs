use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

const CAPACITY: usize = 5000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub seq: u64,
    pub time: u64,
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

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ")
}

pub fn summary(pdu: &[u8]) -> String {
    let word = |at: usize| pdu.get(at..at + 2).map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
    let Some(function) = pdu.first() else { return "empty".into() };
    match (function, word(1), word(3)) {
        (1..=4 | 15 | 16, Some(start), Some(count)) => format!("FC{function:02} @{start} ×{count}"),
        (5 | 6, Some(start), Some(value)) => format!("FC{function:02} @{start} = {value}"),
        _ => format!("FC{function:02}"),
    }
}
