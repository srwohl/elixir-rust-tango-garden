//! GIOP message fragmentation (spec §15.4.9) — splitting and reassembling large
//! GIOP messages across `Fragment` frames.
//!
//! This is hand-written transport logic (no IR-derived content), sitting above
//! the generated framing in [`crate::giop`]. It is the piece that makes large
//! payloads correct: omniORB (and thus cppTango) splits any GIOP message whose
//! size exceeds `giopMaxMsgSize` (default **2 MiB**) into a lead frame plus
//! `Fragment` continuations, so a client reading a big image attribute *must*
//! reassemble them, and a server returning one *must* emit them.
//!
//! Wire shape (spec §15.4.9):
//!
//!   * every frame but the last carries the **more-fragments** flag bit
//!     ([`giop::FRAGMENT_BIT`]); the last clears it;
//!   * a `Fragment` frame's body, in **GIOP 1.2**, begins with a
//!     `FragmentHeader { unsigned long request_id }` (4 bytes) tying it to the
//!     original request; in **GIOP 1.1** there is no such prefix (so only one
//!     fragmented message may be in flight per connection);
//!   * **GIOP 1.0 cannot fragment** at all;
//!   * every frame's body except the last is a multiple of 8 octets, so simply
//!     concatenating the body payloads reproduces the exact CDR stream the sender
//!     encoded — which is why a reassembled message decodes with
//!     [`giop::ParsedReply::body_reader`] unchanged.

use crate::cdr::{ByteOrder, DecodeError};
use crate::giop::{self, MessageHeader, Version};

/// omniORB's historical default `giopMaxMsgSize` (2 MiB). A peer may raise or
/// lower it; this is only a sensible default for [`fragment_message`], not an
/// authoritative limit.
pub const DEFAULT_MAX_MESSAGE_SIZE: usize = 2 * 1024 * 1024;

/// A fragmentation / reassembly failure (distinct from a CDR [`DecodeError`],
/// which it wraps for the header-parse cases).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FragmentError {
    /// A frame's GIOP header failed to parse, or a frame was too short.
    Decode(DecodeError),
    /// The message exceeds `max_message_size` but its GIOP version (1.0) cannot
    /// fragment.
    CannotFragment,
    /// `max_message_size` leaves no room for a whole-octet-of-8 body chunk after
    /// the frame overhead.
    MaxSizeTooSmall { max: usize },
    /// Reassembly was handed no frames.
    NoFrames,
    /// A continuation frame was not a `Fragment` message.
    ExpectedFragment { got: u8 },
    /// The first frame was itself a `Fragment` (no lead Request/Reply).
    ExpectedLeadFrame,
    /// Frames disagreed on GIOP version or byte order.
    VersionMismatch,
    /// A GIOP 1.2 `Fragment`'s `request_id` did not match the lead frame's.
    RequestIdMismatch { expected: u32, got: u32 },
    /// The more-fragments flag was set where it should be clear, or vice-versa
    /// (a truncated or malformed fragment sequence).
    FragmentBitMismatch,
    /// A frame arrived after the sequence had already completed.
    AlreadyComplete,
}

impl From<DecodeError> for FragmentError {
    fn from(e: DecodeError) -> Self {
        FragmentError::Decode(e)
    }
}

/// True for GIOP >= 1.2 (the version at which `Fragment` frames carry a
/// `request_id` and fragmentation is allowed for all message types).
fn is_1_2(v: Version) -> bool {
    v.major > 1 || (v.major == 1 && v.minor >= 2)
}

/// True for GIOP >= 1.1 (the first version that supports fragmentation).
fn supports_fragments(v: Version) -> bool {
    v.major > 1 || (v.major == 1 && v.minor >= 1)
}

fn u32_bytes(v: u32, order: ByteOrder) -> [u8; 4] {
    match order {
        ByteOrder::Little => v.to_le_bytes(),
        ByteOrder::Big => v.to_be_bytes(),
    }
}

fn read_u32(buf: &[u8], off: usize, order: ByteOrder) -> Result<u32, FragmentError> {
    let end = off
        .checked_add(4)
        .filter(|e| *e <= buf.len())
        .ok_or(FragmentError::Decode(DecodeError::Truncated {
            needed: 4,
            have: buf.len().saturating_sub(off),
        }))?;
    let a: [u8; 4] = buf[off..end].try_into().unwrap();
    Ok(match order {
        ByteOrder::Little => u32::from_le_bytes(a),
        ByteOrder::Big => u32::from_be_bytes(a),
    })
}

