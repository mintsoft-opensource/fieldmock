//! 소켓을 뒤에서 도는 태스크가 가질 때, 클라이언트와 그 태스크를 잇는 파이프에 길이를 붙인 바이트 묶음을 주고받는다.

use std::io::Result;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn write(pipe: &mut (impl AsyncWrite + Unpin), chunk: &[u8]) -> Result<()> {
    pipe.write_u32(chunk.len() as u32).await?;
    pipe.write_all(chunk).await
}

pub async fn read(pipe: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut chunk = vec![0; pipe.read_u32().await? as usize];
    pipe.read_exact(&mut chunk).await?;
    Ok(chunk)
}
