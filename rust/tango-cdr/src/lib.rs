//! Hand-written CORBA-CDR primitive runtime.
//!
//! This is the *only* hand-written marshalling code in the crate; everything in
//! `generated.rs` (the Tango types and their encode/decode) is emitted from the
//! language-neutral IR and bottoms out in the `Cdr` trait implemented here.
//!
//! Byte rules mirror `Tango.CDR` (the omniORB-validated Elixir oracle) exactly:
//!
//!   * scalars in the stream's byte order (`ByteOrder`, little-endian by default,
//!     the flag a GIOP message / CDR encapsulation advertises),
//!   * alignment relative to the **start of the stream** (the buffer / read
//!     cursor position), padded with zero bytes,
//!   * `string` = `u32` length *including* the NUL terminator, then the bytes,
//!     then a NUL,
//!   * `sequence<T>` = `u32` element count, then each element (no per-element
//!     length); `sequence<octet>` is just the generic `Vec<u8>` case, which is
//!     byte-identical (octets need no alignment).
//!
//! Decoding is **fault-tolerant**: `cdr_decode` returns `Result<_, DecodeError>`,
//! never panics on hostile input. A truncated buffer, a bad enum ordinal, an
//! over-large length prefix, or an unknown `Any` TypeCode are all typed errors —
//! a codec facing real network bytes must not crash the process.
//!
//! The differential test asserts `decode ∘ encode` over the IR-derived golden
//! bytes reproduces them exactly, anchoring this runtime to the oracle.

/// Byte order of a CDR stream (or an encapsulation): the flag GIOP / a TypeCode
/// encapsulation carries. `0` = big-endian, non-zero = little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteOrder {
    Little,
    Big,
}

impl Default for ByteOrder {
    fn default() -> Self {
        ByteOrder::Little
    }
}

impl ByteOrder {
    /// Interpret a CDR byte-order flag byte (`0` = big-endian, else little).
    #[inline]
    pub fn from_flag(b: u8) -> Self {
        if b == 0 {
            ByteOrder::Big
        } else {
            ByteOrder::Little
        }
    }
}

