//! 브로커에 접속해 항목의 토픽을 하나씩 읽고 `<토픽>/set` 으로 쓰는 클라이언트. 소켓은 `crate::client` 가 맡는다.

use fieldmock_core::{Point, Value};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::codec::{self, CONNACK, Connect, MAX_PACKET, Message, PUBACK, PUBLISH, SUBACK, UNSUBACK, UNSUBSCRIBE};
use super::{SET, payload};
use crate::client::{Failure, io, mismatch};
use crate::workspace::DeviceConfig;

/// 기기와 같은 이름으로 접속하면 브로커가 기기를 끊으므로 클라이언트마다 다른 이름을 쓴다
pub fn login(device: &DeviceConfig) -> Connect {
    let username = device.text("username").map(String::from);
    Connect {
        client: format!("fieldmock-reader-{:08x}", rand::random::<u32>()),
        clean: true,
        password: device
            .text("password")
            .filter(|_| username.is_some())
            .map(|text| text.as_bytes().to_vec()),
        username,
        ..Connect::default()
    }
}

pub fn is_plain(device: &DeviceConfig) -> bool {
    device.text("payload") == Some("plain")
}

pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), login: &Connect) -> Result<(), Failure> {
    stream.write_all(&codec::connect(login).0).await.map_err(io)?;
    let answer = codec::read(stream, MAX_PACKET).await.map_err(io)?;
    match (answer.kind(), answer.body()) {
        (CONNACK, [_, 0]) => Ok(()),
        (CONNACK, [_, code]) => Err(Failure::Exception((*code).into())),
        _ => Err(mismatch()),
    }
}

/// `<토픽>/set` 이면 `data` 를 쓰고, 아니면 그 토픽의 값을 읽는다.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    id: u16,
    topic: &str,
    data: &[u8],
    sent: &mut Vec<u8>,
    received: &mut Vec<u8>,
) -> Result<Vec<u8>, Failure> {
    // 3.1.1 에서 패킷 번호는 0 일 수 없다
    let id = id.max(1);
    if topic.ends_with(SET) {
        let message = Message {
            topic: topic.into(),
            payload: data.to_vec(),
            qos: 1,
            retain: false,
        };
        *sent = codec::publish(&message, 1, false, id);
        stream.write_all(sent).await.map_err(io)?;
        loop {
            let packet = codec::read(stream, MAX_PACKET).await.map_err(io)?;
            if packet.kind() == PUBACK && packet.id() == Some(id) {
                *received = packet.bytes;
                return Ok(Vec::new());
            }
        }
    }
    *sent = codec::subscribe(id, &[topic.into()], 0);
    stream.write_all(sent).await.map_err(io)?;
    // 보존된 값이 바로 오고, 없으면 다음 발행을 기다린다
    let payload = loop {
        let packet = codec::read(stream, MAX_PACKET).await.map_err(io)?;
        match packet.kind() {
            SUBACK if packet.body().get(2) == Some(&0x80) => {
                *received = packet.bytes;
                return Err(Failure::Exception(0x80));
            }
            PUBLISH => {
                if let Some((message, _)) = codec::parse_publish(&packet)
                    && message.topic == topic
                {
                    *received = packet.bytes;
                    break message.payload;
                }
            }
            _ => {}
        }
    };
    unsubscribe(stream, id, &[topic.into()]).await?;
    Ok(payload)
}

/// 구독을 두면 다음 명령까지 값이 쌓인다
pub async fn unsubscribe(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), id: u16, topics: &[String]) -> Result<(), Failure> {
    let mut body = id.to_be_bytes().to_vec();
    for topic in topics {
        body.extend((topic.len() as u16).to_be_bytes());
        body.extend(topic.as_bytes());
    }
    stream.write_all(&codec::packet(UNSUBSCRIBE << 4 | 2, &body)).await.map_err(io)?;
    while codec::read(stream, MAX_PACKET).await.map_err(io)?.kind() != UNSUBACK {}
    Ok(())
}

pub fn value(data: &[u8], plain: bool) -> Result<Value, Failure> {
    payload::decode(data, plain).map_err(|_| Failure::WrongType)
}

pub fn topic(point: &Point) -> String {
    point.at.trim().into()
}

pub fn set_topic(point: &Point) -> String {
    format!("{}{SET}", point.at.trim())
}

pub fn encode(value: &Value, plain: bool) -> Vec<u8> {
    if plain {
        value.to_string().into_bytes()
    } else {
        json!({"value": payload::number(value)}).to_string().into_bytes()
    }
}
