//! HTTP/1.1 서버. `http` 와 `mtconnect` 가 함께 쓴다.

use std::io::Result;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, Uri, header};
use axum::response::Response;
use axum::serve::Listener;
use tokio::io::DuplexStream;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::timeout;

use crate::fault::{Act, Want};
use crate::protocol::{Context, Record, Running, transport};

const MAX_BODY: usize = 64 * 1024;
const BODY_WITHIN: Duration = Duration::from_secs(30);

pub struct Call {
    pub method: Method,
    /// 퍼센트 인코딩을 푼 경로
    pub path: String,
    pub query: String,
    pub body: Bytes,
    /// 다른 사이트의 웹 페이지가 보냈을 수 없는 요청인지. 쓰기는 이것이 참일 때만 받는다.
    pub trusted: bool,
}

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    /// 405 에 붙이는 `Allow`
    pub allow: &'static str,
}

/// `answer` 는 기다리지 않는 함수다. 요청과 응답은 프레임 로그에 남는다.
pub async fn listen<F>(ctx: Context, address: SocketAddr, answer: F) -> std::result::Result<Running, String>
where
    F: Fn(&Call) -> Reply + Send + Sync + 'static,
{
    let answer = Arc::new(answer);
    transport::listen(address, move |stream, peer| {
        let (ctx, answer) = (ctx.clone(), answer.clone());
        let cut = Arc::new(Notify::new());
        let cutting = cut.clone();
        let app = Router::new().fallback(move |request: Request| async move { handle(&ctx, peer, request, &*answer, &cutting).await });
        serve(stream, peer, app, cut)
    })
    .await
}

/// axum 은 접속을 따로 떼어 돌리므로 멈출 수 없다. 그 앞에 파이프를 두면 이 태스크가 끝날 때 접속도 끝난다.
async fn serve(mut stream: TcpStream, peer: SocketAddr, app: Router, cut: Arc<Notify>) -> Result<()> {
    let (mut near, far) = tokio::io::duplex(64 * 1024);
    let one = One(Some(far), peer);
    tokio::select! {
        copied = tokio::io::copy_bidirectional(&mut stream, &mut near) => copied.map(|_| ()),
        served = async { axum::serve(one, app).await } => served,
        () = cut.notified() => Ok(()),
    }
}

/// 접속 하나만 내주는 리스너
struct One(Option<DuplexStream>, SocketAddr);

impl Listener for One {
    type Io = DuplexStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (DuplexStream, SocketAddr) {
        match self.0.take() {
            Some(stream) => (stream, self.1),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.1)
    }
}