/// A decode failed on malformed / hostile input, made explicit rather than
/// panicking. The codec faces bytes off the wire, so every recoverable failure is
/// a value here, not a crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Wanted `needed` more bytes but only `have` remained in the buffer.
    Truncated { needed: usize, have: usize },
    /// A `string` (or char array) held bytes that were not valid UTF-8.
    BadUtf8,
    /// A length prefix (`len`) exceeds what the remaining buffer could possibly
    /// hold, so it is rejected *before* allocating — a crafted-length DoS guard
    /// (each element needs ≥1 byte, so `len > remaining` is always truncated).
    LengthTooLarge { len: usize, remaining: usize },
    /// An enum ordinal outside the declared member set.
    BadEnum { ty: &'static str, ordinal: u32 },
    /// A union discriminant with no matching case.
    BadUnion { ty: &'static str, disc: u32 },
    /// An `Any` whose TypeCode is not one of the known closed Tango carriers.
    UnknownAnyTypeCode,
    /// An `Any` TypeCode with a TCKind Tango never places at the top of an `Any`.
    BadTypeCodeKind(u32),
    /// A decode succeeded but left `unconsumed` bytes in the buffer (the message
    /// was longer than the type it claimed to be).
    TrailingBytes { unconsumed: usize },
    /// A GIOP message did not begin with the `"GIOP"` magic (see `giop`).
    BadGiopMagic,
}

/// Append-only CDR write cursor. Alignment is computed from `buf.len()`, i.e.
/// relative to the start of the stream, exactly as `Tango.CDR.align/2` does.
#[derive(Default)]
pub struct CdrWriter {
    pub buf: Vec<u8>,
    pub order: ByteOrder,
}

impl CdrWriter {
    /// A little-endian writer (the default Tango wire order).
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            order: ByteOrder::Little,
        }
    }

    /// A writer that emits scalars in the given byte order.
    pub fn with_order(order: ByteOrder) -> Self {
        Self {
            buf: Vec::new(),
            order,
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    fn align(&mut self, n: usize) {
        let pad = (n - self.buf.len() % n) % n;
        self.buf.extend(std::iter::repeat(0u8).take(pad));
    }

    /// Pad to an `n`-byte boundary with zero bytes. Public so the GIOP framing
    /// (`giop`) can apply the 1.2 rule of 8-aligning the body relative to the
    /// message start — a fact that lives above the CDR structs.
    #[inline]
    pub fn align_to(&mut self, n: usize) {
        self.align(n);
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn i16(&mut self, v: i16) {
        self.align(2);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn u16(&mut self, v: u16) {
        self.align(2);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn i32(&mut self, v: i32) {
        self.align(4);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn u32(&mut self, v: u32) {
        self.align(4);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn i64(&mut self, v: i64) {
        self.align(8);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn u64(&mut self, v: u64) {
        self.align(8);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn f32(&mut self, v: f32) {
        self.align(4);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }
    pub fn f64(&mut self, v: f64) {
        self.align(8);
        match self.order {
            ByteOrder::Little => self.buf.extend_from_slice(&v.to_le_bytes()),
            ByteOrder::Big => self.buf.extend_from_slice(&v.to_be_bytes()),
        }
    }

    /// CDR string: `u32` length incl. NUL, then bytes, then a NUL terminator.
    pub fn string(&mut self, s: &str) {
        let body = s.as_bytes();
        self.u32((body.len() + 1) as u32);
        self.buf.extend_from_slice(body);
        self.buf.push(0);
    }

    /// Append a CORBA `Any` TypeCode: 4-align (it begins with the `u32` TCKind),
    /// then the precomputed TypeCode bytes verbatim. The TypeCode is a closed
    /// per-variant constant (see `generated::TangoAny`); the payload value
    /// follows and aligns itself against this same stream.
    pub fn any_typecode(&mut self, tc: &[u8]) {
        self.align(4);
        self.buf.extend_from_slice(tc);
    }
}

/// Read cursor over a borrowed buffer. Alignment is computed from `pos`,
/// mirroring the writer (and `Tango.CDR.dalign/2`). Every read is bounds-checked
/// and returns `Result`, so a truncated or hostile buffer is a typed error.
pub struct CdrReader<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
    pub order: ByteOrder,
}

impl<'a> CdrReader<'a> {
    /// A little-endian reader (the default Tango wire order).
    pub fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            order: ByteOrder::Little,
        }
    }

    /// A reader that interprets scalars in the given byte order.
    pub fn with_order(buf: &'a [u8], order: ByteOrder) -> Self {
        Self { buf, pos: 0, order }
    }

    /// Bytes left unread.
    #[inline]
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Whether the whole buffer has been consumed (the round-trip invariant).
    pub fn at_end(&self) -> bool {
        self.pos == self.buf.len()
    }

    #[inline]
    fn align(&mut self, n: usize) {
        self.pos += (n - self.pos % n) % n;
    }

    /// Skip to an `n`-byte boundary. Public counterpart to
    /// [`CdrWriter::align_to`], used by the GIOP framing to advance past the
    /// 1.2 body alignment when locating request/reply arguments.
    #[inline]
    pub fn align_to(&mut self, n: usize) {
        self.align(n);
    }

    /// Take `n` bytes, bounds-checked: never reads past the buffer.
    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        match self.pos.checked_add(n) {
            Some(end) if end <= self.buf.len() => {
                let s = &self.buf[self.pos..end];
                self.pos = end;
                Ok(s)
            }
            _ => Err(DecodeError::Truncated {
                needed: n,
                have: self.remaining(),
            }),
        }
    }

    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    pub fn i16(&mut self) -> Result<i16, DecodeError> {
        self.align(2);
        let b = self.take(2)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => i16::from_le_bytes(b),
            ByteOrder::Big => i16::from_be_bytes(b),
        })
    }
    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        self.align(2);
        let b = self.take(2)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => u16::from_le_bytes(b),
            ByteOrder::Big => u16::from_be_bytes(b),
        })
    }
    pub fn i32(&mut self) -> Result<i32, DecodeError> {
        self.align(4);
        let b = self.take(4)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => i32::from_le_bytes(b),
            ByteOrder::Big => i32::from_be_bytes(b),
        })
    }
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        self.align(4);
        let b = self.take(4)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => u32::from_le_bytes(b),
            ByteOrder::Big => u32::from_be_bytes(b),
        })
    }
    pub fn i64(&mut self) -> Result<i64, DecodeError> {
        self.align(8);
        let b = self.take(8)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => i64::from_le_bytes(b),
            ByteOrder::Big => i64::from_be_bytes(b),
        })
    }
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        self.align(8);
        let b = self.take(8)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => u64::from_le_bytes(b),
            ByteOrder::Big => u64::from_be_bytes(b),
        })
    }
    pub fn f32(&mut self) -> Result<f32, DecodeError> {
        self.align(4);
        let b = self.take(4)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => f32::from_le_bytes(b),
            ByteOrder::Big => f32::from_be_bytes(b),
        })
    }
    pub fn f64(&mut self) -> Result<f64, DecodeError> {
        self.align(8);
        let b = self.take(8)?.try_into().unwrap();
        Ok(match self.order {
            ByteOrder::Little => f64::from_le_bytes(b),
            ByteOrder::Big => f64::from_be_bytes(b),
        })
    }

    pub fn string(&mut self) -> Result<String, DecodeError> {
        let n = self.u32()? as usize; // length incl. NUL
        if n == 0 {
            // a legal CDR string always carries at least the NUL terminator.
            return Err(DecodeError::Truncated { needed: 1, have: 0 });
        }
        if n > self.remaining() {
            return Err(DecodeError::LengthTooLarge {
                len: n,
                remaining: self.remaining(),
            });
        }
        let bytes = self.take(n)?;
        // content is the first n-1 bytes; the last byte is the NUL terminator.
        String::from_utf8(bytes[..n - 1].to_vec()).map_err(|_| DecodeError::BadUtf8)
    }

    /// Guard a sequence/collection length before allocating: each element needs
    /// at least one byte, so a count larger than the bytes remaining is provably
    /// truncated and is rejected without a (possibly huge) speculative allocation.
    pub fn guard_len(&self, n: usize) -> Result<(), DecodeError> {
        if n > self.remaining() {
            Err(DecodeError::LengthTooLarge {
                len: n,
                remaining: self.remaining(),
            })
        } else {
            Ok(())
        }
    }

    /// Consume a CORBA `Any` TypeCode and return its exact bytes, so the caller
    /// can recover the variant (see [`any_repo_id`]). Tango peers may encode
    /// scalar replies either as named aliases (`tk_alias`) or as direct primitive
    /// TypeCodes (`tk_long`, `tk_double`, ...), so both forms are accepted here.
    /// The payload value is left for the caller to decode against this same
    /// stream.
    pub fn any_typecode(&mut self) -> Result<&'a [u8], DecodeError> {
        self.align(4);
        let start = self.pos;
        match self.u32()? {
            0 | 1 | 2..=10 | 23 | 24 => {}
            18 => {
                self.u32()?; // string bound
            }
            15 | 17 | 21 => {
                let n = self.u32()? as usize;
                self.guard_len(n)?;
                self.take(n)?;
            }
            other => return Err(DecodeError::BadTypeCodeKind(other)),
        }
        Ok(&self.buf[start..self.pos])
    }
}

