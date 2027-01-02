//! IEC 61850 의 MMS 서버 (IEC 61850-8-1). 항목 주소의 논리 노드·객체·속성을 MMS 이름의 나무로 만들어 보인다.

use std::sync::{Arc, Mutex, PoisonError};

use fieldmock_core::Point;

use super::{Context, Endpoint, Field, Meta, Protocol, Starting, Support, transport};
use crate::bank::Slot;
use crate::fault::Kind;
use crate::workspace::DeviceConfig;
use mms::MAX_PDU;
use model::Model;

mod ber;
pub(crate) mod client;
mod mms;
mod model;
mod osi;

const DEFAULT_IED: &str = "FIELDMOCK";

pub struct Iec61850;

impl Protocol for Iec61850 {
    fn meta(&self) -> Meta {
        Meta::new("iec61850", "IEC 61850 MMS", "iec61850", Support::Partial)
            .tcp(102, 10102)
            .field(Field::text("ied", "IED name", DEFAULT_IED).help("Put before the logical device: FIELDMOCK + LD0 = FIELDMOCKLD0"))
            .address("<logical device>/<logical node>.<data object>.<attribute>[<FC>]", &["LD0/MMXU1.TotW.mag.f[MX]", "LD0/XCBR1.Pos.stVal[ST]"])
            .note("MMS over ISO transport: initiate, identify, status, get name list, get variable access attributes, read, and write of single attributes. Values keep the type of the point, before scale and offset; q (uint16), t (uint32 seconds or uint64 milliseconds) and Pos.stVal are sent as quality, UTC time and double point. No reports, no data sets, no control model, no GOOSE or sampled values, no SCL import")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        model::parse(&point.at).map(|_| None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = *ctx.endpoint() else {
                return Err(format!("IEC 61850 cannot run on {}", ctx.endpoint()));
            };
            if let Some(device) = ctx.devices().first() {
                check_ied(ied(device))?;
            }
            let station = Arc::new(Station {
                ctx,
                model: Mutex::default(),
            });
            if let Some(error) = mms::overlaps(&station.model()) {
                return Err(error);
            }
            transport::listen(address, move |stream, peer| osi::serve(stream, peer, station.clone())).await
        })
    }
}

pub(crate) fn ied(device: &DeviceConfig) -> &str {
    device.text("ied").unwrap_or(DEFAULT_IED)
}

fn check_ied(name: &str) -> Result<(), String> {
    let letters = name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if letters && name.len() <= 32 {
        return Ok(());
    }
    Err("the IED name holds up to 32 letters, digits and underscores".into())
}

struct Station {
    ctx: Context,
    model: Mutex<Option<(u64, Arc<Model>)>>,
}

impl Station {
    /// 지금 맵의 이름 나무. 맵이 바뀌었을 때만 다시 만든다.
    fn model(&self) -> Arc<Model> {
        let mut held = self.model.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = self.ctx.only(|device, bank| match &*held {
            Some((revision, _)) if *revision == bank.revision => None,
            _ => Some((bank.revision, Arc::new(Model::new(&bank.map, ied(device))))),
        });
        if let Some(fresh) = fresh.flatten() {
            *held = Some(fresh);
        }
        held.as_ref().map(|(_, model)| model.clone()).unwrap_or_default()
    }
}
