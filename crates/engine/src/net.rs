use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};

use crate::engine::Shared;
use crate::frames::{Frame, hex, summary};
use crate::modbus;

const MAX_CONNECTIONS: usize = 256;

pub struct Listener(JoinHandle<()>);

impl Listener {
    pub async fn start(address: SocketAddr, shared: Arc<Shared>) -> Result<Self, String> {
        let listener = TcpListener::bind(address).await.map_err(|error| match error.kind() {
            std::io::ErrorKind::AddrInUse => format!("port {} is already in use by another program", address.port()),
            std::io::ErrorKind::PermissionDenied => format!(
                "port {} needs administrator rights; use a port above 1023 such as 5020",
                address.port()
            ),
            std::io::ErrorKind::AddrNotAvailable => format!("this computer has no address {}", address.ip()),
            _ => format!("cannot open {address}: {error}"),
        })?;
        Ok(Listener(tokio::spawn(accept(listener, address, shared))))
    }

    /// 포트가 실제로 닫힐 때까지 기다린다.
    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn accept(listener: TcpListener, address: SocketAddr, shared: Arc<Shared>) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                    let shared = shared.clone();
                    connections.spawn(async move {
                        let _slot = slot;
                        let _ = stream.set_nodelay(true);
                        let _ = serve(stream, address, peer, &shared).await;
                    });
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn serve(mut stream: TcpStream, listener: SocketAddr, peer: SocketAddr, shared: &Shared) -> std::io::Result<()> {
    let mut header = [0u8; 7];
    let mut pdu = Vec::with_capacity(253);
    loop {
        stream.read_exact(&mut header).await?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        let mut frame = Frame {
            seq: 0,
            time: 0,
            peer: peer.to_string(),
            listener: listener.to_string(),
            unit: header[6],
            device: None,
            request: hex(&header),
            response: None,
            summary: String::new(),
            exception: None,
            problem: None,
        };
        if header[2..4] != [0, 0] || !(2..=254).contains(&length) {
            frame.problem = Some("malformed");
            shared.state().frames.push(frame);
            return Ok(());
        }
        pdu.resize(length - 1, 0);
        stream.read_exact(&mut pdu).await?;
        frame.request = hex(&[&header[..], &pdu].concat());
        frame.summary = summary(&pdu);
        let reply = {
            let mut state = shared.state();
            let reply = state.bank_at(listener, header[6]).map(|(id, bank)| {
                let (body, exception) = modbus::handle(bank, &pdu);
                let size = (body.len() as u16 + 1).to_be_bytes();
                frame.device = Some(id);
                frame.exception = exception;
                [&header[..4], &size, &header[6..], &body].concat()
            });
            frame.response = reply.as_deref().map(hex);
            frame.problem = reply.is_none().then_some("unknownUnit");
            state.frames.push(frame);
            reply
        };
        if let Some(reply) = reply {
            stream.write_all(&reply).await?;
        }
    }
}
