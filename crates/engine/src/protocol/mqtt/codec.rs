//! MQTT 3.1.1 (OASIS) 의 패킷 읽기와 쓰기

use std::io::{Error, ErrorKind, Result};

use tokio::io::{AsyncRead, AsyncReadExt};

/// 바깥에서 받는 패킷 하나의 최대 크기
pub const MAX_PACKET: usize = 64 * 1024;

pub const CONNECT: u8 = 1;
pub const CONNACK: u8 = 2;
pub const PUBLISH: u8 = 3;
pub const PUBACK: u8 = 4;
pub const SUBSCRIBE: u8 = 8;
pub const SUBACK: u8 = 9;
pub const UNSUBSCRIBE: u8 = 10;
pub const UNSUBACK: u8 = 11;
pub const PINGREQ: u8 = 12;
pub const PINGRESP: u8 = 13;
pub const DISCONNECT: u8 = 14;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
    pub qos: u8,
    pub retain: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Connect {
    pub client: String,
    pub clean: bool,
    pub keep_alive: u16,
    pub will: Option<Message>,
    pub username: Option<String>,
    pub password: Option<Vec<u8>>,
}

/// 받은 패킷 하나. `bytes` 는 고정 헤더부터 전부다.
#[derive(Debug, PartialEq)]
pub struct Packet {
    pub bytes: Vec<u8>,
    start: usize,
}

impl Packet {
    pub fn kind(&self) -> u8 {
        self.bytes.first().map_or(0, |head| head >> 4)
    }

    pub fn flags(&self) -> u8 {
        self.bytes.first().map_or(0, |head| head & 0x0f)
    }

    pub fn body(&self) -> &[u8] {
        self.bytes.get(self.start..).unwrap_or_default()
    }

    /// PUBACK, UNSUBACK 처럼 패킷 번호로 시작하는 본문의 번호
    pub fn id(&self) -> Option<u16> {
        Fields(self.body()).u16()
    }
}

pub fn malformed(reason: &str) -> Error {
    Error::new(ErrorKind::InvalidData, reason)
}

pub async fn read<R: AsyncRead + Unpin>(reader: &mut R, limit: usize) -> Result<Packet> {
    let mut bytes = vec![reader.read_u8().await?];
    let mut length = 0usize;
    for shift in [0, 7, 14, 21] {
        let byte = reader.read_u8().await?;
        bytes.push(byte);
        length |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            if length > limit {
                return Err(malformed("the packet is too large"));
            }
            let start = bytes.len();
            // 적힌 길이를 믿고 미리 잡지 않는다
            reader.take(length as u64).read_to_end(&mut bytes).await?;
            if bytes.len() < start + length {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            return Ok(Packet { bytes, start });
        }
    }
    Err(malformed("the remaining length is longer than four bytes"))
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let length = self.u16()?;
        self.take(length.into())
    }

    /// 1.5.3: UTF-8 이어야 하고 U+0000 은 쓸 수 없다
    fn text(&mut self) -> Option<String> {
        let text = std::str::from_utf8(self.bytes()?).ok()?;
        (!text.contains('\0')).then(|| text.into())
    }
}

#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// 3.2.2.3 의 응답 코드로 거절한다
    Code(u8),
    Malformed,
}

/// CONNECT 의 프로토콜 이름과 버전까지. 그 뒤에는 비밀번호가 있을 수 있다.
pub fn greeting(packet: &Packet) -> &[u8] {
    let mut fields = Fields(packet.body());
    let _ = (fields.bytes(), fields.u8());
    packet.bytes.get(..packet.bytes.len() - fields.0.len()).unwrap_or_default()
}

