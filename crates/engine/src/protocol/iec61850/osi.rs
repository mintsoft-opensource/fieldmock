//! MMS 아래의 계층: TPKT(RFC 1006), COTP 클래스 0(ISO 8073), 세션(ISO 8327-1), 표현(ISO 8823-1), ACSE(ISO 8650-1).
//! 협상은 IEC 61850-8-1 의 고정된 조합 하나만 받는다.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::ber::{find, group, int, items, only, read_int, tlv};
use super::mms::{self, Answer};
use super::{MAX_PDU, Station};
use crate::fault::Act;
use crate::protocol::Record;

/// 아래 계층의 머리를 더한 요청 하나의 최대 크기
const MAX_REQUEST: usize = MAX_PDU + 1024;

pub const ACSE: &[u8] = &[0x52, 1, 0, 1];
/// 1.0.9506.2.1 과 판 번호만 다른 1.0.9506.2.3
pub const MMS: [&[u8]; 2] = [&[0x28, 0xca, 0x22, 2, 1], &[0x28, 0xca, 0x22, 2, 3]];
pub const BER: &[u8] = &[0x51, 1];

#[derive(Default)]
struct Link {
    /// 보낼 COTP 조각의 최대 크기. 접속 전에는 0
    fragment: usize,
    /// 합의한 MMS 최대 크기. 연결(ACSE) 전에는 0
    limit: usize,
    acse: i128,
    mms: i128,
}