/// Return the top-level TCKind of a TypeCode previously consumed by
/// [`CdrReader::any_typecode`].
pub fn any_typecode_kind(tc: &[u8], stream_order: ByteOrder) -> Result<u32, DecodeError> {
    u32_at(tc, 0, stream_order)
}

/// Read a `u32` at byte offset `off` of `b` in order `o`, bounds-checked.
#[inline]
fn u32_at(b: &[u8], off: usize, o: ByteOrder) -> Result<u32, DecodeError> {
    let end = off
        .checked_add(4)
        .filter(|e| *e <= b.len())
        .ok_or(DecodeError::Truncated {
            needed: 4,
            have: b.len().saturating_sub(off),
        })?;
    let arr: [u8; 4] = b[off..end].try_into().unwrap();
    Ok(match o {
        ByteOrder::Little => u32::from_le_bytes(arr),
        ByteOrder::Big => u32::from_be_bytes(arr),
    })
}

/// Extract the repository id from a Tango `Any` TypeCode — the *stable* identity
/// used to recover the carrier variant (see `generated::TangoAny`). Returns
/// `None` for `tk_null` (the void carrier, which has no repo id).
///
/// Matching on the repo id rather than the whole TypeCode byte string is
/// deliberately robust: a foreign encoder (cppTango / omniORB) may emit a
/// semantically-equal TypeCode that is not byte-identical to ours — a different
/// `name` field, extra members — and this still recovers the right variant, since
/// the repo id is the identity and everything that can vary comes *after* it.
/// The encapsulation's own byte-order flag is honoured, so a big-endian TypeCode
/// is read correctly too. `stream_order` is the order of the enclosing stream
/// (which governs the leading TCKind / length words).
///
/// TypeCode layout for the complex kinds Tango uses (all bytes relative to `tc`):
/// `[0..4]` TCKind, `[4..8]` encapsulation length, `[8]` encapsulation
/// byte-order flag, then (aligned to 4 within the encapsulation, i.e. `[12..16]`)
/// the repo-id string length, then the repo-id bytes.
pub fn any_repo_id(tc: &[u8], stream_order: ByteOrder) -> Result<Option<&str>, DecodeError> {
    match u32_at(tc, 0, stream_order)? {
        0 | 1 => Ok(None), // tk_null / tk_void — the void carrier
        15 | 17 | 21 => {
            // encapsulation begins at byte 8 with its own byte-order flag.
            let flag = *tc.get(8).ok_or(DecodeError::Truncated {
                needed: 1,
                have: tc.len().saturating_sub(8),
            })?;
            let enc = ByteOrder::from_flag(flag);
            // repo-id string: length at encapsulation offset 4 (byte 12), then bytes.
            let len = u32_at(tc, 12, enc)? as usize;
            if len == 0 {
                return Err(DecodeError::Truncated { needed: 1, have: 0 });
            }
            let start: usize = 16;
            let end = start.checked_add(len).filter(|e| *e <= tc.len()).ok_or(
                DecodeError::Truncated {
                    needed: len,
                    have: tc.len().saturating_sub(start),
                },
            )?;
            // the id excludes its NUL terminator.
            std::str::from_utf8(&tc[start..end - 1])
                .map(Some)
                .map_err(|_| DecodeError::BadUtf8)
        }
        other => Err(DecodeError::BadTypeCodeKind(other)),
    }
}

