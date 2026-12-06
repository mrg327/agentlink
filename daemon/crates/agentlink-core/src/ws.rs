//! WebSocket transport for the simulator: binary frames, one envelope each.
//! Bound to loopback only (PROTOCOL §8.4): a link on it is trusted because it is local, so an
//! address that is not loopback is refused at bind.

use crate::transport::{Link, Transport};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub struct WsTransport {
    listener: TcpListener,
}

impl WsTransport {
    /// Listens on `addr`, which must resolve to loopback addresses only.
    pub async fn bind(addr: &str) -> Result<Self> {
        let resolved: Vec<SocketAddr> = tokio::net::lookup_host(addr)
            .await
            .with_context(|| format!("resolving {addr}"))?
            .collect();
        if let Some(open) = resolved.iter().find(|a| !a.ip().is_loopback()) {
            bail!(
                "refusing to serve the WebSocket transport on {addr} ({open}): it is trusted as \
                 local, so it binds only to loopback (PROTOCOL.md §8.4); use 127.0.0.1:PORT"
            );
        }
        let listener = TcpListener::bind(resolved.as_slice())
            .await
            .with_context(|| format!("binding {addr}"))?;
        Ok(WsTransport { listener })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }
}

#[async_trait]
impl Transport for WsTransport {
    fn name(&self) -> &'static str {
        "ws"
    }

    async fn accept(&mut self) -> Result<Box<dyn Link>> {
        loop {
            let (tcp, peer) = self.listener.accept().await?;
            match tokio::time::timeout(Duration::from_secs(5), tokio_tungstenite::accept_async(tcp))
                .await
            {
                Ok(Ok(ws)) => {
                    return Ok(Box::new(WsLink {
                        ws,
                        peer: peer.to_string(),
                    }))
                }
                Ok(Err(e)) => tracing::warn!("ws handshake from {peer} failed: {e}"),
                Err(_) => tracing::warn!("ws handshake from {peer} timed out"),
            }
        }
    }
}

struct WsLink {
    ws: WebSocketStream<TcpStream>,
    peer: String,
}

#[async_trait]
impl Link for WsLink {
    fn peer(&self) -> String {
        format!("ws://{}", self.peer)
    }

    async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        self.ws.send(Message::Binary(frame.into())).await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            match self.ws.next().await {
                None | Some(Ok(Message::Close(_))) => return Ok(None),
                Some(Ok(Message::Binary(b))) => return Ok(Some(b.to_vec())),
                Some(Ok(_)) => continue, // ping/pong are answered by tungstenite; text is not protocol
                Some(Err(e)) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WsTransport;

    #[tokio::test]
    async fn binds_loopback_and_refuses_any_other_address() {
        let ws = WsTransport::bind("127.0.0.1:0").await.unwrap();
        assert!(ws.local_addr().unwrap().ip().is_loopback());
        for addr in ["0.0.0.0:0", "[::]:0"] {
            let Err(e) = WsTransport::bind(addr).await else {
                panic!("{addr} was bound")
            };
            let msg = format!("{e:#}");
            assert!(msg.contains("PROTOCOL.md §8.4"), "{addr}: {msg}");
        }
    }
}
