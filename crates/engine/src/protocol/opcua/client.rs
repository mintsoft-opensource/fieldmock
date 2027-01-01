//! OPC UA 클라이언트. 보안 정책 None 과 익명 사용자로만 접속한다. 소켓은 `crate::client` 가 맡는다.
//!
//! 라이브러리의 클라이언트는 오간 바이트를 보여 주지 않으므로 메시지는 여기서 만들고 부호화만 빌린다.

use std::io::Cursor;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use fieldmock_core::{DataType, Value};
use opcua::types::{
    ActivateSessionRequest, AnonymousIdentityToken, ApplicationDescription, ApplicationType, AttributeId, BinaryDecodable, BinaryEncodable,
    ByteString, CloseSessionRequest, ContextOwned, CreateSessionRequest, CreateSessionResponse, DataValue, ExtensionObject,
    MessageSecurityMode, NodeId, ObjectId, OpenSecureChannelRequest, OpenSecureChannelResponse, ReadRequest, ReadResponse, ReadValueId,
    RequestHeader, ResponseHeader, SecurityTokenRequestType, StatusCode, TimestampsToReturn, UserTokenType, WriteRequest, WriteResponse,
    WriteValue,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::Identifier;
use super::nodes::{plain, to_variant};
use super::relay::{MAX_MESSAGE, u32_at};
use crate::client::{Failure, io, mismatch};

const POLICY_NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
const BUFFER: u32 = 65536;
/// 앱이 그냥 꺼져도 서버에 세션이 오래 남지 않게 짧게 둔다. 그사이 쉬면 다시 접속한다
const SESSION: f64 = 60_000.0;

pub struct Session {
    channel: u32,
    token: u32,
    sequence: u32,
    /// 인증 토큰. 서버가 세션을 만들며 준다
    secret: NodeId,
    /// 채널을 쓸 수 있는 시간. 처음에는 서버에 청하는 값이다
    life: Duration,
    issued: Instant,
}

impl Session {
    pub fn new(life: Duration) -> Self {
        Session {
            channel: 0,
            token: 0,
            sequence: 0,
            secret: NodeId::null(),
            life,
            issued: Instant::now(),
        }
    }

    /// 채널의 수명이 3/4 지났는가. 넘기면 서버가 연결을 끊는다
    pub fn is_stale(&self) -> bool {
        self.issued.elapsed() > self.life * 3 / 4
    }

    fn header(&self) -> RequestHeader {
        RequestHeader::new(&self.secret, &opcua::types::DateTime::now(), self.sequence + 1)
    }

    /// 보낼 메시지 하나. 요청 번호는 순번과 같다.
    fn message(&mut self, kind: &[u8; 3], id: ObjectId, request: &impl BinaryEncodable) -> Vec<u8> {
        self.sequence += 1;
        let types = ContextOwned::default();
        let security = if kind == b"OPN" {
            // 정책의 이름 다음은 인증서와 지문이고 둘 다 없다
            [&(POLICY_NONE.len() as i32).to_le_bytes()[..], POLICY_NONE.as_bytes(), &[0xff; 8]].concat()
        } else {
            self.token.to_le_bytes().to_vec()
        };
        let body = [
            &self.channel.to_le_bytes()[..],
            &security,
            &self.sequence.to_le_bytes(),
            &self.sequence.to_le_bytes(),
            &NodeId::from(id).encode_to_vec(&types.context()),
            &request.encode_to_vec(&types.context()),
        ]
        .concat();
        [&kind[..], b"F", &(body.len() as u32 + 8).to_le_bytes(), &body].concat()
    }

    pub fn channel(&mut self) -> Vec<u8> {
        let request = OpenSecureChannelRequest {
            request_header: RequestHeader::new(&NodeId::null(), &opcua::types::DateTime::now(), self.sequence + 1),
            client_protocol_version: 0,
            request_type: if self.channel == 0 {
                SecurityTokenRequestType::Issue
            } else {
                SecurityTokenRequestType::Renew
            },
            security_mode: MessageSecurityMode::None,
            client_nonce: ByteString::null(),
            requested_lifetime: self.life.as_millis() as u32,
        };
        self.message(b"OPN", ObjectId::OpenSecureChannelRequest_Encoding_DefaultBinary, &request)
    }

    pub fn opened(&mut self, body: &[u8]) -> Result<(), Failure> {
        let reply: OpenSecureChannelResponse = decode(body)?;
        self.channel = reply.security_token.channel_id;
        self.token = reply.security_token.token_id;
        self.life = Duration::from_millis(reply.security_token.revised_lifetime.into());
        self.issued = Instant::now();
        Ok(())
    }

    pub fn read(&mut self, node: &NodeId) -> Vec<u8> {
        let request = ReadRequest {
            request_header: self.header(),
            max_age: 0.0,
            timestamps_to_return: TimestampsToReturn::Neither,
            nodes_to_read: Some(vec![ReadValueId {
                node_id: node.clone(),
                attribute_id: AttributeId::Value as u32,
                ..Default::default()
            }]),
        };
        self.message(b"MSG", ObjectId::ReadRequest_Encoding_DefaultBinary, &request)
    }

    pub fn write(&mut self, node: &NodeId, kind: DataType, value: &Value) -> Vec<u8> {
        let request = WriteRequest {
            request_header: self.header(),
            nodes_to_write: Some(vec![WriteValue {
                node_id: node.clone(),
                attribute_id: AttributeId::Value as u32,
                // 시각까지 쓰는 것을 거절하는 서버가 많아 값만 보낸다
                value: DataValue {
                    value: Some(to_variant(kind, value)),
                    ..Default::default()
                },
                ..Default::default()
            }]),
        };
        self.message(b"MSG", ObjectId::WriteRequest_Encoding_DefaultBinary, &request)
    }

    /// 세션을 닫고 답을 받은 다음 채널을 닫는다. 답을 기다리지 않으면 닫지 않는 서버가 있다
    pub async fn close(&mut self, stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<(), Failure> {
        let request = CloseSessionRequest {
            request_header: self.header(),
            delete_subscriptions: true,
        };
        let request = self.message(b"MSG", ObjectId::CloseSessionRequest_Encoding_DefaultBinary, &request);
        stream.write_all(&request).await.map_err(io)?;
        self.answer(stream, &mut Vec::new()).await?;
        let request = opcua::types::CloseSecureChannelRequest {
            request_header: self.header(),
        };
        let request = self.message(b"CLO", ObjectId::CloseSecureChannelRequest_Encoding_DefaultBinary, &request);
        stream.write_all(&request).await.map_err(io)
    }

    /// 방금 보낸 요청의 응답 본문을 받는다. 받은 바이트는 모두 `raw` 에 남는다.
    pub async fn answer(&self, stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
        let mut body = Vec::new();
        loop {
            let chunk = receive(stream).await?;
            raw.extend(&chunk);
            let start = match &chunk[..3] {
                b"MSG" => 16,
                b"OPN" => {
                    let mut at = 12;
                    for _ in 0..3 {
                        let length = u32_at(&chunk, at).ok_or_else(mismatch)? as i32;
                        at += 4 + length.max(0) as usize;
                    }
                    at
                }
                b"ERR" => {
                    let status = StatusCode::from(u32_at(&chunk, 8).unwrap_or_default());
                    return Err(Failure::Io(format!("the server closed the connection: {status}")));
                }
                _ => return Err(mismatch()),
            };
            if u32_at(&chunk, start + 4) != Some(self.sequence) || chunk[3] == b'A' || body.len() > MAX_MESSAGE {
                return Err(mismatch());
            }
            body.extend(chunk.get(start + 8..).ok_or_else(mismatch)?);
            if chunk[3] == b'F' {
                return Ok(body);
            }
        }
    }
}

/// 서버가 보낸 조각 하나
async fn receive(stream: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, Failure> {
    let mut chunk = vec![0u8; 8];
    stream.read_exact(&mut chunk).await.map_err(io)?;
    let size = u32_at(&chunk, 4).unwrap_or_default() as usize;
    if !(8..=BUFFER as usize).contains(&size) {
        return Err(mismatch());
    }
    chunk.resize(size, 0);
    stream.read_exact(&mut chunk[8..]).await.map_err(io)?;
    Ok(chunk)
}

/// 접속하고 채널과 세션을 연다.
pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin), address: SocketAddr, life: Duration) -> Result<Session, Failure> {
    let url = format!("opc.tcp://{address}/");
    let hello: Vec<u8> = [0, BUFFER, BUFFER, 0, 0, url.len() as u32]
        .iter()
        .flat_map(|number| number.to_le_bytes())
        .chain(url.bytes())
        .collect();
    let hello = [&b"HELF"[..], &(hello.len() as u32 + 8).to_le_bytes(), &hello].concat();
    stream.write_all(&hello).await.map_err(io)?;
    match receive(stream).await? {
        reply if reply.starts_with(b"ACK") => {}
        reply if reply.starts_with(b"ERR") => {
            let status = StatusCode::from(u32_at(&reply, 8).unwrap_or_default());
            return Err(Failure::Io(format!("the server closed the connection: {status}")));
        }
        _ => return Err(mismatch()),
    }
    let mut session = Session::new(life);
    let mut raw = Vec::new();
    let request = session.channel();
    stream.write_all(&request).await.map_err(io)?;
    let reply = session.answer(stream, &mut raw).await?;
    session.opened(&reply)?;

    let request = CreateSessionRequest {
        request_header: session.header(),
        client_description: ApplicationDescription {
            application_uri: "urn:fieldmock:client".into(),
            application_name: "FieldMock".into(),
            application_type: ApplicationType::Client,
            ..Default::default()
        },
        endpoint_url: url.into(),
        session_name: "FieldMock".into(),
        client_nonce: ByteString::from(rand::random::<[u8; 32]>().to_vec()),
        requested_session_timeout: SESSION,
        ..Default::default()
    };
    let request = session.message(b"MSG", ObjectId::CreateSessionRequest_Encoding_DefaultBinary, &request);
    stream.write_all(&request).await.map_err(io)?;
    let created: CreateSessionResponse = decode(&session.answer(stream, &mut raw).await?)?;
    session.secret = created.authentication_token;
    let anonymous = created
        .server_endpoints
        .iter()
        .flatten()
        .filter(|endpoint| endpoint.security_mode == MessageSecurityMode::None)
        .flat_map(|endpoint| endpoint.user_identity_tokens.iter().flatten())
        .find(|token| token.token_type == UserTokenType::Anonymous)
        .ok_or_else(|| Failure::Io("the server does not accept anonymous users without encryption".into()))?;

    let request = ActivateSessionRequest {
        request_header: session.header(),
        user_identity_token: ExtensionObject::from_message(AnonymousIdentityToken {
            policy_id: anonymous.policy_id.clone(),
        }),
        ..Default::default()
    };
    let request = session.message(b"MSG", ObjectId::ActivateSessionRequest_Encoding_DefaultBinary, &request);
    stream.write_all(&request).await.map_err(io)?;
    let _: opcua::types::ActivateSessionResponse = decode(&session.answer(stream, &mut raw).await?)?;
    Ok(session)
}

/// 응답 본문. 서비스가 실패했으면 머리에 있는 상태가 오류가 된다.
fn decode<T: BinaryDecodable>(body: &[u8]) -> Result<T, Failure> {
    let types = ContextOwned::default();
    let types = types.context();
    let mut stream = Cursor::new(body);
    let id = NodeId::decode(&mut stream, &types).map_err(|_| mismatch())?;
    let start = stream.position();
    let header = ResponseHeader::decode(&mut stream, &types).map_err(|_| mismatch())?;
    check(header.service_result)?;
    if id.identifier == Identifier::Numeric(ObjectId::ServiceFault_Encoding_DefaultBinary as u32) {
        return Err(mismatch());
    }
    stream.set_position(start);
    T::decode(&mut stream, &types).map_err(|_| mismatch())
}

fn check(status: StatusCode) -> Result<(), Failure> {
    if !status.is_bad() {
        return Ok(());
    }
    Err(match status {
        StatusCode::BadNodeIdUnknown | StatusCode::BadNodeIdInvalid => Failure::Unmapped,
        StatusCode::BadTypeMismatch => Failure::WrongType,
        // 다시 접속하면 풀리는 것
        StatusCode::BadSessionIdInvalid
        | StatusCode::BadSessionClosed
        | StatusCode::BadSessionNotActivated
        | StatusCode::BadSecureChannelIdInvalid
        | StatusCode::BadSecureChannelTokenUnknown => Failure::Io(status.to_string()),
        status => Failure::Exception((status.bits() >> 16) as u16),
    })
}

pub fn value(body: &[u8], kind: DataType) -> Result<Value, Failure> {
    let reply: ReadResponse = decode(body)?;
    let data = reply.results.into_iter().flatten().next().ok_or_else(mismatch)?;
    let status = data.status.unwrap_or(StatusCode::Good);
    check(status)?;
    if status.is_uncertain() {
        return Err(Failure::Status(status.to_string()));
    }
    data.value.and_then(|value| plain(&value, kind)).ok_or(Failure::WrongType)
}

pub fn written(body: &[u8]) -> Result<(), Failure> {
    let reply: WriteResponse = decode(body)?;
    check(reply.results.into_iter().flatten().next().ok_or_else(mismatch)?)
}

pub fn node_id(at: &str) -> Result<NodeId, Failure> {
    super::node_id(at).map_err(Failure::Io)
}
