use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::fault::Kind;

const CAPACITY: usize = 5000;
const MAX_CLIENTS: usize = 500;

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
    /// 일부러 낸 장애
    pub fault: Option<Kind>,
    #[serde(skip)]
    pub unasked: bool,
}

/// 서버에 접속했거나 요청을 보낸 상대 하나
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub peer: String,
    /// 접속이 없는 프로토콜(UDP, 직렬 포트)이면 `None`
    pub connected: Option<bool>,
    pub since: u64,
    pub last: Option<u64>,
    pub requests: u64,
    /// 요청을 받은 기기
    #[serde(skip)]
    devices: BTreeSet<String>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[derive(Default)]
pub struct FrameLog {
    next: u64,
    /// 서버의 주소와 상대의 주소로 찾는다. 기록을 비우거나 오래된 줄이 밀려나도 남는다
    clients: HashMap<(String, String), Client>,
    entries: VecDeque<Frame>,
}

impl FrameLog {
    pub fn push(&mut self, mut frame: Frame) {
        self.next += 1;
        frame.seq = self.next;
        frame.time = now();
        self.count(&frame);
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(frame);
    }

    fn count(&mut self, frame: &Frame) {
        // MQTT 의 내장 브로커처럼 서버가 스스로 보낸 것은 클라이언트가 아니다. 직렬 포트는 상대의 이름도 포트다
        if frame.peer == frame.listener && frame.peer.parse::<SocketAddr>().is_ok() {
            return;
        }
        let key = (frame.listener.clone(), frame.peer.clone());
        if self.clients.len() >= MAX_CLIENTS && !self.clients.contains_key(&key) {
            let oldest = self
                .clients
                .iter()
                .min_by_key(|(_, client)| client.last)
                .map(|(key, _)| key.clone());
            oldest.and_then(|key| self.clients.remove(&key));
        }
        let client = self.clients.entry(key).or_insert_with(|| Client {
            peer: frame.peer.clone(),
            connected: None,
            since: frame.time,
            last: None,
            requests: 0,
            devices: BTreeSet::new(),
        });
        client.last = Some(frame.time);
        client.requests += u64::from(!frame.unasked);
        client.devices.extend(frame.device.clone());
    }

    /// 이 기기의 클라이언트. `open` 은 지금 열려 있는 접속이고, 접속이 없는 프로토콜이면 `None` 이다.
    /// 포트를 함께 쓰는 다른 기기에만 요청한 상대와, 상대 없이 발행한 기록은 뺀다.
    pub fn clients(&self, listener: &str, device: &str, open: Option<Vec<(String, u64)>>) -> Vec<Client> {
        let mut found: BTreeMap<String, Client> = self
            .clients
            .iter()
            .filter(|((other, peer), _)| other == listener && peer != listener)
            .map(|((_, peer), client)| {
                let connected = open.as_ref().map(|_| false);
                (
                    peer.clone(),
                    Client {
                        connected,
                        ..client.clone()
                    },
                )
            })
            .collect();
        for (peer, since) in open.into_iter().flatten() {
            let client = found.entry(peer.clone()).or_insert(Client {
                peer,
                connected: None,
                since,
                last: None,
                requests: 0,
                devices: BTreeSet::new(),
            });
            client.connected = Some(true);
            client.since = since;
        }
        let mut clients: Vec<Client> = found
            .into_values()
            .filter(|client| client.devices.is_empty() || client.devices.contains(device))
            .collect();
        clients.sort_by_key(|client| std::cmp::Reverse((client.connected, client.last.unwrap_or(client.since))));
        clients.truncate(100);
        clients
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
