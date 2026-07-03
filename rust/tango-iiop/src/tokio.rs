//! The `tokio` async driver: the same [`ClientConnection`] sans-io core,
//! driven by an `AsyncTcpChannel` instead of the blocking `TcpChannel` in
//! [`crate::blocking`]. Same loop, same four methods
//! (`submit_request` / `poll_transmit` / `handle_input` / `poll_event`) —
//! only the I/O calls grow an `.await`, so the protocol logic in
//! `connection.rs` needed no changes to gain this sibling.

use tokio::io::{self, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use tango_giop::giop;

use crate::blocking::InvokeError;
use crate::connection::{ClientConnection, Event, Reply};
use crate::ior::IiopProfile;

/// An async IIOP connection: a tokio [`TcpStream`] driving a sans-io
/// [`ClientConnection`]. One request in flight at a time — `invoke` awaits
/// until its own reply arrives, fragmentation-transparent.
pub struct AsyncTcpChannel {
    stream: TcpStream,
    conn: ClientConnection,
}

impl AsyncTcpChannel {
    pub async fn connect(host: &str, port: u16, version: giop::Version) -> io::Result<Self> {
        let stream = TcpStream::connect((host, port)).await?;
        Ok(Self {
            stream,
            conn: ClientConnection::new(version),
        })
    }

    /// Connect to the endpoint an IIOP profile names, framing requests at the
    /// version the profile advertises — same negotiation as
    /// [`crate::blocking::TcpChannel::connect_profile`].
    pub async fn connect_profile(p: &IiopProfile) -> io::Result<Self> {
        let version = giop::Version {
            major: p.version.0,
            minor: p.version.1,
        };
        Self::connect(&p.host, p.port, version).await
    }

    /// Invoke `operation` on `object_key` and await its reply.
    /// `submit_request` → flush `poll_transmit` → loop { read → handle_input →
    /// poll_event } until the `Reply` with the matching `request_id` — the
    /// caller never sees fragmentation, it is fully absorbed by
    /// `ClientConnection`.
    pub async fn invoke(
        &mut self,
        object_key: &[u8],
        operation: &str,
        body: &[u8],
    ) -> Result<Reply, InvokeError> {
        let request_id = self.conn.submit_request(object_key, operation, body);
        self.flush().await?;

        let mut buf = [0u8; 64 * 1024];
        loop {
            while let Some(event) = self.conn.poll_event() {
                match event {
                    Event::Reply(reply) if reply.request_id == request_id => return Ok(reply),
                    // Not the reply we are waiting on — cannot happen with a
                    // single in-flight `invoke`, but ignoring rather than
                    // panicking keeps this robust if that ever changes.
                    Event::Reply(_) => continue,
                    Event::PeerClosed => return Err(InvokeError::PeerClosed),
                    Event::MessageError => return Err(InvokeError::MessageError),
                }
            }
            let n = self.stream.read(&mut buf).await?;
            if n == 0 {
                self.conn.handle_input(&[])?;
            } else {
                self.conn.handle_input(&buf[..n])?;
            }
        }
    }

    async fn flush(&mut self) -> io::Result<()> {
        while let Some(bytes) = self.conn.poll_transmit() {
            self.stream.write_all(&bytes).await?;
        }
        Ok(())
    }
}