/// 접속 요청과, 로그에 남겨도 되는 길이(사용자 이름과 비밀번호 앞까지)
pub fn parse_connect(packet: &Packet) -> std::result::Result<(Connect, usize), Refusal> {
    let mut fields = Fields(packet.body());
    let name = fields.bytes().ok_or(Refusal::Malformed)?;
    let level = fields.u8().ok_or(Refusal::Malformed)?;
    if packet.kind() != CONNECT || packet.flags() != 0 || !matches!(name, b"MQTT" | b"MQIsdp") {
        return Err(Refusal::Malformed);
    }
    if name != b"MQTT" || level != 4 {
        return Err(Refusal::Code(1));
    }
    let connect = (|| {
        let flags = fields.u8()?;
        let has = |bit: u8| flags & bit != 0;
        let will_qos = flags >> 3 & 3;
        // 3.1.2.3 예약 비트, 3.1.2.6–7 유언이 없을 때의 값, 3.1.2.9 이름 없는 비밀번호
        if has(1) || will_qos == 3 || (!has(4) && (will_qos != 0 || has(0x20))) || (has(0x40) && !has(0x80)) {
            return None;
        }
        let keep_alive = fields.u16()?;
        let client = fields.text()?;
        let will = if has(4) {
            let topic = fields.text().filter(|topic| is_topic(topic))?;
            Some(Message {
                topic,
                payload: fields.bytes()?.to_vec(),
                qos: will_qos,
                retain: has(0x20),
            })
        } else {
            None
        };
        let public = packet.bytes.len() - fields.0.len();
        let username = if has(0x80) { Some(fields.text()?) } else { None };
        let password = if has(0x40) { Some(fields.bytes()?.to_vec()) } else { None };
        fields.0.is_empty().then_some((
            Connect {
                client,
                clean: has(2),
                keep_alive,
                will,
                username,
                password,
            },
            public,
        ))
    })();
    connect.ok_or(Refusal::Malformed)
}

/// 발행 메시지와 패킷 번호(QoS 0 이면 0)
pub fn parse_publish(packet: &Packet) -> Option<(Message, u16)> {
    let (flags, mut fields) = (packet.flags(), Fields(packet.body()));
    let qos = flags >> 1 & 3;
    let topic = fields.text().filter(|topic| is_topic(topic))?;
    let id = if qos == 0 { 0 } else { fields.u16().filter(|id| *id != 0)? };
    let message = Message {
        topic,
        payload: fields.0.to_vec(),
        qos,
        retain: flags & 1 != 0,
    };
    (qos < 3).then_some((message, id))
}

pub fn parse_subscribe(packet: &Packet) -> Option<(u16, Vec<(String, u8)>)> {
    let mut fields = Fields(packet.body());
    let id = fields.u16().filter(|id| *id != 0 && packet.flags() == 2)?;
    let mut filters = Vec::new();
    while !fields.0.is_empty() {
        filters.push((fields.text()?, fields.u8().filter(|qos| *qos < 3)?));
    }
    (!filters.is_empty()).then_some((id, filters))
}

pub fn parse_unsubscribe(packet: &Packet) -> Option<(u16, Vec<String>)> {
    let mut fields = Fields(packet.body());
    let id = fields.u16().filter(|id| *id != 0 && packet.flags() == 2)?;
    let mut filters = Vec::new();
    while !fields.0.is_empty() {
        filters.push(fields.text()?);
    }
    (!filters.is_empty()).then_some((id, filters))
}