async fn handle(ctx: &Context, peer: SocketAddr, request: Request, answer: &(impl Fn(&Call) -> Reply + ?Sized), cut: &Notify) -> Response {
    let (head, body) = request.into_parts();
    let mut raw = format!("{} {} {:?}\r\n", head.method, head.uri, head.version).into_bytes();
    for (name, value) in &head.headers {
        raw.extend([name.as_str().as_bytes(), b": ", value.as_bytes(), b"\r\n"].concat());
    }
    raw.extend(b"\r\n");
    let plain = |status, text: &str| Reply {
        status,
        content_type: "text/plain; charset=utf-8",
        body: text.into(),
        allow: "",
    };
    let want = if matches!(head.method, Method::GET | Method::HEAD) {
        Want::Read
    } else {
        Want::Write
    };
    let act = ctx.act(|_| true, want);
    let reply = match (timeout(BODY_WITHIN, to_bytes(body, MAX_BODY)).await, decode(head.uri.path())) {
        (Err(_), _) => plain(408, "the request body did not arrive in time"),
        (Ok(Err(_)), _) => plain(413, "the request body is broken or larger than 64 KiB"),
        (_, None) => plain(400, "the path is not valid percent-encoded UTF-8"),
        (Ok(Ok(body)), Some(path)) => {
            raw.extend_from_slice(&body);
            if act.rejects() {
                plain(500, "the device has a fault")
            } else {
                answer(&Call {
                    trusted: is_trusted(&head.uri, &head.headers),
                    method: head.method.clone(),
                    path,
                    query: head.uri.query().unwrap_or_default().into(),
                    body,
                })
            }
        }
    };
    let mut response = Response::builder()
        .status(reply.status)
        .header(header::CONTENT_TYPE, reply.content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if !reply.allow.is_empty() {
        response = response.header(header::ALLOW, reply.allow);
    }
    let shown = format!(
        "HTTP/1.1 {}\r\ncontent-type: {}\r\n\r\n{}",
        reply.status, reply.content_type, reply.body
    );
    ctx.log(Record {
        peer: peer.to_string(),
        device: ctx.only(|device, _| device.id.clone()),
        request: &raw,
        response: Some(shown.as_bytes()),
        summary: format!("{} {} → {}", head.method, head.uri, reply.status),
        act,
        ..Record::default()
    });
    match act {
        // 답을 기다리는 쪽이 접속을 끊으면 이 일도 함께 버려진다
        Act::Silent => std::future::pending().await,
        Act::Close => {
            cut.notify_one();
            std::future::pending().await
        }
        Act::Delay(wait) => tokio::time::sleep(wait).await,
        Act::Pass | Act::Refuse(_) => {}
    }
    response.body(Body::from(reply.body)).unwrap_or_default()
}

/// 브라우저가 다른 사이트를 대신해 보낸 요청을 걸러 낸다.
/// DNS 를 바꿔치기한 페이지는 `Host` 에 자기 이름이, 다른 사이트의 페이지는 `Origin` 에 자기 주소가 남는다.
fn is_trusted(uri: &Uri, headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let (Some(host), None) = (hosts.next().and_then(|host| host.to_str().ok()), hosts.next()) else {
        return false;
    };
    let same = |origin: &str| {
        origin
            .split_once("://")
            .is_some_and(|(scheme, rest)| scheme == "http" && rest.eq_ignore_ascii_case(host))
    };
    names_an_address(host)
        && uri.authority().is_none_or(|authority| names_an_address(authority.as_str()))
        && headers.get_all(header::ORIGIN).iter().all(|origin| origin.to_str().is_ok_and(same))
}

/// `localhost` 나 IP 주소(와 포트)인지
fn names_an_address(host: &str) -> bool {
    if host.parse::<SocketAddr>().is_ok() || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return inner.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6());
    }
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    name.eq_ignore_ascii_case("localhost") && port.parse::<u16>().is_ok()
}

fn decode(path: &str) -> Option<String> {
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        out.push(if byte == b'%' {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            (digit(bytes.next()?)? * 16 + digit(bytes.next()?)?) as u8
        } else {
            byte
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted(uri: &str, headers: &[(&'static str, &str)]) -> bool {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        is_trusted(&uri.parse().unwrap(), &map)
    }

    #[test]
    fn only_requests_that_no_foreign_page_can_send_are_trusted() {
        for host in [
            "localhost",
            "LOCALHOST:8080",
            "127.0.0.1:8080",
            "192.168.0.7",
            "[::1]",
            "[::1]:8080",
        ] {
            assert!(trusted("/a", &[("host", host)]), "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:8080",
            "localhost.evil.example",
            "127.0.0.1.evil.example",
            "localhost@evil.example",
            "localhost:x",
            "localhost.",
            "2130706433",
            "::1",
            "",
        ] {
            assert!(!trusted("/a", &[("host", host)]), "{host}");
        }
        assert!(!trusted("/a", &[]));
        assert!(!trusted("/a", &[("host", "localhost"), ("host", "evil.example")]));
        assert!(!trusted("http://evil.example/a", &[("host", "localhost")]));
        let origin = |origin| trusted("/a", &[("host", "localhost:8080"), ("origin", origin)]);
        assert!(origin("http://localhost:8080"));
        for foreign in [
            "null",
            "http://evil.example",
            "http://localhost:3000",
            "https://localhost:8080",
            "http://127.0.0.1:8080",
            "",
        ] {
            assert!(!origin(foreign), "{foreign}");
        }
    }

    #[test]
    fn paths_are_percent_decoded() {
        assert_eq!(decode("/a%20b/%EC%98%A8"), Some("/a b/온".into()));
        for bad in ["/%", "/%2", "/%zz", "/%ff", "/%+1"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
