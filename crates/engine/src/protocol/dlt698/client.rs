//! DL/T 698.45 의 주국. GET 과 SET 하나씩만 쓴다. 연결을 맺지 않았다고 거절하는 계량기에는 암호 없는 공개 권한으로 CONNECT 한 뒤 다시 묻는다.

use fieldmock_core::{Point, Value};

use super::frame::{self, Frame};
use super::stream::Look;
use super::{apdu, data, own};
use crate::client::{Failure, mismatch};
use crate::master::{Courtesy, Master};
use crate::workspace::DeviceConfig;

/// CONNECT 요청(6.3.7)에서 PIID 뒤: 규약 버전, 규약과 기능 일치성, 프레임과 창의 크기, APDU 크기, 유효 시간, 공개 권한
const PUBLIC: &[&[u8]] = &[
    &[0x00, 0x10, 0xff, 0xff, 0xf8],
    &[0; 5 + 16],
    &[0x04, 0x00, 0x04, 0x00, 0x01, 0x04, 0x00, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00],
];
const CONNECT: u8 = 2;
const LINK_REQUEST: u8 = 1;
const UNDEFINED: u8 = 4;
const TYPE_MISMATCH: u8 = 7;

pub struct Reader {
    address: Vec<u8>,
}

impl Reader {
    pub fn new(device: &DeviceConfig) -> Result<Self, String> {
        Ok(Reader { address: own(device) })
    }

    fn frame(&self, apdu: Vec<u8>) -> Vec<u8> {
        let frame = Frame {
            control: frame::BY_CLIENT | frame::DATA,
            kind: 0,
            logical: 0,
            server: self.address.clone(),
            client: 0,
            apdu,
        };
        frame.build()
    }
}

fn failure(code: u8) -> Failure {
    match code {
        UNDEFINED => Failure::Unmapped,
        TYPE_MISMATCH => Failure::WrongType,
        code => Failure::Exception(code.into()),
    }
}

impl Master for Reader {
    fn look(&self) -> fn(&[u8]) -> Look {
        frame::look
    }

    fn own(&self) -> Vec<u8> {
        self.address.clone()
    }

    fn sender(&self, frame: &[u8]) -> Option<Vec<u8>> {
        Frame::parse(frame)
            .filter(|frame| !frame.is_from_client())
            .map(|frame| frame.server)
    }

    /// 로그인과 심박에는 받은 시각을 그대로 돌려주어 시계를 고치지 않게 한다
    fn courtesy(&self, frame: &[u8]) -> Courtesy {
        let Some(frame) = Frame::parse(frame) else {
            return Courtesy::Ignore;
        };
        if frame.function() != frame::LINK {
            return Courtesy::Pass;
        }
        let [LINK_REQUEST, piid, _, _, _, time @ ..] = &frame.apdu[..] else {
            return Courtesy::Ignore;
        };
        let apdu = [&[0x81, *piid, 0x80][..], time, time, time].concat();
        let reply = Frame {
            control: frame::LINK,
            apdu,
            ..frame
        };
        Courtesy::Answer(reply.build())
    }

    fn request(&self, point: &Point, value: Option<&Value>, id: u16) -> Result<Vec<u8>, String> {
        let oad = apdu::oad(&point.at)?;
        let mut body = vec![if value.is_some() { 6 } else { 5 }, 1, id as u8 & 0x3f];
        body.extend(oad);
        if let Some(value) = value {
            data::write(&mut body, point, value, oad).ok_or_else(|| format!("{}: the value cannot be sent", point.name))?;
        }
        body.push(0);
        Ok(self.frame(body))
    }

    fn answers(&self, request: &[u8], frame: &[u8]) -> bool {
        let (Some(request), Some(frame)) = (Frame::parse(request), Frame::parse(frame)) else {
            return false;
        };
        let same = |at: usize| frame.apdu.get(at).map(|piid| piid & 0x3f) == request.apdu.get(2).copied();
        if request.apdu[0] == CONNECT {
            return frame.server == self.address && matches!(frame.apdu[..], [0x82 | 0xee, ..]);
        }
        !frame.is_from_client()
            && frame.server == self.address
            && match frame.apdu[..] {
                [0xee, ..] => same(1),
                [kind, 1, ..] => kind == request.apdu[0] | 0x80 && same(2) && frame.apdu.get(3..7) == request.apdu.get(3..7),
                _ => false,
            }
    }

    fn association(&self, reply: &[u8]) -> Option<Vec<u8>> {
        let reply = Frame::parse(reply)?;
        (reply.apdu.first() == Some(&0xee)).then(|| self.frame([&[CONNECT, 0][..], &PUBLIC.concat()].concat()))
    }

    fn value(&self, frame: &[u8], point: &Point) -> Result<Value, Failure> {
        let frame = Frame::parse(frame).filter(|frame| !frame.is_fragment()).ok_or_else(mismatch)?;
        match &frame.apdu[..] {
            [0xee, _, reason, ..] => Err(Failure::Exception((*reason).into())),
            [_, _, _, _, _, _, _, 0, code, ..] => Err(failure(*code)),
            [_, _, _, a, b, c, d, 1, rest @ ..] => {
                let (tag, bytes) = data::Reader(rest).data().ok_or_else(mismatch)?;
                data::read(point, tag, bytes, [*a, *b, *c, *d]).ok_or(Failure::WrongType)
            }
            _ => Err(mismatch()),
        }
    }

    fn written(&self, frame: &[u8]) -> Result<(), Failure> {
        let frame = Frame::parse(frame).ok_or_else(mismatch)?;
        match frame.apdu[..] {
            [0xee, _, reason, ..] => Err(Failure::Exception(reason.into())),
            [_, _, _, _, _, _, _, 0, ..] => Ok(()),
            [_, _, _, _, _, _, _, code, ..] => Err(failure(code)),
            _ => Err(mismatch()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 다른 구현(dlt698 1.1.0)의 클라이언트가 보내는 CONNECT 와 같다
    #[test]
    fn connect_matches_another_implementation() {
        let reader = Reader {
            address: frame::address("201605190907").unwrap(),
        };
        let refused = "681400c30507091905162000715aee010200002d6f16";
        let bytes = |hex: &str| -> Vec<u8> {
            let digits = hex.as_bytes().chunks(2);
            digits
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect()
        };
        let connect =
            "683800430507091905162000d39e02000010fffff800000000000000000000000000000000000000000004000400010400000000640000ab9116";
        assert_eq!(reader.association(&bytes(refused)), Some(bytes(connect)));
        let accepted = "682100c305070919051620007ac28501014001020001090620160519090700007b7616";
        assert_eq!(reader.association(&bytes(accepted)), None);
    }
}