/// Build a 12-byte GIOP message header.
fn message_header(
    version: Version,
    flags: u8,
    msg_type: u8,
    size: u32,
    order: ByteOrder,
) -> [u8; 12] {
    let mut h = [0u8; 12];
    h[0..4].copy_from_slice(&giop::MAGIC);
    h[4] = version.major;
    h[5] = version.minor;
    h[6] = flags;
    h[7] = msg_type;
    h[8..12].copy_from_slice(&u32_bytes(size, order));
    h
}

/// Split a complete logical GIOP message into the wire frames to send, honouring
/// `max_message_size` (the largest single frame, header included). Returns a
/// single-element `Vec` (the message unchanged) when it already fits.
///
/// The lead frame keeps the original message type with the more-fragments bit
/// set; the rest are `Fragment` messages (GIOP 1.2 prefixes each with the
/// message's `request_id`). Every frame but the last carries a body that is a
/// multiple of 8 octets, as the spec requires.
///
/// # Errors
/// [`FragmentError::CannotFragment`] for an oversized GIOP 1.0 message, and
/// [`FragmentError::MaxSizeTooSmall`] if a frame cannot hold ≥ 8 body octets.
pub fn fragment_message(
    logical: &[u8],
    max_message_size: usize,
) -> Result<Vec<Vec<u8>>, FragmentError> {
    let head = giop::parse_message_header(logical)?;

    if logical.len() <= max_message_size {
        return Ok(vec![logical.to_vec()]);
    }
    if !supports_fragments(head.version) {
        return Err(FragmentError::CannotFragment);
    }

    let order = head.order;
    let frag_header_len = if is_1_2(head.version) { 4 } else { 0 };
    let body = &logical[giop::MSG_HEADER_SIZE..];

    // The spec rule is on `message_size` (the octet count *after* the 12-byte
    // header): every frame that keeps the more-fragments bit must have a
    // `message_size` that is a multiple of 8. In GIOP 1.2 that count *includes*
    // the 4-byte `FragmentHeader`, so the largest legal non-final message body is
    // `round8(max - 12)`, and a continuation's data payload is that minus the
    // fragment-header overhead.
    let round8 = |n: usize| n & !7usize;
    let msg_size_cap = round8(max_message_size.saturating_sub(giop::MSG_HEADER_SIZE));
    let lead_cap = msg_size_cap; // lead frame has no fragment header
    let cont_cap = msg_size_cap.saturating_sub(frag_header_len); // continuation data payload
    if msg_size_cap == 0 || cont_cap == 0 {
        return Err(FragmentError::MaxSizeTooSmall {
            max: max_message_size,
        });
    }

    // GIOP 1.2 `Fragment` frames echo the message's request_id (the first u32 of
    // a 1.2 Request/Reply header body).
    let request_id = if frag_header_len == 4 {
        Some(read_u32(body, 0, order)?)
    } else {
        None
    };

    let mut frames = Vec::new();

    // Lead frame: original type, more-fragments set, first `lead_cap` body octets.
    let lead_chunk = &body[..lead_cap];
    let mut lead = Vec::with_capacity(giop::MSG_HEADER_SIZE + lead_chunk.len());
    lead.extend_from_slice(&message_header(
        head.version,
        head.flags | giop::FRAGMENT_BIT,
        head.msg_type,
        lead_chunk.len() as u32,
        order,
    ));
    lead.extend_from_slice(lead_chunk);
    frames.push(lead);

    // Continuation `Fragment` frames.
    let mut off = lead_cap;
    while off < body.len() {
        let take = (body.len() - off).min(cont_cap);
        let is_last = off + take >= body.len();
        let flags =
            (head.flags & giop::BYTE_ORDER_BIT) | if is_last { 0 } else { giop::FRAGMENT_BIT };
        let size = (frag_header_len + take) as u32;

        let mut frame = Vec::with_capacity(giop::MSG_HEADER_SIZE + size as usize);
        frame.extend_from_slice(&message_header(
            head.version,
            flags,
            giop::MSG_FRAGMENT,
            size,
            order,
        ));
        if let Some(id) = request_id {
            frame.extend_from_slice(&u32_bytes(id, order));
        }
        frame.extend_from_slice(&body[off..off + take]);
        frames.push(frame);
        off += take;
    }

    Ok(frames)
}

