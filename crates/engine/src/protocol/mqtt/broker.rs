//! 기기와 함께 뜨는 작은 MQTT 3.1.1 브로커. 세션은 접속이 끝나면 사라진다.
//! 받는 쪽마다 크기가 정해진 대기열을 두므로 느린 구독자는 자기 메시지만 잃거나 끊긴다.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Result;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tokio::time::timeout;

use super::codec::{self, Connect, Message, Packet, Refusal, malformed};
use crate::protocol::transport::Stream;
use crate::protocol::{Context, Record};

/// 받는 쪽 하나에 쌓아 두는 바이트
const MAX_QUEUED: usize = 4 * 1024 * 1024;
/// 바깥 클라이언트가 남길 수 있는 보존 메시지의 전체 바이트
const MAX_RETAINED: usize = 2 * 1024 * 1024;
/// 접속 하나가 등록할 수 있는 구독 필터의 전체 바이트와, 와일드카드가 든 필터의 개수
const MAX_FILTERS: usize = 512 * 1024;
const MAX_WILDCARDS: usize = 200;
/// 확인을 기다리는 QoS 1 메시지 수
const MAX_INFLIGHT: usize = 1000;
/// 메시지 하나를 담아 두는 데 드는 어림 비용
const OVERHEAD: usize = 64;
const BATCH: usize = 32 * 1024;
const CONNECT_WITHIN: Duration = Duration::from_secs(10);
const WRITE_WITHIN: Duration = Duration::from_secs(30);

enum Item {
    Raw(Vec<u8>),
    Publish { message: Arc<Message>, qos: u8, retain: bool },
}

impl Item {
    fn cost(&self) -> usize {
        OVERHEAD
            + match self {
                Item::Raw(bytes) => bytes.len(),
                Item::Publish { message, .. } => message.topic.len() + message.payload.len(),
            }
    }
}

#[derive(Default)]
struct Queue {
    items: VecDeque<Item>,
    bytes: usize,
    inflight: HashSet<u16>,
    last_id: u16,
    closed: bool,
}

#[derive(Default)]
struct Outbox {
    queue: Mutex<Queue>,
    ready: Notify,
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// 기다리지 않는다. 가득 차면 QoS 0 은 버리고, 버릴 수 없는 것이면 접속을 끊는다.
    fn push(&self, item: Item) {
        let mut queue = self.lock();
        let cost = item.cost();
        if queue.closed || (queue.bytes + cost > MAX_QUEUED && matches!(item, Item::Publish { qos: 0, .. })) {
            return;
        }
        if queue.bytes + cost > MAX_QUEUED {
            drop(queue);
            return self.close();
        }
        queue.bytes += cost;
        queue.items.push_back(item);
        drop(queue);
        self.ready.notify_one();
    }

    fn close(&self) {
        let mut queue = self.lock();
        *queue = Queue {
            closed: true,
            ..Queue::default()
        };
        drop(queue);
        self.ready.notify_one();
    }

    fn acknowledged(&self, id: u16) {
        self.lock().inflight.remove(&id);
        self.ready.notify_one();
    }

    /// 보낼 바이트를 한 묶음 꺼낸다. 닫혔으면 `None`.
    async fn next(&self) -> Option<Vec<u8>> {
        loop {
            let mut out = Vec::new();
            {
                let mut queue = self.lock();
                if queue.closed {
                    return None;
                }
                while out.len() < BATCH {
                    let full = queue.inflight.len() >= MAX_INFLIGHT;
                    if full && matches!(queue.items.front(), Some(Item::Publish { qos: 1, .. })) {
                        break;
                    }
                    let Some(item) = queue.items.pop_front() else { break };
                    queue.bytes = queue.bytes.saturating_sub(item.cost());
                    match item {
                        Item::Raw(bytes) => out.extend(bytes),
                        Item::Publish { message, qos, retain } => {
                            let id = if qos == 0 { 0 } else { queue.take_id() };
                            out.extend(codec::publish(&message, qos, retain, id));
                        }
                    }
                }
            }
            if !out.is_empty() {
                return Some(out);
            }
            self.ready.notified().await;
        }
    }
}

impl Queue {
    /// `MAX_INFLIGHT` 가 65535 보다 작으므로 빈 번호가 늘 있다.
    fn take_id(&mut self) -> u16 {
        loop {
            self.last_id = self.last_id.checked_add(1).unwrap_or(1);
            if self.inflight.insert(self.last_id) {
                return self.last_id;
            }
        }
    }
}

