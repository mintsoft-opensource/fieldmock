//! Q/GDW 1376.1 의 주국. 1류 자료(AFN 0C)를 한 단위씩 묻는다.

use fieldmock_core::{Point, Value};

use super::frame::{self, Frame, unit};
use super::{address, data};
use crate::client::{Failure, mismatch};
use crate::master::{Courtesy, Master};
use crate::protocol::dlt698::stream::Look;
use crate::workspace::DeviceConfig;

/// 주국이 먼저 보내는 요청의 제어 바이트 (PRM, 2급 자료 요청)
const ASK: u8 = 0x4b;
/// 링크 시험의 답 (링크 상태)
const LINK_STATUS: u8 = 11;
/// 주국 주소 1
const MASTER: u8 = 2;

pub struct Reader {
    address: frame::Address,
}

impl Reader {
    pub fn new(device: &DeviceConfig) -> Result<Self, String> {
        Ok(Reader { address: address(device)? })
    }
}

fn up(frame: &[u8]) -> Option<Frame> {
    Frame::parse(frame).filter(|frame| !frame.is_down())
}

impl Master for Reader {
    fn look(&self) -> fn(&[u8]) -> Look {
        frame::look
    }

    fn own(&self) -> Vec<u8> {
        self.address.to_vec()
    }

    fn sender(&self, frame: &[u8]) -> Option<Vec<u8>> {
        up(frame).map(|frame| frame.address.to_vec())
    }

    /// 단말이 먼저 보낸 로그인, 심박, 보고는 모두 확인(AFN 00 F1)한다
    fn courtesy(&self, frame: &[u8]) -> Courtesy {
        match up(frame) {
            Some(frame) if !frame.is_request() => Courtesy::Pass,
            Some(frame) if frame.wants_confirmation() => Courtesy::Answer(frame.confirm(LINK_STATUS).build()),
            _ => Courtesy::Ignore,
        }
    }

    fn request(&self, point: &Point, _: Option<&Value>, id: u16) -> Result<Vec<u8>, String> {
        let (kind, pn, _) = data::key(point)?;
        let frame = Frame {
            control: ASK,
            master: MASTER,
            afn: 0x0c,
            seq: frame::SINGLE | (id & 15) as u8,
            data: unit(pn, kind).to_vec(),
            ..Frame::link(self.address, 0, 1)
        };
        Ok(frame.build())
    }

    fn answers(&self, request: &[u8], frame: &[u8]) -> bool {
        let (Some(request), Some(frame)) = (Frame::parse(request), up(frame)) else {
            return false;
        };
        !frame.is_request()
            && frame.address == self.address
            && frame.seq & 15 == request.seq & 15
            && (frame.afn == 0 || frame.afn == request.afn && frame.data.get(..4) == request.data.get(..4))
    }

    fn value(&self, frame: &[u8], point: &Point) -> Result<Value, Failure> {
        let frame = up(frame).ok_or_else(mismatch)?;
        if frame.afn == 0 {
            // 자료가 없으면 전부 부인(F2)으로 답한다
            return Err(Failure::Unmapped);
        }
        let key = data::key(point).map_err(Failure::Io)?;
        let value = data::find(key, frame.data.get(4..).unwrap_or_default()).ok_or_else(mismatch)?;
        value.map(Value::Float).ok_or(Failure::Unmapped)
    }
}
