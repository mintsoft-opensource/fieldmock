//! 응용 계층 (DL/T 698.45-2017 6장)

use std::collections::HashMap;

use fieldmock_core::DataType;

use super::clock::Moment;
use super::data::{self, Reader};
use super::frame::MAX_APDU;
use crate::bank::{Bank, Fault};

const DENIED: u8 = 3;
const UNDEFINED: u8 = 4;
const TYPE_MISMATCH: u8 = 7;
const OUT_OF_RANGE: u8 = 8;

const CANNOT_PARSE: u8 = 1;
const NOT_SUPPORTED: u8 = 2;
const OTHER_ERROR: u8 = 255;

/// OAD 여덟 자리 16진수: 객체 식별자, 속성, 요소 번호
pub fn oad(text: &str) -> Result<[u8; 4], String> {
    let text = text.trim();
    let value = u32::from_str_radix(text, 16)
        .ok()
        .filter(|_| text.len() == 8 && text.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let bytes = value.ok_or("the address is an OAD of 8 hex digits such as 00100200")?.to_be_bytes();
    if bytes[2] == 0 {
        return Err("attribute 0 of an object cannot be read".into());
    }
    Ok(bytes)
}

pub fn summary(apdu: &[u8]) -> String {
    let name = match apdu {
        [1, ..] | [0x81, ..] => "LINK",
        [2, ..] => "CONNECT",
        [3, ..] => "RELEASE",
        [5, 1, ..] => "GET",
        [5, 2, ..] => "GET list",
        [5, ..] => "GET (other)",
        [6, 1, ..] => "SET",
        [6, 2, ..] => "SET list",
        [6, ..] => "SET (other)",
        [7, ..] => "ACTION",
        [8, ..] => "REPORT response",
        [0x10, ..] => "SECURITY",
        _ => "unknown APDU",
    };
    let first = match apdu {
        [5 | 6, 1, _, rest @ ..] | [5 | 6, 2, _, _, rest @ ..] => rest.get(..4),
        _ => None,
    };
    match first {
        Some(oad) => format!("{name} {}", oad.iter().map(|byte| format!("{byte:02X}")).collect::<String>()),
        None => name.into(),
    }
}

/// 요청 하나의 답과 첫 오류 코드(DAR 또는 ERROR 의 사유). `limit` 은 CONNECT 로 정한 이 접속의 APDU 최대 길이다.
pub fn handle(bank: &mut Bank, request: &[u8], limit: &mut usize) -> (Vec<u8>, Option<u8>) {
    let piid = match request {
        [5..=7, _, piid, ..] | [2 | 3, piid, ..] => piid & 0xbf,
        _ => 0,
    };
    let refuse = |reason: u8| (vec![0xee, piid, reason, 0, 0], Some(reason));
    let mut reader = Reader(request.get(1..).unwrap_or_default());
    let answer = match request {
        [2, ..] => connect(&mut reader, limit),
        [3, ..] => release(&mut reader),
        [5, 1 | 2, ..] => get(bank, &mut reader),
        [6, 1 | 2, ..] => set(bank, &mut reader),
        [5..=7 | 0x10, ..] => return refuse(NOT_SUPPORTED),
        _ => return refuse(CANNOT_PARSE),
    };
    match answer {
        None => refuse(CANNOT_PARSE),
        Some((reply, _)) if reply.len() > *limit => refuse(OTHER_ERROR),
        Some(answer) => answer,
    }
}

type Answer = Option<(Vec<u8>, Option<u8>)>;

/// 요청 끝의 TimeTag 를 읽어 그대로 돌려줄 꼴로 만든다. 뒤에 남는 바이트가 있으면 잘못된 요청이다.
fn time_tag(reader: &mut Reader) -> Option<Vec<u8>> {
    let tag = match reader.byte()? {
        0 => vec![0],
        1 => [&[1], reader.take(10)?].concat(),
        _ => return None,
    };
    reader.0.is_empty().then_some(tag)
}

fn connect(reader: &mut Reader, limit: &mut usize) -> Answer {
    let piid = reader.byte()? & 0xbf;
    let version = reader.take(2)?;
    let features = reader.take(8)?;
    reader.take(16)?;
    // 양쪽의 작은 값으로 정한다. 상대의 송신 크기가 우리의 수신 크기다
    let mut size = || {
        let theirs = u16::from_be_bytes(reader.take(2)?.try_into().ok()?);
        Some(theirs.min(MAX_APDU as u16))
    };
    let (receive, send) = (size()?, size()?);
    reader.take(1)?;
    let largest = u16::from_be_bytes(reader.take(2)?.try_into().ok()?).min(MAX_APDU as u16);
    let timeout = reader.take(4)?;
    // 허용(0) 또는 기타 오류(255). ESAM 이 없으므로 대칭·서명 인증은 거절한다
    let result = match reader.byte()? {
        0 => 0,
        1 => {
            let length = reader.length()?;
            reader.take(length)?;
            0
        }
        2 | 3 => {
            for _ in 0..2 {
                let length = reader.length()?;
                reader.take(length)?;
            }
            OTHER_ERROR
        }
        _ => return None,
    };
    let tag = time_tag(reader)?;
    *limit = usize::from(largest).max(64);
    let mut out = vec![0x82, piid];
    // 제조사, 소프트웨어 버전·날짜, 하드웨어 버전·날짜, 확장
    out.extend(b"FMCK0002261228000226122800000000");
    out.extend(version);
    // 규약 능력: 접속 협상, GET Normal·List, SET Normal·List (비트 0, 1, 2, 7, 8)
    out.extend(
        features
            .iter()
            .zip([0xe1, 0x80, 0, 0, 0, 0, 0, 0])
            .map(|(theirs, ours)| theirs & ours),
    );
    out.extend([0; 16]);
    out.extend(send.to_be_bytes());
    out.extend(receive.to_be_bytes());
    out.push(1);
    out.extend(largest.to_be_bytes());
    out.extend(timeout);
    out.extend([result, 0, 0]);
    out.extend(tag);
    Some((out, (result != 0).then_some(result)))
}

fn release(reader: &mut Reader) -> Answer {
    let piid = reader.byte()? & 0xbf;
    let tag = time_tag(reader)?;
    Some(([&[0x83, piid, 0, 0], &tag[..]].concat(), None))
}

/// 요청 하나 동안 쓰는 OAD → 항목 순번
fn index(bank: &Bank) -> HashMap<[u8; 4], usize> {
    let points = bank.map.points.iter().enumerate().rev();
    points.filter_map(|(row, point)| Some((oad(&point.at).ok()?, row))).collect()
}

/// 결과(성공 1 + Data, 실패 0 + DAR)를 덧붙인다.
fn fetch(bank: &Bank, index: &HashMap<[u8; 4], usize>, oad: [u8; 4], out: &mut Vec<u8>) -> Option<u8> {
    let start = out.len();
    out.push(1);
    let put = |key: [u8; 4], out: &mut Vec<u8>| {
        let point = bank.map.points.get(*index.get(&key)?)?;
        data::write(out, point, &bank.value(point), key)
    };
    let mut found = put(oad, out).is_some();
    if !found && oad[3] == 0 {
        // 속성 전체를 물었는데 요소만 있으면 1번부터 이어진 요소를 모아 준다
        let element = |number| [oad[0], oad[1], oad[2], number];
        let kinds: Vec<DataType> = (1..=255)
            .map_while(|number| bank.map.points.get(*index.get(&element(number))?).map(|point| point.data_type))
            .collect();
        if let Some(first) = kinds.first() {
            out.push(if kinds.iter().all(|kind| kind == first) { 1 } else { 2 });
            data::put_length(out, kinds.len());
            found = (1..=kinds.len()).all(|number| put(element(number as u8), out).is_some());
        }
    }
    if found {
        return None;
    }
    out.truncate(start);
    out.extend([0, UNDEFINED]);
    Some(UNDEFINED)
}

/// Normal 은 하나, NormalList 는 개수가 앞에 온다. 답에 되돌려 줄 머리와 개수를 돌려준다.
fn opening(service: u8, reader: &mut Reader) -> Option<(Vec<u8>, usize)> {
    let kind = reader.byte()?;
    let piid = reader.byte()? & 0xbf;
    let mut out = vec![service, kind, piid];
    let count = if kind == 1 { 1 } else { reader.length()? };
    if kind == 2 {
        data::put_length(&mut out, count);
    }
    Some((out, count))
}

fn get(bank: &Bank, reader: &mut Reader) -> Answer {
    let (mut out, count) = opening(0x85, reader)?;
    let wanted = reader.take(count.checked_mul(4)?)?.as_chunks::<4>().0;
    let tag = time_tag(reader)?;
    let index = index(bank);
    let mut failure = None;
    for &oad in wanted {
        if out.len() > MAX_APDU {
            break;
        }
        out.extend(oad);
        let error = fetch(bank, &index, oad, &mut out);
        failure = failure.or(error);
    }
    out.push(0);
    out.extend(tag);
    Some((out, failure))
}

fn set(bank: &mut Bank, reader: &mut Reader) -> Answer {
    let (mut out, count) = opening(0x86, reader)?;
    let mut writes = Vec::new();
    for _ in 0..count {
        writes.push((reader.oad()?, reader.data()?));
    }
    let tag = time_tag(reader)?;
    let index = index(bank);
    let mut failure = None;
    for (oad, (kind, bytes)) in writes {
        let code = store(bank, &index, oad, kind, bytes);
        failure = failure.or((code != 0).then_some(code));
        out.extend(oad);
        out.push(code);
    }
    out.push(0);
    out.extend(tag);
    Some((out, failure))
}

fn store(bank: &mut Bank, index: &HashMap<[u8; 4], usize>, oad: [u8; 4], kind: u8, bytes: &[u8]) -> u8 {
    let Some(point) = index.get(&oad).and_then(|row| bank.map.points.get(*row)) else {
        return UNDEFINED;
    };
    let Some(value) = data::read(point, kind, bytes, oad) else {
        return TYPE_MISMATCH;
    };
    let name = point.name.clone();
    match bank.set(&name, &value) {
        Ok(()) => 0,
        Err(Fault::ReadOnly) => DENIED,
        Err(Fault::Unmapped) => UNDEFINED,
        Err(Fault::Invalid) => OUT_OF_RANGE,
    }
}

pub const LOGIN: u8 = 0;
pub const HEARTBEAT: u8 = 1;

/// LINK-Request (6.3.6.1): 종류, 심박 주기, date_time
pub fn link_request(piid: u8, kind: u8, period: u16, now: Moment) -> Vec<u8> {
    let mut out = vec![1, piid & 0x3f, kind];
    out.extend(period.to_be_bytes());
    out.extend(now.year.to_be_bytes());
    out.extend([now.month, now.day, now.weekday, now.hour, now.minute, now.second]);
    out.extend(now.milli.to_be_bytes());
    out
}

/// LINK-Response 의 결과. 0 이면 성공이다. LINK-Response 가 아니면 `None`.
pub fn link_result(apdu: &[u8]) -> Option<u8> {
    match apdu {
        [0x81, _, result, times @ ..] if times.len() == 30 => Some(result & 7),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use fieldmock_core::{MapDoc, Value};
    use serde_json::json;

    use super::*;

    fn bank() -> Bank {
        let points = json!([
            {"name": "voltage-a", "at": "20000201", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 241.3}},
            {"name": "voltage-b", "at": "20000202", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 241.3}},
            {"name": "voltage-c", "at": "20000203", "type": "uint16", "scale": 0.1, "source": {"kind": "fixed", "value": 241.3}},
            {"name": "current-a", "at": "20010201", "type": "int32", "scale": 0.001, "source": {"kind": "fixed", "value": 1}},
            {"name": "current-b", "at": "20010202", "type": "int32", "scale": 0.001, "source": {"kind": "fixed", "value": 1}},
            {"name": "current-c", "at": "20010203", "type": "int32", "scale": 0.001, "source": {"kind": "fixed", "value": 1}},
            {"name": "address", "at": "40010200", "type": "string", "length": 16, "source": {"kind": "fixed", "value": "123456789012"}},
            {"name": "clock", "at": "40000200", "type": "string", "length": 19},
            {"name": "energy", "at": "00100200", "type": "uint32", "access": "r", "source": {"kind": "fixed", "value": 7}},
            {"name": "small", "at": "F0010200", "type": "int8", "source": {"kind": "fixed", "value": -2}},
            {"name": "on", "at": "F0020200", "type": "bool"}
        ]);
        let MapDoc::Base(map) = MapDoc::from_json(json!({"id": "m", "name": "m", "family": "dlt698", "points": points})).unwrap() else {
            unreachable!()
        };
        Bank::new(map, true)
    }

    fn ask(bank: &mut Bank, request: &[u8]) -> (Vec<u8>, Option<u8>) {
        handle(bank, request, &mut MAX_APDU.clone())
    }

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    /// DL/T 698.45-2017 부속서 D 의 예
    #[test]
    fn the_examples_of_annex_d_answer_byte_for_byte() {
        let mut bank = bank();
        // D.3.1 GET-Request Normal: 통신 주소
        let (reply, error) = ask(&mut bank, &bytes("05 01 01 40 01 02 00 00"));
        assert_eq!(
            (reply, error),
            (bytes("85 01 01 40 01 02 00 01 09 06 12 34 56 78 90 12 00 00"), None)
        );
        // D.3.2 GET-Request NormalList: 전압과 전류
        let (reply, error) = ask(&mut bank, &bytes("05 02 02 02 20 00 02 00 20 01 02 00 00"));
        let expected = "85 02 02 02 20 00 02 00 01 01 03 12 09 6D 12 09 6D 12 09 6D \
                        20 01 02 00 01 01 03 05 00 00 03 E8 05 00 00 03 E8 05 00 00 03 E8 00 00";
        assert_eq!((reply, error), (bytes(expected), None));
        // D.4.1 SET-Request Normal: 시계
        let (reply, error) = ask(&mut bank, &bytes("06 01 02 40 00 02 00 1C 07 E0 01 14 10 1B 0B 00"));
        assert_eq!((reply, error), (bytes("86 01 02 40 00 02 00 00 00 00"), None));
        assert_eq!(bank.get("clock"), Some(Value::Text("2016-01-20 16:27:11".into())));
        // D.4.2 SET-Request NormalList: 통신 주소와 시계
        let request = "06 02 03 02 40 01 02 00 09 06 00 00 00 00 00 01 40 00 02 00 1C 07 E0 01 14 10 1B 0B 00";
        let (reply, error) = ask(&mut bank, &bytes(request));
        assert_eq!((reply, error), (bytes("86 02 03 02 40 01 02 00 00 40 00 02 00 00 00 00"), None));
        assert_eq!(bank.get("address"), Some(Value::Text("000000000001".into())));
    }

    #[test]
    fn login_and_connection_follow_annex_d() {
        // D.1.1 로그인 요청
        let now = Moment {
            year: 2016,
            month: 5,
            day: 19,
            weekday: 4,
            hour: 8,
            minute: 5,
            second: 0,
            milli: 164,
        };
        assert_eq!(
            link_request(0, LOGIN, 180, now),
            bytes("01 00 00 00 B4 07 E0 05 13 04 08 05 00 00 A4")
        );
        let reply = "81 00 80 07 E0 05 13 04 08 05 00 00 89 07 E0 05 13 04 08 05 01 02 5F 07 E0 05 13 04 08 05 02 02 DA";
        assert_eq!(link_result(&bytes(reply)), Some(0));
        assert_eq!(link_result(&bytes("81 00 80")), None);
        // D.2 CONNECT 요청. 답의 배치는 같은 절의 응답 예와 같다
        let request = bytes(
            "02 00 00 10 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF 04 00 04 00 01 04 00 00 00 00 64 00 00",
        );
        let (reply, error) = ask(&mut bank(), &request);
        assert_eq!(error, None);
        assert_eq!(reply[..2], [0x82, 0]);
        assert_eq!(reply[34..44], [0, 0x10, 0xe1, 0x80, 0, 0, 0, 0, 0, 0]);
        assert_eq!(reply[60..], bytes("04 00 04 00 01 04 00 00 00 00 64 00 00 00 00"));
        // 6.3.7 RELEASE
        assert_eq!(ask(&mut bank(), &bytes("03 01 00")).0, bytes("83 01 00 00 00"));
    }

    #[test]
    fn failures_use_the_codes_of_the_standard() {
        let mut bank = bank();
        let mut try_it = |request: &str| ask(&mut bank, &bytes(request));
        assert_eq!(
            try_it("05 01 05 00 20 02 00 00"),
            (bytes("85 01 05 00 20 02 00 00 04 00 00"), Some(4))
        );
        assert_eq!(
            try_it("06 01 05 00 10 02 00 06 00 00 00 01 00"),
            (bytes("86 01 05 00 10 02 00 03 00 00"), Some(3))
        );
        assert_eq!(try_it("06 01 05 F0 01 02 00 12 00 01 00").1, Some(7));
        assert_eq!(
            try_it("06 01 05 F0 02 02 00 03 01 00"),
            (bytes("86 01 05 F0 02 02 00 00 00 00"), None)
        );
        assert_eq!(try_it("05 01 05 F0 01 02 00 00").0, bytes("85 01 05 F0 01 02 00 01 0F FE 00 00"));
        // 6.3.16 ERROR: 지원하지 않는 서비스와 풀 수 없는 APDU
        assert_eq!(try_it("07 01 03 00 10 01 00 0F 00 00").0, bytes("EE 03 02 00 00"));
        assert_eq!(try_it("05 01 03 00 10").0, bytes("EE 03 01 00 00"));
        assert_eq!(try_it("06 02 03 82 FF FF 00").0, bytes("EE 03 01 00 00"));
        // TimeTag 는 그대로 돌려준다
        assert!(
            try_it("05 01 01 00 10 02 00 01 07 E0 05 13 08 05 00 01 00 05")
                .0
                .ends_with(&bytes("00 01 07 E0 05 13 08 05 00 01 00 05"))
        );
    }

    #[test]
    fn cut_and_nested_requests_never_panic() {
        let mut bank = bank();
        let request = bytes("06 02 03 02 40 01 02 00 09 06 00 00 00 00 00 01 40 00 02 00 1C 07 E0 01 14 10 1B 0B 00");
        for end in 0..request.len() {
            assert_eq!(ask(&mut bank, &request[..end]).0[0], 0xee, "{end}");
        }
        let nested = [bytes("06 01 01 40 00 02 00"), [2u8, 1].repeat(500)].concat();
        assert_eq!(ask(&mut bank, &nested).1, Some(CANNOT_PARSE));
        let many = [bytes("05 02 01 81 FF"), bytes("20 00 02 00").repeat(255), vec![0]].concat();
        assert_eq!(ask(&mut bank, &many).1, Some(OTHER_ERROR));
    }

    #[test]
    fn addresses_are_eight_hex_digits() {
        assert_eq!(oad("0010020a"), Ok([0, 0x10, 2, 10]));
        for bad in ["", "001002", "0010000", "00100000", "+0100200", "0010020G", "001002001"] {
            assert!(oad(bad).is_err(), "{bad}");
        }
    }
}
