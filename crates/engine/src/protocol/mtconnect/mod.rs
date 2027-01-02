//! MTConnect 1.3 에이전트. 읽기만 있는 HTTP XML 이다.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::http::Method;
use fieldmock_core::Point;

use crate::bank::{Bank, Slot};
use crate::fault::Kind;
use crate::protocol::http::server::{self, Call, Reply};
use crate::protocol::{Context, Endpoint, Field, Meta, Protocol, Running, Starting, Support};

mod agent;
pub mod client;

use agent::{Agent, BUFFER, Category, Fail};

const POLL: Duration = Duration::from_millis(100);
const REQUESTS: [&str; 5] = ["probe", "current", "sample", "asset", "assets"];

pub struct MtConnect;

impl Protocol for MtConnect {
    fn meta(&self) -> Meta {
        Meta::new("mtconnect", "MTConnect agent", "mtconnect", Support::Partial)
            .tcp(5000, 5000)
            .field(Field::text("deviceName", "Device name", "fieldmock"))
            .address(
                "<category>/<TYPE>/<data item id>: category is sample, event or condition. A condition reads 0 or false as Normal, 1 as Warning, 2 or true as Fault",
                &["sample/POSITION/x1", "event/EXECUTION/exec", "condition/SYSTEM/sys"],
            )
            .note("probe, current and sample (from, count) as MTConnect 1.3 XML with a sequence buffer of 16384 changes. Not checked against an independent client, only against the official schemas. Read only. No path filter, no current at, no streaming (interval), no assets")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        let address = agent::address(&point.at)?;
        if address.category == Category::Sample && !point.data_type.is_numeric() {
            return Err("a sample needs a number type".into());
        }
        Ok(None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("MTConnect cannot run on {}", ctx.endpoint()));
            };
            let (name, uuid, twice) = ctx
                .only(|device, bank| {
                    let mut seen = HashSet::new();
                    let mut ids = bank.map.points.iter().filter_map(|point| Some(agent::address(&point.at).ok()?.id));
                    let twice = ids.find(|id| !seen.insert(*id)).map(String::from);
                    let name = device.text("deviceName").unwrap_or("fieldmock").to_string();
                    (name, format!("fieldmock-{}", device.id), twice)
                })
                .ok_or("the device is stopped")?;
            if !agent::is_name(&name) || REQUESTS.contains(&name.as_str()) {
                return Err(format!(
                    "the device name {name:?} must use letters, digits, -, _ and . and cannot be a request name"
                ));
            }
            if let Some(id) = twice {
                return Err(format!("the data item id {id} is used more than once"));
            }
            let agent = Arc::new(Mutex::new(Agent::new(name, uuid)));
            let poll = Running::new(tokio::spawn(watch(ctx.clone(), agent.clone())));
            let device = ctx.clone();
            server::listen(ctx, address, move |call| {
                // 서버가 멈추면 이 클로저와 함께 값을 지켜보는 태스크도 끝난다
                let _ = &poll;
                answer(&device, &agent, call)
            })
            .await
        })
    }
}

fn lock(agent: &Mutex<Agent>) -> MutexGuard<'_, Agent> {
    agent.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// 요청 사이에 바뀐 값도 버퍼에 남긴다.
async fn watch(ctx: Context, agent: Arc<Mutex<Agent>>) {
    loop {
        ctx.only(|_, bank| lock(&agent).refresh(bank));
        tokio::time::sleep(POLL).await;
    }
}

fn answer(ctx: &Context, agent: &Mutex<Agent>, call: &Call) -> Reply {
    let reply = |status, body| Reply {
        status,
        content_type: "text/xml; charset=utf-8",
        body,
        allow: "",
    };
    if !matches!(call.method, Method::GET | Method::HEAD) {
        let fail = Fail::Unsupported("the agent is read only; use GET".into());
        return Reply {
            allow: "GET, HEAD",
            ..reply(405, lock(agent).error(&fail))
        };
    }
    let made = ctx.only(|_, bank| {
        let mut agent = lock(agent);
        agent.refresh(bank);
        make(&agent, bank, call).map_err(|fail| (status(&fail), agent.error(&fail)))
    });
    match made {
        Some(Ok(body)) => reply(200, body),
        Some(Err((status, body))) => reply(status, body),
        None => reply(503, lock(agent).error(&Fail::NoDevice("the device is stopped".into()))),
    }
}

fn status(fail: &Fail) -> u16 {
    match fail {
        Fail::OutOfRange(_) | Fail::NoDevice(_) => 404,
        Fail::Invalid(_) | Fail::Unsupported(_) => 400,
    }
}

fn make(agent: &Agent, bank: &Bank, call: &Call) -> Result<String, Fail> {
    let parts: Vec<&str> = call.path.split('/').filter(|part| !part.is_empty()).collect();
    let (device, request) = match parts[..] {
        [] => (None, "probe"),
        [one] if REQUESTS.contains(&one) => (None, one),
        [device] => (Some(device), "probe"),
        [device, request] => (Some(device), request),
        _ => return Err(Fail::Invalid(format!("no such request: {}", call.path))),
    };
    if let Some(device) = device.filter(|device| *device != agent.name && *device != agent.uuid) {
        return Err(Fail::NoDevice(format!("no device named {device}")));
    }
    let (mut from, mut count) = (None, 100);
    for (key, value) in call.query.split('&').filter_map(|pair| pair.split_once('=')) {
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| Fail::Invalid(format!("{key} must be a positive number")))
        };
        match key {
            "from" => from = Some(number()?),
            "count" => count = usize::try_from(number()?).unwrap_or(BUFFER + 1),
            "path" | "at" | "interval" | "heartbeat" | "to" => return Err(Fail::Unsupported(format!("{key} is not supported"))),
            _ => {}
        }
    }
    match request {
        "probe" => Ok(agent.probe(bank)),
        "current" => Ok(agent.current()),
        "sample" => agent.sample(from, count),
        "asset" | "assets" => Err(Fail::Unsupported("assets are not supported".into())),
        other => Err(Fail::Invalid(format!("no such request: {other}"))),
    }
}
