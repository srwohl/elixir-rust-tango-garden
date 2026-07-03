//! The sans-io client connection: a GIOP request/reply state machine with no
//! I/O types anywhere. A blocking driver ([`crate::blocking`]) and a future
//! async driver both push bytes in and pull bytes/events out through the same
//! four methods, so the protocol logic is written and tested once.
//!
//! Driver loop: `submit_request` to queue work, `poll_transmit` for bytes to
//! write, `handle_input` for bytes read off the socket, `poll_event` to drain
//! completed replies. No method blocks; a read of zero bytes (peer EOF) is
//! reported to [`ClientConnection::handle_input`] as an empty slice, the
//! sans-io convention for "the peer closed the connection".

use std::collections::{HashSet, VecDeque};

use tango_cdr::{ByteOrder, CdrReader, DecodeError};
use tango_giop::fragment::{self, FragmentError, Reassembler};
use tango_giop::giop;

/// A connection-level failure: malformed framing from the peer, or a reply
/// that does not match anything we asked for. Never a panic — the connection
/// faces real network bytes, so every recoverable failure is a typed value.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionError {
    Decode(DecodeError),
    Fragment(FragmentError),
    /// A complete GIOP frame arrived whose message type a client never
    /// expects to receive (only servers see `Request`/`CancelRequest`/
    /// `LocateRequest`; `LocateReply` never occurs on the plain invoke path).
    UnexpectedMessageType(u8),
    /// A `Reply` echoed a `request_id` this connection never submitted (or
    /// already completed) — a protocol violation, not something to accept.
    UnknownRequestId(u32),
}

impl From<DecodeError> for ConnectionError {
    fn from(e: DecodeError) -> Self {
        ConnectionError::Decode(e)
    }
}

impl From<FragmentError> for ConnectionError {
    fn from(e: FragmentError) -> Self {
        ConnectionError::Fragment(e)
    }
}

/// An event the driver loop pulls out with [`ClientConnection::poll_event`].
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A complete reply to one of our requests.
    Reply(Reply),
    /// The peer closed the connection (a `CloseConnection` message, or the
    /// driver reporting a zero-byte read via `handle_input(&[])`).
    PeerClosed,
    /// The peer sent a `MessageError` — it could not parse something we sent.
    MessageError,
}

/// A complete, reassembled GIOP reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub request_id: u32,
    pub byte_order: ByteOrder,
    pub reply_status: u32,
    /// The reassembled logical message (header + reply-header + body).
    pub message: Vec<u8>,
    /// Offset of the reply body within `message`, already past the versioned
    /// reply header and any GIOP 1.2 body alignment.
    pub body_offset: usize,
}

impl Reply {
    /// A CDR reader over the reply body, positioned and ordered correctly.
    pub fn body_reader(&self) -> CdrReader<'_> {
        CdrReader {
            buf: &self.message,
            pos: self.body_offset,
            order: self.byte_order,
        }
    }
}

/// A GIOP client connection: request/reply framing, fragmentation-aware
/// reassembly, and in-flight request tracking — no I/O.
pub struct ClientConnection {
    version: giop::Version,
    next_request_id: u32,
    pending: HashSet<u32>,
    outbuf: Vec<u8>,
    inbuf: Vec<u8>,
    /// `Some` while a fragmented reply is being reassembled; `None` when the
    /// next frame in must be a fresh lead frame (a `Reassembler` completes
    /// exactly one logical message, so it cannot be reused across replies).
    reassembler: Option<Reassembler>,
    events: VecDeque<Event>,
}

impl ClientConnection {
    pub fn new(version: giop::Version) -> Self {
        Self {
            version,
            next_request_id: 1,
            pending: HashSet::new(),
            outbuf: Vec::new(),
            inbuf: Vec::new(),
            reassembler: None,
            events: VecDeque::new(),
        }
    }

    /// Queue a two-way Request frame for `operation` on `object_key`,
    /// fragmenting it (spec §15.4.9) if it exceeds
    /// [`fragment::DEFAULT_MAX_MESSAGE_SIZE`]. Multiple requests may be in
    /// flight at once; each gets a fresh `request_id`, returned so the caller
    /// can match it against the eventual [`Event::Reply`].
    pub fn submit_request(&mut self, object_key: &[u8], operation: &str, body: &[u8]) -> u32 {
        let request_id = self.next_request_id;
        self.next_request_id += 1;
        self.pending.insert(request_id);

        let logical = giop::encode_request(
            self.version,
            ByteOrder::Little,
            request_id,
            object_key,
            operation,
            |w| w.buf.extend_from_slice(body),
        );

        match fragment::fragment_message(&logical, fragment::DEFAULT_MAX_MESSAGE_SIZE) {
            Ok(frames) => frames.iter().for_each(|f| self.outbuf.extend_from_slice(f)),
            // GIOP 1.0 cannot fragment at all (spec); an oversized request on
            // that version has nowhere else to go but out whole. Every real
            // Tango request comfortably fits under the 2 MiB default anyway.
            Err(FragmentError::CannotFragment) => self.outbuf.extend_from_slice(&logical),
            Err(_) => unreachable!(
                "fragment_message has no other failure mode for a freshly-encoded message"
            ),
        }

        request_id
    }

    /// Queue an already-encoded Request frame verbatim, registering the
    /// `request_id` read back out of it (rather than assigning a fresh one)
    /// as pending. For replaying a request this connection did not itself
    /// build — e.g. a captured live frame — so its recorded reply is still
    /// accepted by the normal [`Event::Reply`] matching path.
    pub fn submit_raw_request(&mut self, frame: Vec<u8>) -> Result<u32, ConnectionError> {
        let parsed = giop::parse_request(&frame)?;
        self.pending.insert(parsed.request_id);
        self.outbuf.extend_from_slice(&frame);
        Ok(parsed.request_id)
    }

    /// Bytes to write to the socket, draining the queue. `None` = nothing
    /// pending.
    pub fn poll_transmit(&mut self) -> Option<Vec<u8>> {
        if self.outbuf.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.outbuf))
        }
    }

    /// Feed bytes read from the socket. Buffers partial frames until a whole
    /// GIOP message header + body is present, routes `Fragment` continuations
    /// through the reassembler, and enqueues completed replies as events. An
    /// empty slice is the sans-io convention for "the peer closed" (a driver's
    /// zero-byte socket read).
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

    /// Drivers loop: read → handle_input → poll_event.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn process_frame(&mut self, frame: &[u8], msg_type: u8) -> Result<(), ConnectionError> {
        match msg_type {
            giop::MSG_REPLY | giop::MSG_FRAGMENT => {
                let mut r = self.reassembler.take().unwrap_or_default();
                match r.push(frame)? {
                    Some(msg) => self.complete_reply(msg)?,
                    None => self.reassembler = Some(r),
                }
            }
            giop::MSG_MESSAGE_ERROR => self.events.push_back(Event::MessageError),
            giop::MSG_CLOSE_CONNECTION => self.events.push_back(Event::PeerClosed),
            other => return Err(ConnectionError::UnexpectedMessageType(other)),
        }
        Ok(())
    }

    fn complete_reply(&mut self, message: Vec<u8>) -> Result<(), ConnectionError> {
        let parsed = giop::parse_reply(&message)?;
        if !self.pending.remove(&parsed.request_id) {
            return Err(ConnectionError::UnknownRequestId(parsed.request_id));
        }
        self.events.push_back(Event::Reply(Reply {
            request_id: parsed.request_id,
            byte_order: parsed.header.order,
            reply_status: parsed.reply_status,
            message,
            body_offset: parsed.body_offset,
        }));
        Ok(())
    }
}