/// A type that knows its own CDR encoding. Generated Tango types implement this;
/// the tree-walk of the IR is recovered here by Rust's type system (a struct
/// encodes its fields in order, a `Vec<T>` its elements, etc.). Decoding is
/// fallible — see [`DecodeError`].
pub trait Cdr: Sized {
    fn cdr_encode(&self, w: &mut CdrWriter);
    fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError>;
}

impl Cdr for bool {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        w.u8(if *self { 1 } else { 0 });
    }
    fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
        Ok(r.u8()? != 0)
    }
}

macro_rules! impl_cdr_scalar {
    ($($t:ty => $m:ident),* $(,)?) => {$(
        impl Cdr for $t {
            fn cdr_encode(&self, w: &mut CdrWriter) { w.$m(*self); }
            fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> { r.$m() }
        }
    )*};
}
impl_cdr_scalar!(
    u8 => u8, i16 => i16, u16 => u16, i32 => i32, u32 => u32,
    i64 => i64, u64 => u64, f32 => f32, f64 => f64,
);

impl Cdr for String {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        w.string(self);
    }
    fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
        r.string()
    }
}

/// Unbounded `sequence<T>`: `u32` count, then each element. `sequence<octet>`
/// (`Vec<u8>`) falls out of this with byte-identical output. The count is guarded
/// against the remaining bytes before allocating, so a crafted length can't force
/// a huge speculative allocation.
impl<T: Cdr> Cdr for Vec<T> {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        w.u32(self.len() as u32);
        for e in self {
            e.cdr_encode(w);
        }
    }
    fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
        let n = r.u32()? as usize;
        r.guard_len(n)?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(T::cdr_decode(r)?);
        }
        Ok(v)
    }
}

/// Fixed-length `T[N]` array: each element in order, no length prefix.
impl<T: Cdr, const N: usize> Cdr for [T; N] {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        for e in self {
            e.cdr_encode(w);
        }
    }
    fn cdr_decode(r: &mut CdrReader) -> Result<Self, DecodeError> {
        // decode exactly N elements (propagating the first error), then convert;
        // the length is exact so the conversion cannot fail.
        let mut v = Vec::with_capacity(N);
        for _ in 0..N {
            v.push(T::cdr_decode(r)?);
        }
        Ok(v.try_into()
            .unwrap_or_else(|_| unreachable!("decoded exactly N")))
    }
}
