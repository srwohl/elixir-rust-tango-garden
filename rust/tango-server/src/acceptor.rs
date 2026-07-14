//! The sans-io server connection. This parses incoming GIOP Request messages
//! and frames GIOP Replies back out.

use std::collections::VecDeque;

use tango_cdr::ByteOrder;
use tango_giop::fragment::{FragmentError, Reassembler};
use tango_giop::giop;
pub use tango_giop::Dispatch;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionError {
    Decode(tango_cdr::DecodeError),
    Fragment(FragmentError),
    /// A complete GIOP frame arrived whose message type a server never
    /// expects on an incoming connection.
    UnexpectedMessageType(u8),
}

impl From<tango_cdr::DecodeError> for ConnectionError {
    fn from(e: tango_cdr::DecodeError) -> Self {
        ConnectionError::Decode(e)
    }
}

impl From<FragmentError> for ConnectionError {
    fn from(e: FragmentError) -> Self {
        ConnectionError::Fragment(e)
    }
}

/// Enough of the original request's framing to encode a matching reply,
/// carried alongside the parsed request so `submit_reply` needs no
/// per-request state of its own.
#[derive(Debug, Clone, Copy)]
pub struct RequestMeta {
    pub request_id: u32,
    pub version: giop::Version,
    pub order: ByteOrder,
}

/// A complete GIOP request ready for dispatch.
#[derive(Debug, Clone)]
pub struct ParsedRequest {
    pub meta: RequestMeta,
    pub object_key: Vec<u8>,
    pub operation: String,
    pub body: Vec<u8>,
}

/// An event the driver loop pulls out with [`ServerConnection::poll_event`].
pub enum Event {
    Request(ParsedRequest),
    /// The peer closed the connection (a zero-byte `handle_input` read).
    PeerClosed,
}

/// A GIOP server connection: request framing + fragmentation-aware
/// reassembly, no I/O. `object_key` could route across multiple devices but
/// doesn't yet — real routing arrives with `registry.rs` (S4).
pub struct ServerConnection {
    outbuf: Vec<u8>,
    inbuf: Vec<u8>,
    reassembler: Option<Reassembler>,
    events: VecDeque<Event>,
}

impl ServerConnection {
    pub fn new() -> Self {
        Self {
            outbuf: Vec::new(),
            inbuf: Vec::new(),
            reassembler: None,
            events: VecDeque::new(),
        }
    }

    /// Feed bytes read from the socket. An empty slice is the sans-io
    /// convention for "the peer closed" (a driver's zero-byte socket read).
    /// Loops because more than one complete frame may already be buffered
    /// (a client that pipelines requests ahead of their replies).
    pub fn handle_input(&mut self, bytes: &[u8]) -> Result<(), ConnectionError> {
        if bytes.is_empty() {
            self.events.push_back(Event::PeerClosed);
            return Ok(());
        }
        self.inbuf.extend_from_slice(bytes);

        loop {
            if self.inbuf.len() < giop::MSG_HEADER_SIZE {
                return Ok(());
            }
            let header = giop::parse_message_header(&self.inbuf)?;
            let total = giop::MSG_HEADER_SIZE + header.size as usize;
            if self.inbuf.len() < total {
                return Ok(());
            }

            let frame: Vec<u8> = self.inbuf.drain(..total).collect();
            self.process_frame(&frame, header.msg_type)?;
        }
    }

    fn process_frame(&mut self, frame: &[u8], msg_type: u8) -> Result<(), ConnectionError> {
        match msg_type {
            giop::MSG_REQUEST | giop::MSG_FRAGMENT => {
                let mut r = self.reassembler.take().unwrap_or_default();
                match r.push(frame)? {
                    Some(msg) => self.complete_request(msg)?,
                    None => self.reassembler = Some(r),
                }
            }
            giop::MSG_CLOSE_CONNECTION => self.events.push_back(Event::PeerClosed),
            other => return Err(ConnectionError::UnexpectedMessageType(other)),
        }
        Ok(())
    }

    fn complete_request(&mut self, msg: Vec<u8>) -> Result<(), ConnectionError> {
        let parsed = giop::parse_request(&msg)?;
        self.events.push_back(Event::Request(ParsedRequest {
            meta: RequestMeta {
                request_id: parsed.request_id,
                version: parsed.header.version,
                order: parsed.header.order,
            },
            object_key: parsed.object_key,
            operation: parsed.operation,
            body: msg[parsed.body_offset..].to_vec(),
        }));
        Ok(())
    }

    /// Read -> handle_input -> poll_event -> dispatch -> submit_reply
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    pub fn submit_reply(&mut self, meta: RequestMeta, dispatch: &Dispatch) {
        if let Some(bytes) = giop::frame_dispatch(meta.version, meta.order, meta.request_id, dispatch) {
            self.outbuf.extend_from_slice(&bytes);
        }
    }

    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.outbuf.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.outbuf))
        }
    }
}