pub fn packet(head: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![head];
    let mut length = body.len();
    loop {
        let byte = (length & 0x7f) as u8;
        length >>= 7;
        out.push(if length > 0 { byte | 0x80 } else { byte });
        if length == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    let length = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend(bytes.iter().take(length.into()));
}

/// 접속 요청과, 로그에 남겨도 되는 길이
pub fn connect(connect: &Connect) -> (Vec<u8>, usize) {
    let mut body = Vec::new();
    put(&mut body, b"MQTT");
    let will = connect
        .will
        .as_ref()
        .map_or(0, |will| 4 | will.qos << 3 | u8::from(will.retain) << 5);
    let login = u8::from(connect.username.is_some()) << 7 | u8::from(connect.password.is_some()) << 6;
    body.extend([4, u8::from(connect.clean) << 1 | will | login]);
    body.extend(connect.keep_alive.to_be_bytes());
    put(&mut body, connect.client.as_bytes());
    if let Some(will) = &connect.will {
        put(&mut body, will.topic.as_bytes());
        put(&mut body, &will.payload);
    }
    let public = body.len();
    if let Some(username) = &connect.username {
        put(&mut body, username.as_bytes());
    }
    if let Some(password) = &connect.password {
        put(&mut body, password);
    }
    let secret = body.len() - public;
    let bytes = packet(CONNECT << 4, &body);
    let public = bytes.len() - secret;
    (bytes, public)
}

pub fn publish(message: &Message, qos: u8, retain: bool, id: u16) -> Vec<u8> {
    let mut body = Vec::with_capacity(message.topic.len() + message.payload.len() + 4);
    put(&mut body, message.topic.as_bytes());
    if qos > 0 {
        body.extend(id.to_be_bytes());
    }
    body.extend_from_slice(&message.payload);
    packet(PUBLISH << 4 | qos << 1 | u8::from(retain), &body)
}

pub fn subscribe(id: u16, filters: &[String], qos: u8) -> Vec<u8> {
    let mut body = id.to_be_bytes().to_vec();
    for filter in filters {
        put(&mut body, filter.as_bytes());
        body.push(qos);
    }
    packet(SUBSCRIBE << 4 | 2, &body)
}

/// 본문이 패킷 번호뿐인 응답
pub fn ack(kind: u8, id: u16) -> Vec<u8> {
    packet(kind << 4, &id.to_be_bytes())
}

pub fn is_topic(topic: &str) -> bool {
    !topic.is_empty() && !topic.contains(['+', '#', '\0'])
}

pub fn is_filter(filter: &str) -> bool {
    let levels = filter.split('/').count();
    !filter.is_empty()
        && filter.split('/').enumerate().all(|(index, level)| match level {
            "+" => true,
            "#" => index + 1 == levels,
            _ => !level.contains(['+', '#']),
        })
}

pub fn matches(filter: &str, topic: &str) -> bool {
    // 4.7.2: `$` 로 시작하는 토픽은 앞의 와일드카드에 걸리지 않는다
    if topic.starts_with('$') && filter.starts_with(['+', '#']) {
        return false;
    }
    let mut topic = topic.split('/');
    for level in filter.split('/') {
        match (level, topic.next()) {
            ("#", _) => return true,
            ("+", Some(_)) => {}
            (level, Some(name)) if level == name => {}
            _ => return false,
        }
    }
    topic.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn one(bytes: &[u8]) -> Result<Packet> {
        read(&mut &bytes[..], MAX_PACKET).await
    }

    /// 3.1.2 의 변수 헤더 예(그림 3.6: 이름·비밀번호·유언 QoS 1·clean, keep alive 10)에 페이로드를 붙인 것
    const CONNECT_BYTES: &[u8] = b"\x10\x1c\x00\x04MQTT\x04\xce\x00\x0a\x00\x01c\x00\x03a/b\x00\x02\x01\x02\x00\x01u\x00\x01p";

    fn connect_fields() -> Connect {
        Connect {
            client: "c".into(),
            clean: true,
            keep_alive: 10,
            will: Some(Message {
                topic: "a/b".into(),
                payload: vec![1, 2],
                qos: 1,
                retain: false,
            }),
            username: Some("u".into()),
            password: Some(b"p".to_vec()),
        }
    }

    #[tokio::test]
    async fn connect_matches_the_specification() {
        let (parsed, public) = parse_connect(&one(CONNECT_BYTES).await.unwrap()).unwrap();
        assert_eq!(parsed, connect_fields());
        assert_eq!(connect(&connect_fields()), (CONNECT_BYTES.to_vec(), public));
        assert!(CONNECT_BYTES[public..] == *b"\x00\x01u\x00\x01p");
    }

    #[tokio::test]
    async fn publish_and_subscribe_match_the_specification() {
        // 3.3.2 의 예: 토픽 a/b, 패킷 번호 10
        let bytes = b"\x32\x09\x00\x03a/b\x00\x0ahi";
        let message = Message {
            topic: "a/b".into(),
            payload: b"hi".to_vec(),
            qos: 1,
            retain: false,
        };
        assert_eq!(parse_publish(&one(bytes).await.unwrap()), Some((message.clone(), 10)));
        assert_eq!(publish(&message, 1, false, 10), bytes);
        assert_eq!(publish(&message, 0, true, 0), b"\x31\x07\x00\x03a/bhi");
        // 3.8.3 의 예: a/b QoS 1, c/d QoS 2
        let bytes = b"\x82\x0e\x00\x0a\x00\x03a/b\x01\x00\x03c/d\x02";
        let parsed = parse_subscribe(&one(bytes).await.unwrap());
        assert_eq!(parsed, Some((10, vec![("a/b".into(), 1), ("c/d".into(), 2)])));
        assert_eq!(
            subscribe(10, &["a/b".into(), "c/d".into()], 1),
            b"\x82\x0e\x00\x0a\x00\x03a/b\x01\x00\x03c/d\x01"
        );
        // 3.10.3 의 예
        let bytes = b"\xa2\x0c\x00\x0a\x00\x03a/b\x00\x03c/d";
        assert_eq!(
            parse_unsubscribe(&one(bytes).await.unwrap()),
            Some((10, vec!["a/b".into(), "c/d".into()]))
        );
        assert_eq!(ack(PUBACK, 10), [0x40, 2, 0, 10]);
    }

    #[test]
    fn the_remaining_length_matches_table_2_4() {
        for (length, encoded) in [
            (0, &[0u8][..]),
            (127, &[0x7f]),
            (128, &[0x80, 1]),
            (16_383, &[0xff, 0x7f]),
            (16_384, &[0x80, 0x80, 1]),
        ] {
            assert_eq!(packet(0xc0, &vec![0; length])[1..=encoded.len()], *encoded, "{length}");
        }
    }

    #[tokio::test]
    async fn damaged_packets_are_refused() {
        for cut in 0..CONNECT_BYTES.len() {
            assert!(one(&CONNECT_BYTES[..cut]).await.is_err(), "{cut}");
            // 길이는 맞지만 내용이 모자란 패킷
            let body = &CONNECT_BYTES[2..cut.max(2)];
            assert!(parse_connect(&one(&packet(0x10, body)).await.unwrap()).is_err(), "{cut}");
        }
        assert!(one(b"\xc0\xff\xff\xff\xff\x01").await.is_err());
        assert!(one(b"\x30\x81\x80\x04").await.is_err(), "65537 bytes");
        let connect = |flags: u8| [&b"\x10\x0d\x00\x04MQTT\x04"[..], &[flags], b"\x00\x0a\x00\x01c"].concat();
        assert!(parse_connect(&one(&connect(2)).await.unwrap()).is_ok());
        for flags in [0x03, 0x0a, 0x22, 0x42, 0x1e] {
            assert_eq!(
                parse_connect(&one(&connect(flags)).await.unwrap()),
                Err(Refusal::Malformed),
                "{flags:x}"
            );
        }
        let five = one(b"\x10\x0e\x00\x04MQTT\x05\x02\x00\x0a\x00\x00\x01c").await.unwrap();
        assert_eq!(parse_connect(&five), Err(Refusal::Code(1)));
        for bad in [
            &b"\x36\x07\x00\x03a/b\x00\x01"[..],
            b"\x32\x07\x00\x03a/b\x00\x00",
            b"\x30\x05\x00\x03a/#",
            b"\x30\x02\x00\x00",
            b"\x30\x03\x00\x01\xff",
        ] {
            assert_eq!(parse_publish(&one(bad).await.unwrap()), None, "{bad:x?}");
        }
        for bad in [
            &b"\x80\x08\x00\x0a\x00\x03a/b\x01"[..],
            b"\x82\x02\x00\x0a",
            b"\x82\x08\x00\x0a\x00\x03a/b\x03",
        ] {
            assert_eq!(parse_subscribe(&one(bad).await.unwrap()), None, "{bad:x?}");
        }
    }

    #[test]
    fn filters_match_as_section_4_7_says() {
        for (filter, topic, expected) in [
            ("sport/tennis/player1/#", "sport/tennis/player1", true),
            ("sport/tennis/player1/#", "sport/tennis/player1/score/wimbledon", true),
            ("sport/tennis/+", "sport/tennis/player1/ranking", false),
            ("sport/+", "sport", false),
            ("sport/+", "sport/", true),
            ("+/+", "/finance", true),
            ("/+", "/finance", true),
            ("+", "/finance", false),
            ("#", "$SYS/monitor", false),
            ("+/monitor/Clients", "$SYS/monitor/Clients", false),
            ("$SYS/#", "$SYS/monitor", true),
            ("a/b", "a/b", true),
            ("a/b", "a/B", false),
        ] {
            assert_eq!(matches(filter, topic), expected, "{filter} {topic}");
        }
        for (filter, expected) in [
            ("#", true),
            ("a/#", true),
            ("a#", false),
            ("a/#/b", false),
            ("a+", false),
            ("+/a/+", true),
            ("", false),
        ] {
            assert_eq!(is_filter(filter), expected, "{filter}");
        }
    }
}
