//! OPC UA. 스택은 `async-opcua` 가 맡고, 여기서는 맵을 노드로 보이고 값을 `Bank` 에서 읽고 쓴다.
//!
//! 라이브러리는 받은 프레임을 보여 주지 않으므로 공개 포트는 공용 `listen` 으로 열고(`relay`),
//! 라이브러리의 서버는 `127.0.0.1` 의 임시 포트에서 돈다.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use fieldmock_core::{Point, Value};
use opcua::server::node_manager::memory::{CoreNodeManagerBuilder, InMemoryNodeManagerBuilder};
use opcua::server::{ANONYMOUS_USER_TOKEN_ID, Server, ServerBuilder, ServerEndpoint, ServerHandle};
use opcua::types::{Identifier, NodeId};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{Context, Endpoint, Meta, Protocol, Starting, Support, transport};
use crate::bank::{Bank, Slot};
use crate::fault::Kind;
use nodes::{Manager, Nodes, Space};

pub(crate) mod client;
mod nodes;
mod relay;

/// 맵이 쓸 수 있는 가장 큰 네임스페이스 번호
const MAX_NAMESPACE: u16 = 99;
const APPLICATION_URI: &str = "urn:fieldmock:opcua";

pub struct OpcUa;

impl Protocol for OpcUa {
    fn meta(&self) -> Meta {
        Meta::new("opcua", "OPC UA", "opcua", Support::Full)
            .tcp(4840, 4840)
            .address("ns=<1-99>;s=<text> or ns=<1-99>;i=<number>", &["ns=2;s=Line1.Temperature", "ns=2;i=1001"])
            .note("Browse, read, write and subscriptions over opc.tcp with security policy None and anonymous users. Values keep the type of the point, before scale and offset. No signing or encryption, no arrays, no methods, no history")
            .faults(&Kind::ALL)
            .ready()
    }

    fn locate(&self, point: &Point) -> Result<Option<Slot>, String> {
        node_id(&point.at).map(|_| None)
    }

    fn shift(&self, at: &str, by: i64) -> Option<String> {
        let id = node_id(at).ok()?;
        let Identifier::Numeric(number) = id.identifier else { return None };
        let moved = u32::try_from(i64::from(number).checked_add(by)?).ok()?;
        Some(format!("ns={};i={moved}", id.namespace))
    }

    fn start(&self, ctx: Context) -> Starting {
        Box::pin(async move {
            let Endpoint::Tcp(address) = *ctx.endpoint() else {
                return Err(format!("OPC UA cannot run on {}", ctx.endpoint()));
            };
            let backend = Arc::new(Backend::start(address, ctx).await?);
            transport::listen(address, move |stream, peer| relay::serve(stream, peer, backend.clone())).await
        })
    }
}

fn node_id(at: &str) -> Result<NodeId, String> {
    let wrong = || format!("\"{at}\" is not a node id such as ns=2;s=Line1.Temperature or ns=2;i=1001");
    let id: NodeId = at.trim().parse().map_err(|_| wrong())?;
    match &id.identifier {
        Identifier::Numeric(_) => {}
        Identifier::String(text) if !text.is_empty() => {}
        _ => return Err(wrong()),
    }
    if !(1..=MAX_NAMESPACE).contains(&id.namespace) {
        return Err(format!("the namespace index must be 1 to {MAX_NAMESPACE}"));
    }
    Ok(id)
}

/// 배율과 오프셋을 적용하기 전의 값
pub(super) fn raw_value(bank: &Bank, point: &Point) -> Value {
    bank.value(&Point {
        scale: 1.0,
        offset: 0.0,
        ..point.clone()
    })
}

/// `raw_value` 의 반대. `Bank::set` 에 넘길 실제 값을 만든다.
pub(super) fn physical(point: &Point, raw: Value) -> Value {
    match raw.as_f64() {
        Some(number) if point.is_scaled() && point.data_type.is_numeric() => Value::Float(number * point.scale + point.offset),
        _ => raw,
    }
}

