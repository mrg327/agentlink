//! Device transports. One `Link` carries whole envelopes (one frame = one envelope);
//! fragmentation/COBS framing belongs to the concrete transport.

use async_trait::async_trait;

/// A source of device links: USB, BLE, WebSocket.
#[async_trait]
pub trait Transport: Send {
    /// A short name for logs and the trace (`usb`, `ble`, `ws`).
    fn name(&self) -> &'static str;

    /// Waits for the next device connection.
    async fn accept(&mut self) -> anyhow::Result<Box<dyn Link>>;
}

/// One device connection that carries whole frames.
#[async_trait]
pub trait Link: Send {
    /// Human-readable peer description for logs.
    fn peer(&self) -> String;

    /// Sends one frame.
    async fn send(&mut self, frame: Vec<u8>) -> anyhow::Result<()>;

    /// Next frame, or `None` when the peer closed. Must be cancel-safe (used in `select!`).
    async fn recv(&mut self) -> anyhow::Result<Option<Vec<u8>>>;

    /// The device said hello (its `uid` in hex) and was admitted: the link is authenticated and
    /// trusted. A transport that connects on its own remembers the device here (BLE: ble/known.rs).
    fn served(&mut self, _uid: &str) {}
}
