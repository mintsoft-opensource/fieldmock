use std::net::SocketAddr;
use std::time::Duration;

use fieldmock_core::Area;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

#[derive(Debug, PartialEq)]
pub enum Failure {
    Exception(u8),
    /// 읽는 쪽 맵의 주소가 기기에 없다. 통신 없이 값 저장소로 비교할 때 쓴다.
    Unmapped,
    Timeout,
    Io(String),
}

pub struct Client {
    address: SocketAddr,
    unit: u8,
    wait: Duration,
    stream: Option<TcpStream>,
    transaction: u16,
}

impl Client {
    pub fn new(address: SocketAddr, unit: u8, wait: Duration) -> Self {
        Client {
            address,
            unit,
            wait,
            stream: None,
            transaction: 0,
        }
    }

    pub async fn read(&mut self, area: Area, start: u16, count: u16) -> Result<Vec<u16>, Failure> {
        let function = match area {
            Area::Coil => 1,
            Area::Discrete => 2,
            Area::Holding => 3,
            Area::Input => 4,
        };
        let [a, b] = start.to_be_bytes();
        let [c, d] = count.to_be_bytes();
        let reply = self.send(&[function, a, b, c, d]).await?;
        let data = reply.get(2..).unwrap_or_default();
        let wanted = usize::from(count);
        let words: Vec<u16> = if area.is_bit() {
            (0..wanted)
                .filter_map(|bit| Some(u16::from(data.get(bit / 8)? >> (bit % 8) & 1)))
                .collect()
        } else {
            data.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
        };
        if words.len() == wanted {
            Ok(words)
        } else {
            Err(Failure::Io("the reply has the wrong length".into()))
        }
    }

    pub async fn send(&mut self, pdu: &[u8]) -> Result<Vec<u8>, Failure> {
        let result = timeout(self.wait, self.exchange(pdu)).await.unwrap_or(Err(Failure::Timeout));
        if matches!(result, Err(Failure::Timeout | Failure::Io(_))) {
            // 늦게 도착한 응답이 다음 요청의 응답으로 읽히지 않게 연결을 버린다
            self.stream = None;
        }
        result
    }

    async fn exchange(&mut self, pdu: &[u8]) -> Result<Vec<u8>, Failure> {
        let io = |error: std::io::Error| Failure::Io(error.to_string());
        if self.stream.is_none() {
            self.stream = Some(TcpStream::connect(self.address).await.map_err(io)?);
        }
        let stream = self.stream.as_mut().expect("just connected");
        self.transaction = self.transaction.wrapping_add(1);
        let id = self.transaction.to_be_bytes();
        let size = (pdu.len() as u16 + 1).to_be_bytes();
        stream
            .write_all(&[&id[..], &[0, 0], &size, &[self.unit], pdu].concat())
            .await
            .map_err(io)?;
        let mut header = [0u8; 7];
        stream.read_exact(&mut header).await.map_err(io)?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        if header[..2] != id || !(3..=254).contains(&length) {
            return Err(Failure::Io("the reply does not match the request".into()));
        }
        let mut body = vec![0; length - 1];
        stream.read_exact(&mut body).await.map_err(io)?;
        if body[0] & 0x80 != 0 {
            Err(Failure::Exception(body[1]))
        } else {
            Ok(body)
        }
    }
}