/// `127.0.0.1` 의 임시 포트에서 도는 라이브러리 서버. 버리면 멈춘다.
struct Backend {
    address: SocketAddr,
    space: Arc<Space>,
    tasks: [JoinHandle<()>; 2],
}

fn failed(error: String) -> String {
    format!("cannot start the OPC UA server: {error}")
}

impl Backend {
    fn build(public: SocketAddr, ctx: Context) -> Result<(Server, ServerHandle, Arc<Space>), String> {
        // 라이브러리의 기본 설정은 현재 폴더를 읽지 못하면 패닉한다
        std::env::current_dir().map_err(|error| failed(error.to_string()))?;
        // 실행 파일 아래에는 폴더를 만들 수 없으므로 어떤 경우에도 인증서가 디스크에 남지 않는다
        let nowhere = std::env::current_exe().map_err(|error| failed(error.to_string()))?.join("pki");
        let host = match public.ip() {
            IpAddr::V6(ip) => format!("[{ip}]"),
            IpAddr::V4(ip) => ip.to_string(),
        };
        let nodes = Nodes::new(ctx.clone());
        let mut builder = ServerBuilder::new()
            .without_node_managers()
            .with_node_manager(InMemoryNodeManagerBuilder::new(CoreNodeManagerBuilder))
            .with_node_manager(InMemoryNodeManagerBuilder::new(nodes.builder()))
            .application_name("FieldMock")
            .application_uri(APPLICATION_URI)
            .product_uri("urn:fieldmock")
            .create_sample_keypair(false)
            .pki_dir(nowhere)
            .host(host.clone())
            .port(public.port())
            .discovery_urls(vec![format!("opc.tcp://{host}:{}/", public.port())])
            .add_endpoint("none", ServerEndpoint::new_none("/", &[ANONYMOUS_USER_TOKEN_ID.to_string()]));
        builder.limits_mut().max_sessions = 100;
        let (server, handle) = builder.build().map_err(failed)?;
        let manager = handle
            .node_managers()
            .get_of_type::<Manager>()
            .ok_or_else(|| failed("no node manager".into()))?;
        let space = Arc::new(Space::new(ctx, nodes, manager, handle.subscriptions().clone()));
        space.refresh();
        Ok((server, handle, space))
    }

    async fn start(public: SocketAddr, ctx: Context) -> Result<Self, String> {
        let (server, handle, space) = Backend::build(public, ctx)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| failed(error.to_string()))?;
        let address = listener.local_addr().map_err(|error| failed(error.to_string()))?;
        let serving = tokio::spawn(async move {
            let _ = server.run_with(listener).await;
        });
        let sampling = tokio::spawn({
            let space = space.clone();
            async move {
                let mut tick = tokio::time::interval(Duration::from_millis(100));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    space.refresh();
                    space.sample();
                }
            }
        });
        let backend = Backend {
            address,
            space,
            tasks: [serving, sampling],
        };
        // 서버는 뜨면서 임시 포트를 자기 주소로 적는다. 클라이언트에게는 공개 포트를 알려야 한다.
        let port = &handle.info().port;
        for _ in 0..1000 {
            if port.load(Ordering::Relaxed) != 0 {
                port.store(public.port(), Ordering::Relaxed);
                return Ok(backend);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(failed("it did not become ready".into()))
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_ids_are_checked() {
        for good in ["ns=2;s=Line1.Temperature", " ns=1;i=5 ", "ns=4;s=|var|PLC.App.x;y=1"] {
            assert!(node_id(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Temperature",
            "i=2258",
            "ns=0;i=2258",
            "ns=100;i=1",
            "ns=2;s=",
            "ns=2;i=-1",
            "ns=2;i=4294967296",
            "ns=2;x=1",
            "ns=2",
        ] {
            assert!(node_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_numeric_ids_can_move() {
        assert_eq!(OpcUa.shift("ns=2;i=1001", 1).as_deref(), Some("ns=2;i=1002"));
        assert_eq!(OpcUa.shift("ns=2;i=0", -1), None);
        assert_eq!(OpcUa.shift("ns=2;i=4294967295", 1), None);
        assert_eq!(OpcUa.shift("ns=2;s=a1", 1), None);
    }
}
