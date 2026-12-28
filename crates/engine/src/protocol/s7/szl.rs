//! 시스템 상태 목록(SZL) 읽기. 클라이언트가 접속한 뒤 CPU 를 식별하는 데 쓴다. 자세한 구조는 S7-300/400 시스템 함수 설명서의 SZL 장에 있다.

use super::be16;
use crate::workspace::DeviceConfig;

const ORDER_CODE: &str = "6ES7 315-2EH14-0AB0 ";
const FIRMWARE: [u8; 3] = [3, 2, 6];

const UNKNOWN_SZL: u16 = 0xd401;
const NOT_IMPLEMENTED: u16 = 0x8104;

/// 요약, 응답 파라미터, 응답 데이터, 오류
type Reply = (String, Vec<u8>, Vec<u8>, Option<u8>);

/// 사용자 데이터 요청 하나를 처리한다. `rest` 에는 다음 요청에 이어 보낼 나머지를 둔다.
pub fn answer(rest: &mut Vec<u8>, pdu: usize, device: &DeviceConfig, params: &[u8], data: &[u8]) -> Option<Reply> {
    let [0, 1, 0x12, _, _, kind, function, sequence, ..] = *params else {
        return None;
    };
    if kind >> 4 != 4 {
        return None;
    }
    // 처음 요청의 번호는 0 이고, 이어 받을 때 쓸 번호는 기기가 정한다
    let sequence = sequence.max(1);
    // 이어 받기 요청은 파라미터가 4바이트 길고 받은 데이터 단위의 번호를 담는다
    let more = params.len() >= 12;
    let reply = |more: bool, error: u16| {
        let [high, low] = error.to_be_bytes();
        let group = 0x80 | kind & 0x0f;
        let unit = if more { sequence } else { 0 };
        vec![0, 1, 0x12, 8, 0x12, group, function, sequence, unit, u8::from(more), high, low]
    };
    let refuse = |summary: String, error: u16| {
        let code = error.to_be_bytes()[0];
        Some((summary, reply(false, error), vec![0x0a, 0, 0, 0], Some(code)))
    };
    if (kind & 0x0f, function) != (4, 1) {
        return refuse(format!("user data {kind:02X} {function:02X}, not implemented"), NOT_IMPLEMENTED);
    }
    let summary = if more {
        if rest.is_empty() {
            return refuse("read SZL, nothing left to send".into(), NOT_IMPLEMENTED);
        }
        "read SZL, next part".to_string()
    } else {
        let (id, index) = (be16(data, 4)?, be16(data, 6)?);
        let summary = format!("read SZL {id:04X} index {index:04X}");
        let Some(list) = list(device, id, index) else {
            rest.clear();
            return refuse(summary, UNKNOWN_SZL);
        };
        *rest = list;
        summary
    };
    // S7 머리 10 + 파라미터 12 + 데이터 머리 4
    let room = pdu.saturating_sub(26).max(1);
    let part: Vec<u8> = rest.drain(..rest.len().min(room)).collect();
    let size = (part.len() as u16).to_be_bytes();
    let data = [&[0xff, 9], &size[..], &part].concat();
    Some((summary, reply(!rest.is_empty(), 0), data, None))
}

fn text(value: &str, length: usize) -> Vec<u8> {
    let mut bytes: Vec<u8> = value
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .take(length)
        .collect();
    bytes.resize(length, 0);
    bytes
}

/// SZL 하나: 번호, 색인, 레코드 길이, 레코드 수, 레코드. 모르는 번호는 `None`.
fn list(device: &DeviceConfig, id: u16, index: u16) -> Option<Vec<u8>> {
    let words = |values: &[u16]| values.iter().flat_map(|value| value.to_be_bytes()).collect::<Vec<u8>>();
    let mut records: Vec<Vec<u8>> = match id {
        // 모듈 식별: 색인, 주문 번호 20자, 종류, 버전 두 워드
        0x0011 | 0x0111 => {
            let record = |index: u16, version: [u8; 4]| [&index.to_be_bytes(), ORDER_CODE.as_bytes(), &[0, 0xc0], &version].concat();
            let [major, minor, patch] = FIRMWARE;
            vec![
                record(1, [0, 4, 0, 1]),
                record(6, [0, 4, 0, 1]),
                record(7, [b'V', major, minor, patch]),
            ]
        }
        // 부품 식별: 색인, 글자 32자
        0x001c | 0x011c => [
            (1u16, device.name.as_str()),
            (2, device.name.as_str()),
            (3, ""),
            (4, "FieldMock simulator"),
            (5, "FIELDMOCK"),
            (7, "CPU 315-2 PN/DP"),
            (8, ""),
            (9, ""),
            (10, ""),
            (11, ""),
        ]
        .iter()
        .map(|(index, value)| [&index.to_be_bytes()[..], &text(value, 32)].concat())
        .collect(),
        // 통신 성능: 색인, 최대 PDU, 최대 접속 수, MPI·버스 속도
        0x0131 if index == 1 => {
            let pdu = device.number("pduSize").unwrap_or(480.0).clamp(240.0, 960.0) as u16;
            let mut record = words(&[1, pdu, 256, 0x00b7, 0x1b00, 0x00b7, 0x1b00]);
            record.resize(40, 0);
            vec![record]
        }
        // 보호 수준: 보호 없음, RUN-P
        0x0232 if index == 4 => {
            let mut record = words(&[4, 1, 0, 1, 2, 0]);
            record.resize(40, 0);
            vec![record]
        }
        // 운전 상태: RUN
        0x0424 => {
            let mut record = vec![0x43, 0x02, 0xff, 0x08];
            record.resize(20, 0);
            vec![record]
        }
        _ => return None,
    };
    if matches!(id, 0x0111 | 0x011c) {
        records.retain(|record| record.starts_with(&index.to_be_bytes()));
    }
    let size = records.first()?.len() as u16;
    let mut list = words(&[id, index, size, records.len() as u16]);
    list.extend(records.concat());
    Some(list)
}