/// Incrementally reassemble a fragmented GIOP message from wire frames — the form
/// a socket read-loop wants. Feed each raw frame with [`Reassembler::push`]; it
/// returns the reassembled single logical message once the final frame arrives.
#[derive(Debug, Default)]
pub struct Reassembler {
    lead: Option<MessageHeader>,
    lead_header_bytes: Vec<u8>,
    request_id: Option<u32>,
    body: Vec<u8>,
    done: bool,
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one raw GIOP frame. Returns `Ok(Some(msg))` when the message is
    /// complete (a single unfragmented frame completes immediately), `Ok(None)`
    /// when more frames are expected.
    ///
    /// # Errors
    /// A [`FragmentError`] on a malformed or inconsistent fragment sequence.
    pub fn push(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, FragmentError> {
        if self.done {
            return Err(FragmentError::AlreadyComplete);
        }
        let h = giop::parse_message_header(frame)?;

        match self.lead {
            None => {
                if h.msg_type == giop::MSG_FRAGMENT {
                    return Err(FragmentError::ExpectedLeadFrame);
                }
                if !h.more_fragments() {
                    // Whole message in one frame — nothing to reassemble.
                    self.done = true;
                    return Ok(Some(frame.to_vec()));
                }
                let body = frame
                    .get(giop::MSG_HEADER_SIZE..)
                    .ok_or(FragmentError::Decode(DecodeError::Truncated {
                        needed: giop::MSG_HEADER_SIZE,
                        have: frame.len(),
                    }))?;
                self.request_id = if is_1_2(h.version) {
                    Some(read_u32(body, 0, h.order)?)
                } else {
                    None
                };
                self.lead = Some(h);
                self.lead_header_bytes = frame[..giop::MSG_HEADER_SIZE].to_vec();
                self.body = body.to_vec();
                Ok(None)
            }
            Some(lead) => {
                if h.msg_type != giop::MSG_FRAGMENT {
                    return Err(FragmentError::ExpectedFragment { got: h.msg_type });
                }
                if h.version != lead.version || h.order != lead.order {
                    return Err(FragmentError::VersionMismatch);
                }
                let payload_start = if is_1_2(lead.version) {
                    let rid = read_u32(frame, giop::MSG_HEADER_SIZE, lead.order)?;
                    if self.request_id != Some(rid) {
                        return Err(FragmentError::RequestIdMismatch {
                            expected: self.request_id.unwrap_or(0),
                            got: rid,
                        });
                    }
                    giop::MSG_HEADER_SIZE + 4
                } else {
                    giop::MSG_HEADER_SIZE
                };
                let payload = frame.get(payload_start..).ok_or(FragmentError::Decode(
                    DecodeError::Truncated {
                        needed: payload_start,
                        have: frame.len(),
                    },
                ))?;
                self.body.extend_from_slice(payload);

                if h.more_fragments() {
                    Ok(None)
                } else {
                    // Final frame: rebuild the logical message = the lead frame's
                    // 12-byte header (fragment bit cleared, size patched) + body.
                    let mut out = self.lead_header_bytes.clone();
                    out[6] = lead.flags & !giop::FRAGMENT_BIT;
                    out[8..12].copy_from_slice(&u32_bytes(self.body.len() as u32, lead.order));
                    out.extend_from_slice(&self.body);
                    self.done = true;
                    Ok(Some(out))
                }
            }
        }
    }
}

/// Reassemble an ordered slice of frames (lead + `Fragment`s) into one logical
/// GIOP message. Convenience over [`Reassembler`] for callers that already hold
/// every frame.
///
/// # Errors
/// [`FragmentError::NoFrames`] for an empty slice, [`FragmentError::FragmentBitMismatch`]
/// if the sequence ends while still expecting more, plus the [`Reassembler::push`]
/// errors.
pub fn reassemble(frames: &[&[u8]]) -> Result<Vec<u8>, FragmentError> {
    let mut r = Reassembler::new();
    for f in frames {
        if let Some(msg) = r.push(f)? {
            return Ok(msg);
        }
    }
    Err(FragmentError::FragmentBitMismatch)
}

/// Fragment a logical message, then reassemble it — a same-process identity
/// check used by the tests and handy for a transport that wants to verify a peer
/// budget round-trips.
///
/// # Errors
/// Any [`FragmentError`] from [`fragment_message`] or [`reassemble`].
pub fn split_and_join(logical: &[u8], max_message_size: usize) -> Result<Vec<u8>, FragmentError> {
    let frames = fragment_message(logical, max_message_size)?;
    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    reassemble(&refs)
}
