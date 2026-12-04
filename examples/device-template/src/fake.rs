//! A fake transport: links made in memory, so the template runs and tests with no hardware.
//!
//! Replace it with your device's own transport (a serial port, BLE, a socket): anything that
//! hands core whole frames, one CBOR envelope each, through [`Transport`] and [`Link`].

use agentlink_core::{Link, Transport};
use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;

/// The transport's name, as core's trace and `agentlink status` show it.
pub const NAME: &str = "fake";

/// A transport whose links come from [`Plug::connect`].
#[derive(Debug)]
pub struct FakeTransport {
    links: mpsc::UnboundedReceiver<FakeLink>,
}

/// Opens links on a [`FakeTransport`]: what plugging a device in would do.
#[derive(Debug, Clone)]
pub struct Plug {
    links: mpsc::UnboundedSender<FakeLink>,
}

/// A fake transport and the plug that opens links on it.
pub fn transport() -> (FakeTransport, Plug) {
    let (tx, rx) = mpsc::unbounded_channel();
    (FakeTransport { links: rx }, Plug { links: tx })
}

impl Plug {
    /// Opens a link and returns the device's end of it.
    ///
    /// # Errors
    ///
    /// When the transport is gone (the daemon stopped).
    pub fn connect(&self) -> Result<FakeDevice> {
        let (to_core, from_device) = mpsc::unbounded_channel();
        let (to_device, from_core) = mpsc::unbounded_channel();
        self.links
            .send(FakeLink {
                rx: from_device,
                tx: to_device,
            })
            .map_err(|_closed| anyhow::anyhow!("the fake transport is closed"))?;
        Ok(FakeDevice {
            tx: to_core,
            rx: from_core,
        })
    }
}

#[async_trait]
impl Transport for FakeTransport {
    fn name(&self) -> &'static str {
        NAME
    }

    async fn accept(&mut self) -> Result<Box<dyn Link>> {
        match self.links.recv().await {
            Some(link) => Ok(Box::new(link)),
            // No plug left: no link will ever come, so wait like a port with nothing in it.
            None => std::future::pending().await,
        }
    }
}

/// Core's end of a fake link.
#[derive(Debug)]
pub struct FakeLink {
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
}

#[async_trait]
impl Link for FakeLink {
    fn peer(&self) -> String {
        "fake device".into()
    }

    async fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        self.tx
            .send(frame)
            .map_err(|_closed| anyhow::anyhow!("the fake device hung up"))
    }

    async fn recv(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.rx.recv().await)
    }
}

/// The device's end of a fake link: frames to and from core.
#[derive(Debug)]
pub struct FakeDevice {
    /// Frames the device sends (CBOR envelopes).
    pub tx: mpsc::UnboundedSender<Vec<u8>>,
    /// Frames core sends the device.
    pub rx: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl FakeLink {
    /// A link and the device's end of it, for serving one link directly with `Core::serve`.
    pub fn pair() -> (FakeLink, FakeDevice) {
        let (to_core, from_device) = mpsc::unbounded_channel();
        let (to_device, from_core) = mpsc::unbounded_channel();
        (
            FakeLink {
                rx: from_device,
                tx: to_device,
            },
            FakeDevice {
                tx: to_core,
                rx: from_core,
            },
        )
    }
}
