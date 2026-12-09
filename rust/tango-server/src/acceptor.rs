//! The sans-io server connection. This parses incoming GIOP Request messages
//! and frames GIOP Replies back out.

use std::collections::VecDeque;

use tango_cdr::ByteOrder;
use tango_giop::fragment::{FragmentError, Reassembler};
use tango_giop::giop;
pub use tango_giop::Dispatch;
use tango_giop::HeaderPolicy;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionError {
    Decode(tango_cdr::DecodeError),
    Fragment(FragmentError),
    /// A complete GIOP frame arrived whose message type a server never
    /// expects on an incoming connection.
    UnexpectedMessageType(u8),
    #[cfg(feature = "giop-quic")]
    InvalidQuicHeader,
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

/// Wire details needed by the registered driver but not by the low-level API.
#[derive(Clone, Copy)]
pub(crate) struct RequestLayout {
    pub(crate) body_offset: usize,
    pub(crate) response_expected: bool,
}

pub(crate) enum Incoming {
    Request(ParsedRequest, RequestLayout),
    PeerClosed,
}

/// A GIOP server connection: request framing + fragmentation-aware reassembly,
/// no I/O. Drivers decide how to route and dispatch each request.
#[derive(Default)]
pub struct ServerConnection {
    outbuf: Vec<u8>,
    inbuf: Vec<u8>,
    reassembler: Option<Reassembler>,
    events: VecDeque<Incoming>,
    header_policy: Option<HeaderPolicy<ConnectionError>>,
}

impl ServerConnection {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(feature = "giop-quic")]
    pub(crate) fn with_header_policy(header_policy: HeaderPolicy<ConnectionError>) -> Self {
        Self {
            header_policy: Some(header_policy),
            ..Self::default()
        }
    }

    #[cfg(feature = "giop-quic")]
    pub(crate) fn has_partial_input(&self) -> bool {
        !self.inbuf.is_empty()
    }

    /// Feed bytes read from the socket. An empty slice is the sans-io
    /// convention for "the peer closed" (a driver's zero-byte socket read).
    /// Loops because more than one complete frame may already be buffered
    /// (a client that pipelines requests ahead of their replies).
    pub fn handle_input(&mut self, bytes: &[u8]) -> Result<(), ConnectionError> {
        if bytes.is_empty() {
            self.events.push_back(Incoming::PeerClosed);
            return Ok(());
        }
        self.inbuf.extend_from_slice(bytes);

        loop {
            if self.inbuf.len() < giop::MSG_HEADER_SIZE {
                return Ok(());
            }
            let header = giop::parse_message_header(&self.inbuf)?;
            if let Some(validate) = self.header_policy {
                validate(&header)?;
            }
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
            giop::MSG_CLOSE_CONNECTION => self.events.push_back(Incoming::PeerClosed),
            other => return Err(ConnectionError::UnexpectedMessageType(other)),
        }
        Ok(())
    }

    fn complete_request(&mut self, msg: Vec<u8>) -> Result<(), ConnectionError> {
        let parsed = giop::parse_request(&msg)?;
        self.events.push_back(Incoming::Request(
            ParsedRequest {
                meta: RequestMeta {
                    request_id: parsed.request_id,
                    version: parsed.header.version,
                    order: parsed.header.order,
                },
                object_key: parsed.object_key,
                operation: parsed.operation,
                // A bodyless GIOP 1.2 request need not pad its header to 8 bytes.
                body: msg.get(parsed.body_offset..).unwrap_or_default().to_vec(),
            },
            RequestLayout {
                body_offset: parsed.body_offset,
                response_expected: parsed.response_expected,
            },
        ));
        Ok(())
    }

    /// Read -> handle_input -> poll_event -> dispatch -> submit_reply
    pub fn poll_event(&mut self) -> Option<Event> {
        self.poll_incoming().map(|incoming| match incoming {
            Incoming::Request(request, _) => Event::Request(request),
            Incoming::PeerClosed => Event::PeerClosed,
        })
    }

    pub(crate) fn poll_incoming(&mut self) -> Option<Incoming> {
        self.events.pop_front()
    }

    pub fn submit_reply(&mut self, meta: RequestMeta, dispatch: &Dispatch) {
        if let Some(bytes) =
            giop::frame_dispatch(meta.version, meta.order, meta.request_id, dispatch)
        {
            self.outbuf.extend_from_slice(&bytes);
        }
    }

    pub(crate) fn submit_system_exception(&mut self, meta: RequestMeta, repository_id: &str) {
        let bytes = giop::encode_reply(
            meta.version,
            meta.order,
            meta.request_id,
            giop::SYSTEM_EXCEPTION,
            |w| {
                w.string(repository_id);
                w.u32(0); // minor code
                w.u32(1); // COMPLETED_NO: dispatch did not invoke the device
            },
        );
        self.outbuf.extend_from_slice(&bytes);
    }

    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.outbuf.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.outbuf))
        }
    }
}
