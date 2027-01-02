//! 항목 하나가 자원 하나인 HTTP JSON 서버

use axum::http::Method;
use fieldmock_core::Point;
use serde_json::{Value as Json, json};

use crate::bank::{Bank, Fault, Slot};
use crate::fault::Kind;
use crate::protocol::mqtt::payload;
use crate::protocol::{Context, Endpoint, Meta, Protocol, Starting, Support};

pub(crate) mod client;
pub mod server;

use server::{Call, Reply};

pub struct Http;

impl Protocol for Http {
    fn meta(&self) -> Meta {
        Meta::new("http", "HTTP JSON", "http", Support::Full)
            .tcp(80, 8080)
            .address("path that starts with /", &["/api/temperature", "/api/line1/speed"])
            .note("GET returns {\"path\", \"name\", \"value\", \"unit\"}, PUT and POST take a JSON value or {\"value\"}, GET on a parent path returns a list of every point below it. Writes need an IP address or localhost as the Host and are refused from other web sites. No TLS, no authentication")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        check_path(point.at.trim()).map(|()| None)
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = ctx.endpoint().clone() else {
                return Err(format!("HTTP cannot run on {}", ctx.endpoint()));
            };
            let device = ctx.clone();
            server::listen(ctx, address, move |call| answer(&device, call)).await
        })
    }
}

/// HTTP 와 CoAP 의 자원 경로
pub fn check_path(path: &str) -> Result<(), String> {
    let Some(rest) = path.strip_prefix('/') else {
        return Err("the path must start with /".into());
    };
    if path.len() > 1000 {
        return Err("a path cannot be longer than 1000 bytes".into());
    }
    if rest.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err("the path has an empty, . or .. part".into());
    }
    if path.contains(['?', '#', '%']) || path.contains(char::is_control) {
        return Err("write the path without ?, # and percent encoding".into());
    }
    Ok(())
}

fn view(bank: &Bank, point: &Point) -> Json {
    let mut out = payload::object(bank, point);
    out["path"] = json!(point.at.trim());
    out
}

fn reply(status: u16, body: Json) -> Reply {
    Reply {
        status,
        content_type: "application/json",
        body: body.to_string(),
        allow: "",
    }
}

fn refuse(status: u16, error: &str) -> Reply {
    reply(status, json!({"error": error}))
}

fn answer(ctx: &Context, call: &Call) -> Reply {
    ctx.only(|_, bank| match call.method {
        Method::GET | Method::HEAD => read(bank, &call.path),
        Method::PUT | Method::POST => write(bank, call),
        _ => Reply {
            allow: "GET, HEAD, PUT, POST",
            ..refuse(405, "use GET, PUT or POST")
        },
    })
    .unwrap_or_else(|| refuse(503, "the device is stopped"))
}

fn read(bank: &Bank, path: &str) -> Reply {
    let points = &bank.map.points;
    if let Some(point) = points.iter().find(|point| point.at.trim() == path) {
        return reply(200, view(bank, point));
    }
    let parent = format!("{}/", path.trim_end_matches('/'));
    let below: Vec<Json> = points
        .iter()
        .filter(|point| point.at.trim().starts_with(&parent))
        .map(|point| view(bank, point))
        .collect();
    if below.is_empty() {
        refuse(404, "no such point")
    } else {
        reply(200, json!(below))
    }
}

fn write(bank: &mut Bank, call: &Call) -> Reply {
    if !call.trusted {
        return refuse(
            403,
            "writes need an IP address or localhost as the Host and cannot come from another web site",
        );
    }
    let Some(point) = bank.map.points.iter().find(|point| point.at.trim() == call.path).cloned() else {
        return refuse(404, payload::reason(Fault::Unmapped));
    };
    let Ok(value) = payload::parse_json(&call.body) else {
        return refuse(400, "the body must be a JSON value or an object with \"value\"");
    };
    match bank.set(&point.name, &value) {
        Ok(()) => reply(200, view(bank, &point)),
        Err(Fault::ReadOnly) => Reply {
            allow: "GET, HEAD",
            ..refuse(405, payload::reason(Fault::ReadOnly))
        },
        Err(fault) => refuse(422, payload::reason(fault)),
    }
}