struct Session {
    client: String,
    exact: HashMap<String, u8>,
    wild: Vec<(String, u8)>,
    filter_bytes: usize,
    outbox: Arc<Outbox>,
}

impl Session {
    fn qos_for(&self, topic: &str) -> Option<u8> {
        let wild = self
            .wild
            .iter()
            .filter(|(filter, _)| codec::matches(filter, topic))
            .map(|(_, qos)| *qos);
        wild.chain(self.exact.get(topic).copied()).max()
    }

    fn remove(&mut self, filter: &str) {
        let wild = self.wild.len();
        self.wild.retain(|(one, _)| one != filter);
        if self.exact.remove(filter).is_some() || self.wild.len() < wild {
            self.filter_bytes = self.filter_bytes.saturating_sub(filter.len() + OVERHEAD);
        }
    }

    fn add(&mut self, filter: &str, qos: u8) -> bool {
        self.remove(filter);
        let wild = filter.contains(['+', '#']);
        let cost = filter.len() + OVERHEAD;
        if !codec::is_filter(filter) || self.filter_bytes + cost > MAX_FILTERS || (wild && self.wild.len() >= MAX_WILDCARDS) {
            return false;
        }
        self.filter_bytes += cost;
        if wild {
            self.wild.push((filter.into(), qos));
        } else {
            self.exact.insert(filter.into(), qos);
        }
        true
    }
}

#[derive(Default)]
struct State {
    next: u64,
    sessions: HashMap<u64, Session>,
    retained: BTreeMap<String, Arc<Message>>,
    retained_bytes: usize,
}

pub struct Broker {
    ctx: Context,
    state: Mutex<State>,
}

/// 접속한 쪽. 기기 자신은 프로세스 안에서 붙으며 크기 제한과 로그에서 빠진다.
#[derive(Clone, PartialEq)]
pub enum Peer {
    Device,
    Remote(String),
}

