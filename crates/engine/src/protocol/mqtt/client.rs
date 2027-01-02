//! 기기 쪽 MQTT 클라이언트. 내장 브로커에는 프로세스 안에서, 바깥 브로커에는 TCP 로 붙는다. 하는 일은 같다.

use std::collections::HashSet;
use std::io::{Error, Result};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use super::broker::{Broker, Peer};
use super::codec::{self, Connect, Message, Packet, malformed};
use crate::fault::Act;
use crate::protocol::transport::{self, Stream};
use crate::protocol::{Context, Endpoint, Record, Running};

const KEEP_ALIVE: u16 = 30;
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(1);
/// SUBSCRIBE 하나에 넣는 필터의 바이트
const SUBSCRIBE_BYTES: usize = 16 * 1024;

/// 접속 위에서 기기가 하는 일. `mqtt` 와 `sparkplug` 가 하나씩 구현한다.
pub trait App: Send + 'static {
    /// 접속할 때마다 새로 묻는다. `keep_alive` 는 채우지 않아도 된다.
    fn connect(&mut self) -> Connect;
    /// 지금 맵에 필요한 구독. 늘어난 것만 다시 구독한다.
    fn filters(&mut self) -> Vec<String>;
    fn period(&self) -> Duration;
    /// 구독을 마친 직후에 보낼 것
    fn online(&mut self) -> Vec<Message>;
    fn tick(&mut self) -> Vec<Message>;
    /// 받은 메시지를 처리하고, 바로 보낼 것과 로그에 남길 한 줄을 돌려준다.
    fn receive(&mut self, message: &Message) -> (Vec<Message>, String);
}

/// `intervalMs` 설정
pub fn period(ctx: &Context) -> Duration {
    let millis = ctx.only(|device, _| device.number("intervalMs")).flatten();
    Duration::from_millis(millis.unwrap_or(1000.0).clamp(20.0, 3_600_000.0) as u64)
}

pub async fn launch(ctx: Context, app: impl App) -> std::result::Result<Running, String> {
    match ctx.endpoint().clone() {
        Endpoint::Tcp(address) => {
            let broker = Broker::new(ctx.clone());
            let device = Running::new(tokio::spawn(embedded(ctx, broker.clone(), app)));
            transport::listen(address, move |stream, peer| {
                // 서버가 멈추면 이 클로저와 함께 기기 태스크도 끝난다
                let _ = &device;
                broker.clone().serve(stream, Peer::Remote(peer.to_string()))
            })
            .await
        }
        Endpoint::Client(target) => Ok(Running::new(tokio::spawn(outgoing(ctx, target, app)))),
        other => Err(format!("MQTT cannot run on {other}")),
    }
}