enum Step {
    Reply(Answer),
    /// 답하고 끊는다
    Last(Answer),
    /// 답 없이 끊는다
    Close(&'static str),
    Malformed,
}

pub async fn serve(mut stream: TcpStream, peer: SocketAddr, station: Arc<Station>) -> std::io::Result<()> {
    let mut link = Link::default();
    let mut wire = Vec::new();
    let mut data = Vec::new();
    loop {
        let start = wire.len();
        let mut head = [0; 4];
        stream.read_exact(&mut head).await?;
        let size = usize::from(u16::from_be_bytes([head[2], head[3]]));
        wire.extend_from_slice(&head);
        let sound = head[0] == 3 && size >= 7;
        if sound {
            wire.resize(start + size, 0);
            stream.read_exact(&mut wire[start + 4..]).await?;
        }
        let packet = wire.get(start + 4..).filter(|_| sound).unwrap_or_default();
        let step = match packet.get(1).map(|code| code & 0xf0) {
            Some(0xe0) if link.fragment == 0 => match connect(packet) {
                Some((answer, fragment)) => {
                    link.fragment = fragment;
                    Step::Reply(Answer {
                        pdu: answer,
                        summary: "Transport connect".into(),
                        exception: None,
                        act: Act::Pass,
                    })
                }
                None => Step::Malformed,
            },
            Some(0xf0) if link.fragment != 0 && packet.first() == Some(&2) => {
                data.extend_from_slice(packet.get(3..).unwrap_or_default());
                match packet.get(2) {
                    _ if data.len() > MAX_REQUEST => Step::Malformed,
                    Some(number) if number & 0x80 == 0 => {
                        // 빈 조각을 끝없이 보내도 모아 두지 않는다
                        wire.truncate(MAX_REQUEST);
                        continue;
                    }
                    _ => match session(&station, &mut link, &std::mem::take(&mut data)).unwrap_or(Step::Malformed) {
                        Step::Reply(answer) => Step::Reply(cut(answer, link.fragment)),
                        Step::Last(answer) => Step::Last(cut(answer, link.fragment)),
                        other => other,
                    },
                }
            }
            Some(0x80) => Step::Close("Transport disconnect"),
            _ => Step::Malformed,
        };
        let request = std::mem::take(&mut wire);
        let record = Record {
            peer: peer.to_string(),
            device: station.ctx.only(|device, _| device.id.clone()),
            request: &request,
            ..Record::default()
        };
        let (answer, last) = match step {
            Step::Reply(answer) => (answer, false),
            Step::Last(answer) => (answer, true),
            Step::Close(summary) => {
                station.ctx.log(Record {
                    unasked: true,
                    summary: summary.into(),
                    ..record
                });
                return Ok(());
            }
            Step::Malformed => {
                station.ctx.log(Record {
                    problem: Some("malformed"),
                    ..record
                });
                return Ok(());
            }
        };
        station.ctx.log(Record {
            unasked: ["Transport connect", "Associate", "Conclude", "Release"].contains(&answer.summary.as_str()),
            response: Some(&answer.pdu),
            summary: answer.summary,
            exception: answer.exception,
            act: answer.act,
            ..record
        });
        answer.act.send(&mut stream, &answer.pdu).await?;
        if last {
            return stream.shutdown().await;
        }
    }
}

pub fn tpkt(packet: &[u8]) -> Vec<u8> {
    let size = (packet.len() + 4) as u16;
    [&[3, 0], &size.to_be_bytes()[..], packet].concat()
}

/// 응답을 COTP 데이터 조각으로 나눈다.
fn cut(answer: Answer, fragment: usize) -> Answer {
    let count = answer.pdu.chunks(fragment).count();
    let one = |(row, piece): (usize, &[u8])| tpkt(&[&[2, 0xf0, if row + 1 == count { 0x80 } else { 0 }], piece].concat());
    Answer {
        pdu: answer.pdu.chunks(fragment).enumerate().flat_map(one).collect(),
        ..answer
    }
}

/// 접속 요청(CR)에 확인(CC)으로 답한다. 돌려주는 크기는 데이터 조각에 담을 수 있는 바이트 수다.
fn connect(packet: &[u8]) -> Option<(Vec<u8>, usize)> {
    let end = usize::from(*packet.first()?) + 1;
    let (source, class) = (packet.get(4..6)?, packet.get(6)?);
    if class & 0xf0 != 0 {
        return None;
    }
    let mut rest = packet.get(7..end)?;
    // 크기를 적지 않으면 128바이트다 (ISO 8073 13.3.4)
    let mut size = 7;
    let mut selectors = Vec::new();
    while let [code, length, after @ ..] = rest {
        let (value, after) = after.split_at_checked(usize::from(*length))?;
        match (code, value) {
            (0xc0, [wanted]) => size = (*wanted).clamp(7, 13),
            (0xc1 | 0xc2, value) if value.len() <= 32 => selectors.extend([&[*code, *length], value].concat()),
            _ => {}
        }
        rest = after;
    }
    let body = [&[0xd0], source, &[0, 1, 0, 0xc0, 1, size], &selectors].concat();
    let answer = tpkt(&[&[body.len() as u8], &body[..]].concat());
    Some((answer, (1 << size) - 3))
}

/// 세션 항목 하나를 떼어 (종류, 내용) 으로. 길이 255 는 뒤에 두 바이트 길이가 온다.
pub fn unit<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let (kind, size, rest) = match input {
        [kind, 0xff, high, low, rest @ ..] => (*kind, usize::from(u16::from_be_bytes([*high, *low])), rest),
        [kind, size, rest @ ..] if *size != 0xff => (*kind, usize::from(*size), rest),
        _ => return None,
    };
    let (content, rest) = rest.split_at_checked(size)?;
    *input = rest;
    Some((kind, content))
}

pub fn put(kind: u8, content: &[u8]) -> Vec<u8> {
    let size = content.len();
    let head = match size {
        0..=254 => vec![kind, size as u8],
        _ => vec![kind, 0xff, (size >> 8) as u8, size as u8],
    };
    [&head, content].concat()
}

