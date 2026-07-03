//! The blocking `std::net` driver: the only file in this crate that touches
//! I/O. Drives [`ClientConnection`] exactly the way a future `tokio` driver
//! will — submit, flush `poll_transmit`, then `read → handle_input →
//! poll_event` until the reply arrives — so the protocol logic in
//! `connection.rs` never has to change to grow an async sibling.

use std::io::{self, Read, Write};
use std::net::TcpStream;

use tango_giop::giop;

use crate::connection::{ClientConnection, ConnectionError, Event, Reply};
use crate::ior::IiopProfile;

#[derive(Debug)]
pub enum InvokeError {
    Io(io::Error),
    Connection(ConnectionError),
    /// The peer closed the connection before our reply arrived.
    PeerClosed,
    /// The peer sent `MessageError` instead of a reply.
    MessageError,
}

impl From<io::Error> for InvokeError {
    fn from(e: io::Error) -> Self {
        InvokeError::Io(e)
    }
}

impl From<ConnectionError> for InvokeError {
    fn from(e: ConnectionError) -> Self {
        InvokeError::Connection(e)
    }
}

/// A blocking IIOP connection: a [`TcpStream`] driving a sans-io
/// [`ClientConnection`]. One request in flight at a time — `invoke` blocks
/// until its own reply arrives, fragmentation-transparent.
pub struct TcpChannel {
    stream: TcpStream,
    conn: ClientConnection,
}

impl TcpChannel {
    pub fn connect(host: &str, port: u16, version: giop::Version) -> io::Result<Self> {
        let stream = TcpStream::connect((host, port))?;
        Ok(Self {
            stream,
            conn: ClientConnection::new(version),
        })
    }

    /// Connect to the endpoint an IIOP profile names, framing requests at the
    /// version the profile advertises (mirrors real GIOP negotiation: the IOR
    /// says what the peer speaks; we speak the same on the wire).
    pub fn connect_profile(p: &IiopProfile) -> io::Result<Self> {
        let version = giop::Version {
            major: p.version.0,
            minor: p.version.1,
        };
        Self::connect(&p.host, p.port, version)
    }

    /// Invoke `operation` on `object_key` and block for its reply.
    /// `submit_request` → flush `poll_transmit` → loop { read → handle_input →
    /// poll_event } until the `Reply` with the matching `request_id` — the
    /// caller never sees fragmentation, it is fully absorbed by
    /// `ClientConnection`.
    pub fn invoke(
        &mut self,
        object_key: &[u8],
        operation: &str,
        body: &[u8],
    ) -> Result<Reply, InvokeError> {
        let request_id = self.conn.submit_request(object_key, operation, body);
        self.flush()?;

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
            let n = self.stream.read(&mut buf)?;
            if n == 0 {
                self.conn.handle_input(&[])?;
            } else {
                self.conn.handle_input(&buf[..n])?;
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        while let Some(bytes) = self.conn.poll_transmit() {
            self.stream.write_all(&bytes)?;
        }
        Ok(())
    }
}
