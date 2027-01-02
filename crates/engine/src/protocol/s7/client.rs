//! S7comm 클라이언트가 보내는 요청과 받은 응답. 접속은 `crate::client` 가 맡는다.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{FLAGS, INPUTS, MAX_DB, MAX_FRAME, OUTPUTS, be16, tpkt};
use crate::bank::Slot;
use crate::client::Failure;

/// 접속 요청: TPDU 1024, 랙 0 슬롯 2
const CONNECT: [u8; 18] = [17, 0xe0, 0, 0, 0, 1, 0, 0xc0, 1, 10, 0xc1, 2, 1, 0, 0xc2, 2, 1, 2];
const SETUP: [u8; 8] = [0xf0, 0, 0, 1, 0, 1, 0x03, 0xc0];

/// COTP 접속과 통신 설정. 둘 다 끝나야 변수를 읽을 수 있다.
pub async fn open(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<(), Failure> {
    stream.write_all(&tpkt(&CONNECT)).await.map_err(io)?;
    if packet(stream, &mut Vec::new()).await?.get(1) != Some(&0xd0) {
        return Err(Failure::Io("the device refused the S7 connection".into()));
    }
    stream.write_all(&job(0, &SETUP, &[])).await.map_err(io)?;
    answer(stream, 0, &mut Vec::new()).await.map(drop)
}

/// 바이트 `count` 개, 또는 비트 하나를 읽는 요청의 파라미터와 데이터
pub fn read(slot: Slot, count: u16) -> (Vec<u8>, Vec<u8>) {
    (item(4, slot, count), Vec::new())
}

pub fn write(slot: Slot, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let count = bytes.len() as u16;
    // 비트는 개수로, 바이트는 비트 수로 센다
    let (kind, size) = if slot.bit.is_some() { (3, 1) } else { (4, count * 8) };
    (item(5, slot, count), [&[0, kind][..], &size.to_be_bytes(), bytes].concat())
}

fn item(function: u8, slot: Slot, count: u16) -> Vec<u8> {
    let (area, db) = match slot.space {
        INPUTS => (0x81, 0),
        OUTPUTS => (0x82, 0),
        FLAGS => (0x83, 0),
        db => (0x84, db.min(MAX_DB)),
    };
    let kind = if slot.bit.is_some() { 1 } else { 2 };
    let [_, a, b, c] = (slot.offset << 3 | u32::from(slot.bit.unwrap_or(0))).to_be_bytes();
    let ([n1, n0], [d1, d0]) = (count.to_be_bytes(), db.to_be_bytes());
    vec![function, 1, 0x12, 10, 0x10, kind, n1, n0, d1, d0, area, a, b, c]
}

pub fn job(reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    let sizes = [reference, params.len() as u16, data.len() as u16].map(u16::to_be_bytes).concat();
    tpkt(&[&[2, 0xf0, 0x80, 0x32, 1, 0, 0][..], &sizes, params, data].concat())
}

/// 응답 하나를 받아 데이터 부분을 돌려준다. 받은 바이트는 모두 `raw` 에 남는다.
pub async fn answer(stream: &mut (impl AsyncRead + Unpin), reference: u16, raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut pdu = Vec::new();
    loop {
        let body = packet(stream, raw).await?;
        let [2, 0xf0, mark, part @ ..] = body.as_slice() else {
            return Err(mismatch());
        };
        pdu.extend(part);
        if mark & 0x80 != 0 {
            break;
        }
        if pdu.len() > MAX_FRAME {
            return Err(mismatch());
        }
    }
    let (Some([0x32, 2 | 3, ..]), Some(class)) = (pdu.get(..10), pdu.get(10)) else {
        return Err(mismatch());
    };
    if be16(&pdu, 4) != Some(reference) {
        return Err(mismatch());
    }
    if *class != 0 {
        return Err(Failure::Exception(u16::from(*class)));
    }
    let start = 12 + usize::from(be16(&pdu, 6).unwrap_or(0));
    Ok(pdu.get(start..).ok_or_else(mismatch)?.to_vec())
}

/// 항목 하나의 결과 코드
pub fn check(data: &[u8]) -> Result<(), Failure> {
    match data.first() {
        Some(0xff) => Ok(()),
        // 주소가 범위를 벗어났거나 DB 가 없다
        Some(0x05 | 0x0a) => Err(Failure::Unmapped),
        Some(code) => Err(Failure::Exception(u16::from(*code))),
        None => Err(mismatch()),
    }
}

async fn packet(stream: &mut (impl AsyncRead + Unpin), raw: &mut Vec<u8>) -> Result<Vec<u8>, Failure> {
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.map_err(io)?;
    raw.extend(head);
    let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if head[0] != 3 || !(7..=MAX_FRAME).contains(&length) {
        return Err(mismatch());
    }
    let mut body = vec![0; length - 4];
    stream.read_exact(&mut body).await.map_err(io)?;
    raw.extend(&body);
    Ok(body)
}

fn mismatch() -> Failure {
    Failure::Io("the reply does not match the request".into())
}

fn io(error: std::io::Error) -> Failure {
    Failure::Io(error.to_string())
}