async fn embedded(ctx: Context, broker: std::sync::Arc<Broker>, mut app: impl App) {
    let name = ctx.endpoint().to_string();
    loop {
        let (near, far) = tokio::io::duplex(64 * 1024);
        tokio::select! {
            _ = broker.clone().serve(far, Peer::Device) => {}
            _ = session(near, &ctx, &name, &mut app) => {}
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn outgoing(ctx: Context, target: String, mut app: impl App) {
    let mut told = String::new();
    loop {
        let started = Instant::now();
        let ended = match timeout(ANSWER_WITHIN, TcpStream::connect(&target)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                session(stream, &ctx, &target, &mut app).await
            }
            Ok(Err(error)) => Err(error),
            Err(late) => Err(late.into()),
        };
        // 브로커가 없는 동안 같은 줄로 로그를 채우지 않는다
        if let Err(error) = ended {
            let text = format!("no connection to {target}: {error}");
            if text != told || started.elapsed() > ANSWER_WITHIN * 2 {
                note(&ctx, &target, &[], None, text.clone());
                told = text;
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

fn note(ctx: &Context, peer: &str, request: &[u8], response: Option<&[u8]>, summary: String) {
    ctx.log(Record {
        peer: peer.into(),
        device: ctx.only(|device, _| device.id.clone()),
        request,
        response,
        summary,
        ..Record::default()
    });
}

/// 접속 하나를 끝까지 돌린다. 오류로만 끝난다.
async fn session<S: Stream>(stream: S, ctx: &Context, peer: &str, app: &mut impl App) -> Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hello = Connect {
        keep_alive: KEEP_ALIVE,
        ..app.connect()
    };
    let (bytes, public) = codec::connect(&hello);
    writer.write_all(&bytes).await?;
    let answer = timeout(ANSWER_WITHIN, codec::read(&mut reader, codec::MAX_PACKET)).await??;
    let shown = bytes.get(..public).unwrap_or_default();
    note(ctx, peer, shown, Some(&answer.bytes), format!("CONNECT {}", hello.client));
    match (answer.kind(), answer.body()) {
        (codec::CONNACK, [_, 0]) => {}
        (codec::CONNACK, [_, code]) => return Err(Error::other(format!("the broker refused the connection with code {code}"))),
        _ => return Err(malformed("the broker did not answer the CONNECT packet")),
    }
    let (inbox, packets) = mpsc::channel(64);
    let mut link = Link {
        writer,
        ctx,
        peer,
        last_id: 0,
        waiting: HashSet::new(),
        asked: Instant::now(),
        subscribed: HashSet::new(),
        missed: false,
    };
    // 읽기는 중간에 끊으면 안 되므로 따로 끝까지 돌리고 완성된 패킷만 넘긴다
    tokio::select! {
        ended = pump(&mut reader, inbox) => ended,
        ended = link.drive(packets, app) => ended,
    }
}

async fn pump<R: AsyncRead + Unpin>(reader: &mut R, inbox: mpsc::Sender<Packet>) -> Result<()> {
    loop {
        let packet = codec::read(reader, codec::MAX_PACKET).await?;
        if inbox.send(packet).await.is_err() {
            return Ok(());
        }
    }
}

struct Link<'a, W> {
    writer: W,
    ctx: &'a Context,
    peer: &'a str,
    last_id: u16,
    /// 확인을 기다리는 QoS 1 발행
    waiting: HashSet<u16>,
    asked: Instant,
    subscribed: HashSet<String>,
    /// 장애로 보내지 못한 것이 있다. 풀리면 처음 접속한 때처럼 모두 다시 알린다
    missed: bool,
}

impl<W: AsyncWrite + Unpin> Link<'_, W> {
    async fn drive(&mut self, mut packets: mpsc::Receiver<Packet>, app: &mut impl App) -> Result<()> {
        self.subscribe(app).await?;
        let first = app.online();
        self.tell(first).await?;
        let period = app.period();
        let mut ticks = interval_at(Instant::now() + period, period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let rest = Duration::from_secs(u64::from(KEEP_ALIVE) / 2);
        let mut pings = interval_at(Instant::now() + rest, rest);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                packet = packets.recv() => {
                    let Some(packet) = packet else { return Ok(()) };
                    heard = Instant::now();
                    self.receive(packet, app).await?;
                }
                _ = pings.tick() => {
                    if heard.elapsed() > rest * 3 {
                        return Err(Error::other("the broker stopped answering"));
                    }
                    self.write(&[codec::PINGREQ << 4, 0]).await?;
                }
                _ = ticks.tick() => {
                    // 앞의 발행이 확인되지 않았으면 쌓지 않고 이번 주기를 건너뛴다
                    if !self.waiting.is_empty() {
                        if self.asked.elapsed() > rest * 2 {
                            return Err(Error::other("the broker does not acknowledge messages"));
                        }
                        continue;
                    }
                    self.subscribe(app).await?;
                    // 번호를 매긴 뒤에 버리면 순번이 비므로 만들기 전에 정한다
                    let act = self.ctx.holds_back();
                    if act.mutes() {
                        self.hush("PUBLISH".into(), act);
                        continue;
                    }
                    let messages = if std::mem::take(&mut self.missed) { app.online() } else { app.tick() };
                    self.publish(messages).await?;
                }
            }
        }
    }

    async fn receive(&mut self, packet: Packet, app: &mut impl App) -> Result<()> {
        match packet.kind() {
            codec::PUBLISH => {
                let (message, id) = codec::parse_publish(&packet)
                    .filter(|(message, _)| message.qos < 2)
                    .ok_or_else(|| malformed("unreadable PUBLISH from the broker"))?;
                let reply = (message.qos == 1).then(|| codec::ack(codec::PUBACK, id));
                let (answers, summary) = app.receive(&message);
                note(self.ctx, self.peer, &packet.bytes, reply.as_deref(), summary);
                if let Some(reply) = reply {
                    self.write(&reply).await?;
                }
                self.tell(answers).await?;
            }
            codec::PUBACK => {
                self.waiting.remove(&packet.id().unwrap_or(0));
            }
            _ => {}
        }
        Ok(())
    }

    async fn subscribe(&mut self, app: &mut impl App) -> Result<()> {
        let mut batch = Vec::new();
        let mut bytes = 0;
        for filter in app.filters() {
            if self.subscribed.insert(filter.clone()) {
                bytes += filter.len() + 3;
                batch.push(filter);
            }
            if bytes >= SUBSCRIBE_BYTES {
                self.ask(&batch).await?;
                (batch, bytes) = (Vec::new(), 0);
            }
        }
        if batch.is_empty() { Ok(()) } else { self.ask(&batch).await }
    }

    async fn ask(&mut self, filters: &[String]) -> Result<()> {
        let id = self.next_id();
        let bytes = codec::subscribe(id, filters, 1);
        note(self.ctx, self.peer, &bytes, None, format!("SUBSCRIBE to {} topics", filters.len()));
        self.write(&bytes).await
    }

    /// 알림이 이어지는 중에 보내는 것. 장애면 통째로 버린다
    async fn tell(&mut self, messages: Vec<Message>) -> Result<()> {
        let act = self.ctx.holds_back();
        if !act.mutes() {
            return self.publish(messages).await;
        }
        for message in messages {
            self.missed = true;
            self.hush(format!("PUBLISH {}", message.topic), act);
        }
        Ok(())
    }

    fn hush(&self, summary: String, act: Act) {
        self.ctx.log(Record {
            peer: self.peer.into(),
            device: self.ctx.only(|device, _| device.id.clone()),
            summary,
            unasked: true,
            act,
            ..Record::default()
        });
    }

    async fn publish(&mut self, messages: Vec<Message>) -> Result<()> {
        for message in messages {
            let id = if message.qos == 0 { 0 } else { self.next_id() };
            if id != 0 {
                self.waiting.insert(id);
                self.asked = Instant::now();
            }
            let bytes = codec::publish(&message, message.qos, message.retain, id);
            note(self.ctx, self.peer, &bytes, None, format!("PUBLISH {}", message.topic));
            self.write(&bytes).await?;
        }
        Ok(())
    }

    fn next_id(&mut self) -> u16 {
        self.last_id = self.last_id.checked_add(1).unwrap_or(1);
        self.last_id
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        timeout(ANSWER_WITHIN * 3, async {
            self.writer.write_all(bytes).await?;
            self.writer.flush().await
        })
        .await?
    }
}