fn session(station: &Station, link: &mut Link, data: &[u8]) -> Option<Step> {
    if let Some(user) = data.strip_prefix(&[1, 0, 1, 0]) {
        if link.limit == 0 {
            return None;
        }
        let (context, pdu) = user_data(only(user, 0x61)?)?;
        if context != link.mms {
            return None;
        }
        let mut answer = mms::handle(station, pdu, link.limit);
        answer.pdu = [&[1, 0, 1, 0][..], &wrap(link.mms, &answer.pdu)].concat();
        return Some(Step::Reply(answer));
    }
    let mut rest = data;
    let (kind, content) = unit(&mut rest)?;
    let mut parameters = Vec::new();
    let mut inside = content;
    while !inside.is_empty() {
        parameters.push(unit(&mut inside)?);
    }
    let parameter = |kind| parameters.iter().find(|(found, _)| *found == kind).map(|(_, content)| *content);
    match kind {
        // CONNECT → ACCEPT
        0x0d if link.limit == 0 => {
            let accepted = associate(link, parameter(0xc1)?)?;
            // 프로토콜 선택 없음, 버전 2, 양방향
            let mut body = vec![5, 6, 0x13, 1, 0, 0x16, 1, 2, 0x14, 2, 0, 2];
            if let Some(called) = parameter(0x34).filter(|called| called.len() <= 16) {
                body.extend(put(0x34, called));
            }
            body.extend(put(0xc1, &accepted));
            Some(Step::Reply(Answer {
                pdu: put(0x0e, &body),
                summary: "Associate".into(),
                exception: None,
                act: Act::Pass,
            }))
        }
        // FINISH → DISCONNECT. 응용은 A-RELEASE (62 → 63) 다.
        0x09 if link.limit != 0 => {
            let release = wrap(link.acse, &tlv(0x63, &[0x80, 1, 0]));
            Some(Step::Last(Answer {
                pdu: put(0x0a, &put(0xc1, &release)),
                summary: "Release".into(),
                exception: None,
                act: Act::Pass,
            }))
        }
        0x19 => Some(Step::Close("Abort")),
        _ => None,
    }
}

/// 표현 계층의 `fully-encoded-data` 의 내용에서 (문맥 번호, PDU) 를 꺼낸다.
pub fn user_data(input: &[u8]) -> Option<(i128, &[u8])> {
    let fields = items(only(input, 0x30)?)?;
    Some((read_int(find(&fields, 2)?)?, find(&fields, 0xa0)?))
}

pub fn wrap(context: i128, pdu: &[u8]) -> Vec<u8> {
    tlv(0x61, &group(0x30, &[int(2, context), tlv(0xa0, pdu)]))
}

/// 표현 접속(CP)과 그 안의 AARQ, Initiate 를 읽고 CPA·AARE·Initiate 응답을 만든다.
fn associate(link: &mut Link, request: &[u8]) -> Option<Vec<u8>> {
    let mode = tlv(0xa0, &[0x80, 1, 1]);
    let fields = items(only(request, 0x31)?)?;
    if find(&fields, 0xa0)? != [0x80, 1, 1] {
        return None;
    }
    let normal = items(find(&fields, 0xa2)?)?;
    let (mut acse, mut mms) = (None, None);
    let mut results = Vec::new();
    for (_, context) in items(find(&normal, 0xa4)?)? {
        let parts = items(context)?;
        let id = read_int(find(&parts, 2)?)?;
        let syntax = find(&parts, 6)?;
        let ber = items(find(&parts, 0x30)?)?.iter().any(|(_, name)| *name == BER);
        let known = match syntax {
            ACSE => &mut acse,
            _ if MMS.contains(&syntax) => &mut mms,
            _ => {
                // 제공자가 거절, 모르는 추상 구문
                results.push(tlv(0x30, &[0x80, 1, 2, 0x82, 1, 1]));
                continue;
            }
        };
        if !ber {
            return None;
        }
        known.get_or_insert(id);
        results.push(group(0x30, &[tlv(0x80, &[0]), tlv(0x81, BER)]));
    }
    let (acse, mms) = (acse?, mms?);
    let (context, aarq) = user_data(find(&normal, 0x61)?)?;
    let aarq = items(only(aarq, 0x60).filter(|_| context == acse)?)?;
    let external = items(only(find(&aarq, 0xbe)?, 0x28)?)?;
    let (initiated, limit) = mms::initiate(find(&external, 0xa0)?)?;

    let information = group(0x28, &[tlv(6, BER), int(2, mms), tlv(0xa0, &initiated)]);
    let aare = [
        // 응용 문맥 MMS (1.0.9506.2.3), 수락, 이유 없음
        tlv(0xa1, &tlv(6, MMS[1])),
        tlv(0xa2, &int(2, 0)),
        tlv(0xa3, &tlv(0xa1, &int(2, 0))),
        tlv(0xbe, &information),
    ];
    let mut parameters = Vec::new();
    if let Some(called) = find(&normal, 0x82).filter(|called| called.len() <= 16) {
        parameters.push(tlv(0x83, called));
    }
    parameters.push(group(0xa5, &results));
    parameters.push(wrap(acse, &group(0x61, &aare)));
    link.acse = acse;
    link.mms = mms;
    link.limit = limit;
    Some(group(0x31, &[mode, group(0xa2, &parameters)]))
}