impl Broker {
    pub fn new(ctx: Context) -> Arc<Self> {
        Arc::new(Broker {
            ctx,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn log(&self, peer: &Peer, request: &[u8], response: Option<&[u8]>, summary: String, problem: Option<&'static str>) {
        if let Peer::Remote(peer) = peer {
            self.ctx.log(Record {
                peer: peer.clone(),
                device: self.ctx.only(|device, _| device.id.clone()),
                request,
                response,
                unasked: summary.starts_with("CONNECT") || summary == "UNSUBSCRIBE",
                summary,
                problem,
                ..Record::default()
            });
        }
    }

    pub async fn serve<S: Stream>(self: Arc<Self>, stream: S, peer: Peer) -> Result<()> {
        let limit = if peer == Peer::Device { usize::MAX } else { codec::MAX_PACKET };
        let (mut reader, mut writer) = tokio::io::split(stream);
        let first = match timeout(CONNECT_WITHIN, codec::read(&mut reader, limit)).await? {
            Ok(packet) => packet,
            Err(error) => return self.broken(&peer, error),
        };
        let (connect, public) = match codec::parse_connect(&first) {
            Ok(parsed) => parsed,
            Err(Refusal::Code(code)) => return self.refuse(&mut writer, &peer, codec::greeting(&first), code).await,
            Err(Refusal::Malformed) => {
                self.log(&peer, &[], None, "not a CONNECT packet".into(), Some("malformed"));
                return Ok(());
            }
        };
        let shown = first.bytes.get(..public).unwrap_or_default();
        if !self.knows(&connect) {
            return self.refuse(&mut writer, &peer, shown, 4).await;
        }
        if connect.client.is_empty() && !connect.clean {
            return self.refuse(&mut writer, &peer, shown, 2).await;
        }
        let accepted = [codec::CONNACK << 4, 2, 0, 0];
        writer.write_all(&accepted).await?;
        self.log(&peer, shown, Some(&accepted), format!("CONNECT {}", connect.client), None);

        let outbox = Arc::new(Outbox::default());
        let id = self.join(&connect, outbox.clone());
        let ended = tokio::select! {
            ended = self.receive(&mut reader, limit, &connect, id, &outbox, &peer) => ended,
            ended = send(&mut writer, &outbox) => ended.map(|()| false),
        };
        self.state().sessions.remove(&id);
        if !matches!(ended, Ok(true))
            && let Some(will) = connect.will
        {
            self.publish(will, &peer);
        }
        ended.map(|_| ())
    }

    fn broken(&self, peer: &Peer, error: std::io::Error) -> Result<()> {
        if error.kind() == std::io::ErrorKind::InvalidData {
            self.log(peer, &[], None, error.to_string(), Some("malformed"));
        }
        Err(error)
    }

    async fn refuse<W: AsyncWrite + Unpin>(&self, writer: &mut W, peer: &Peer, request: &[u8], code: u8) -> Result<()> {
        let reply = [codec::CONNACK << 4, 2, 0, code];
        let why = match code {
            1 => "refused: only MQTT 3.1.1 is supported",
            2 => "refused: a session without a client id must be clean",
            _ => "refused: wrong user name or password",
        };
        self.log(peer, request, Some(&reply), format!("CONNECT {why}"), None);
        writer.write_all(&reply).await
    }

    /// 기기에 사용자 이름이 적혀 있으면 같은 이름과 비밀번호만 받는다.
    fn knows(&self, connect: &Connect) -> bool {
        self.ctx
            .only(|device, _| {
                device.text("username").is_none_or(|username| {
                    let password = device.text("password").unwrap_or_default();
                    connect.username.as_deref() == Some(username) && connect.password.as_deref().unwrap_or_default() == password.as_bytes()
                })
            })
            .unwrap_or(false)
    }

    /// 3.1.4: 같은 이름으로 다시 접속하면 먼저 접속을 끊는다.
    fn join(&self, connect: &Connect, outbox: Arc<Outbox>) -> u64 {
        let mut state = self.state();
        if !connect.client.is_empty() {
            for session in state.sessions.values().filter(|session| session.client == connect.client) {
                session.outbox.close();
            }
        }
        state.next += 1;
        let id = state.next;
        let session = Session {
            client: connect.client.clone(),
            exact: HashMap::new(),
            wild: Vec::new(),
            filter_bytes: 0,
            outbox,
        };
        state.sessions.insert(id, session);
        id
    }

    fn publish(&self, message: Message, peer: &Peer) {
        let mut state = self.state();
        let message = Arc::new(message);
        if message.retain {
            let cost = |message: &Message| message.topic.len() + message.payload.len() + OVERHEAD;
            if let Some(old) = state.retained.remove(&message.topic) {
                state.retained_bytes = state.retained_bytes.saturating_sub(cost(&old));
            }
            let room = *peer == Peer::Device || state.retained_bytes + cost(&message) <= MAX_RETAINED;
            if !message.payload.is_empty() && room {
                state.retained_bytes += cost(&message);
                state.retained.insert(message.topic.clone(), message.clone());
            }
        }
        for session in state.sessions.values() {
            if let Some(qos) = session.qos_for(&message.topic) {
                session.outbox.push(Item::Publish {
                    message: message.clone(),
                    qos: qos.min(message.qos),
                    retain: false,
                });
            }
        }
    }

    /// 클라이언트가 DISCONNECT 로 끝냈으면 `true`
    async fn receive<R: tokio::io::AsyncRead + Unpin>(
        &self,
        reader: &mut R,
        limit: usize,
        connect: &Connect,
        id: u64,
        outbox: &Outbox,
        peer: &Peer,
    ) -> Result<bool> {
        // 3.1.2.10: keep alive 의 1.5배 동안 조용하면 끊는다
        let silence = match connect.keep_alive {
            0 => Duration::MAX,
            seconds => Duration::from_millis(u64::from(seconds) * 1500),
        };
        loop {
            let packet = match timeout(silence, codec::read(reader, limit)).await? {
                Ok(packet) => packet,
                Err(error) => return self.broken(peer, error).map(|()| false),
            };
            match packet.kind() {
                codec::DISCONNECT => return Ok(true),
                codec::PINGREQ => outbox.push(Item::Raw(vec![codec::PINGRESP << 4, 0])),
                codec::PUBACK => outbox.acknowledged(packet.id().unwrap_or(0)),
                _ => {
                    if self.handle(&packet, id, outbox, peer).is_none() {
                        self.log(
                            peer,
                            // 두 번째 CONNECT 에는 비밀번호가 들어 있을 수 있다
                            if packet.kind() == codec::CONNECT { &[] } else { &packet.bytes },
                            None,
                            "unreadable or unsupported packet".into(),
                            Some("malformed"),
                        );
                        return Err(malformed("unreadable or unsupported packet"));
                    }
                }
            }
        }
    }

    fn handle(&self, packet: &Packet, id: u64, outbox: &Outbox, peer: &Peer) -> Option<()> {
        match packet.kind() {
            codec::PUBLISH => {
                let (message, number) = codec::parse_publish(packet).filter(|(message, _)| message.qos < 2)?;
                let reply = (message.qos == 1).then(|| codec::ack(codec::PUBACK, number));
                self.log(peer, &packet.bytes, reply.as_deref(), format!("PUBLISH {}", message.topic), None);
                self.publish(message, peer);
                if let Some(reply) = reply {
                    outbox.push(Item::Raw(reply));
                }
            }
            codec::SUBSCRIBE => {
                let (number, filters) = codec::parse_subscribe(packet)?;
                let mut state = self.state();
                let State { sessions, retained, .. } = &mut *state;
                let session = sessions.get_mut(&id)?;
                let mut codes = number.to_be_bytes().to_vec();
                let mut accepted = Vec::new();
                for (filter, qos) in &filters {
                    let qos = (*qos).min(1);
                    let added = session.add(filter, qos);
                    codes.push(if added { qos } else { 0x80 });
                    if added {
                        accepted.push((filter, qos));
                    }
                }
                let reply = codec::packet(codec::SUBACK << 4, &codes);
                outbox.push(Item::Raw(reply.clone()));
                for (filter, qos) in accepted {
                    let send = |message: &Arc<Message>| {
                        outbox.push(Item::Publish {
                            message: message.clone(),
                            qos: qos.min(message.qos),
                            retain: true,
                        })
                    };
                    if filter.contains(['+', '#']) {
                        retained.values().filter(|one| codec::matches(filter, &one.topic)).for_each(send);
                    } else {
                        retained.get(filter).into_iter().for_each(send);
                    }
                }
                drop(state);
                let names: Vec<&str> = filters.iter().take(5).map(|(filter, _)| filter.as_str()).collect();
                self.log(peer, &packet.bytes, Some(&reply), format!("SUBSCRIBE {}", names.join(" ")), None);
            }
            codec::UNSUBSCRIBE => {
                let (number, filters) = codec::parse_unsubscribe(packet)?;
                if let Some(session) = self.state().sessions.get_mut(&id) {
                    filters.iter().for_each(|filter| session.remove(filter));
                }
                let reply = codec::ack(codec::UNSUBACK, number);
                self.log(peer, &packet.bytes, Some(&reply), "UNSUBSCRIBE".into(), None);
                outbox.push(Item::Raw(reply));
            }
            _ => return None,
        }
        Some(())
    }
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, outbox: &Outbox) -> Result<()> {
    while let Some(bytes) = outbox.next().await {
        timeout(WRITE_WITHIN, async {
            writer.write_all(&bytes).await?;
            writer.flush().await
        })
        .await??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(size: usize, qos: u8) -> Item {
        Item::Publish {
            message: Arc::new(Message {
                topic: "t".into(),
                payload: vec![0; size],
                qos,
                retain: false,
            }),
            qos,
            retain: false,
        }
    }

    #[tokio::test]
    async fn a_full_queue_drops_qos_0_and_closes_on_qos_1() {
        let outbox = Outbox::default();
        for _ in 0..1000 {
            outbox.push(item(60_000, 0));
        }
        let queued = outbox.lock().bytes;
        assert!((MAX_QUEUED - 61_000..=MAX_QUEUED).contains(&queued), "{queued}");
        outbox.push(item(60_000, 1));
        assert!(outbox.lock().closed && outbox.lock().items.is_empty());
        assert_eq!(outbox.next().await, None);
    }

    #[tokio::test]
    async fn unacknowledged_messages_hold_back_the_next_ones() {
        let outbox = Outbox::default();
        for _ in 0..MAX_INFLIGHT + 5 {
            outbox.push(item(1, 1));
        }
        let first = outbox.next().await.unwrap();
        assert_eq!(first.len(), MAX_INFLIGHT * 8);
        assert_eq!(first[..8], [0x32, 6, 0, 1, b't', 0, 1, 0]);
        assert!(timeout(Duration::from_millis(20), outbox.next()).await.is_err());
        outbox.acknowledged(7);
        assert_eq!(outbox.next().await.unwrap()[5..7], [3, 0xe9], "id 1001 follows 1000");
    }
}
