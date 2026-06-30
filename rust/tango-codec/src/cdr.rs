//! Hand-written CORBA-CDR primitive runtime.
//!
//! This is the *only* hand-written marshalling code in the crate; everything in
//! `generated.rs` (the Tango types and their encode/decode) is emitted from the
//! language-neutral IR and bottoms out in the `Cdr` trait implemented here.
//!
//! Byte rules mirror `Tango.CDR` (the omniORB-validated Elixir oracle) exactly:
//!
//!   * little-endian scalars,
//!   * alignment relative to the **start of the stream** (the buffer / read
//!     cursor position), padded with zero bytes,
//!   * `string` = `u32` length *including* the NUL terminator, then the bytes,
//!     then a NUL,
//!   * `sequence<T>` = `u32` element count, then each element (no per-element
//!     length); `sequence<octet>` is just the generic `Vec<u8>` case, which is
//!     byte-identical (octets need no alignment).
//!
//! The differential test asserts `decode ∘ encode` over the IR-derived golden
//! bytes reproduces them exactly, anchoring this runtime to the oracle.

/// Append-only CDR write cursor. Alignment is computed from `buf.len()`, i.e.
/// relative to the start of the stream, exactly as `Tango.CDR.align/2` does.
#[derive(Default)]
pub struct CdrWriter {
    pub buf: Vec<u8>,
}

impl CdrWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    fn align(&mut self, n: usize) {
        let pad = (n - self.buf.len() % n) % n;
        self.buf.extend(std::iter::repeat(0u8).take(pad));
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn i16(&mut self, v: i16) {
        self.align(2);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u16(&mut self, v: u16) {
        self.align(2);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i64(&mut self, v: i64) {
        self.align(8);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.align(8);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f64(&mut self, v: f64) {
        self.align(8);
        self.buf.extend_from_slice(&v.to_le_bytes());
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
/// mirroring the writer (and `Tango.CDR.dalign/2`).
pub struct CdrReader<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
}

impl<'a> CdrReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Whether the whole buffer has been consumed (the round-trip invariant).
    pub fn at_end(&self) -> bool {
        self.pos == self.buf.len()
    }

    #[inline]
    fn align(&mut self, n: usize) {
        self.pos += (n - self.pos % n) % n;
    }

    #[inline]
    fn take(&mut self, n: usize) -> &'a [u8] {
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        s
    }

    pub fn u8(&mut self) -> u8 {
        let b = self.buf[self.pos];
        self.pos += 1;
        b
    }
    pub fn i16(&mut self) -> i16 {
        self.align(2);
        i16::from_le_bytes(self.take(2).try_into().unwrap())
    }
    pub fn u16(&mut self) -> u16 {
        self.align(2);
        u16::from_le_bytes(self.take(2).try_into().unwrap())
    }
    pub fn i32(&mut self) -> i32 {
        self.align(4);
        i32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    pub fn u32(&mut self) -> u32 {
        self.align(4);
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    pub fn i64(&mut self) -> i64 {
        self.align(8);
        i64::from_le_bytes(self.take(8).try_into().unwrap())
    }
    pub fn u64(&mut self) -> u64 {
        self.align(8);
        u64::from_le_bytes(self.take(8).try_into().unwrap())
    }
    pub fn f32(&mut self) -> f32 {
        self.align(4);
        f32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    pub fn f64(&mut self) -> f64 {
        self.align(8);
        f64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    pub fn string(&mut self) -> String {
        let n = self.u32() as usize; // length incl. NUL
        let bytes = self.take(n);
        // content is the first n-1 bytes; the last byte is the NUL terminator.
        String::from_utf8(bytes[..n - 1].to_vec()).expect("CDR string was not UTF-8")
    }

    /// Consume a CORBA `Any` TypeCode and return its exact bytes, so the caller
    /// can match them against the known closed set to recover the variant. Only
    /// the TCKinds Tango uses at the top of an `Any` appear here: `tk_null` (0,
    /// no params) and `tk_struct`/`tk_enum`/`tk_alias` (15/17/21, each a single
    /// octet-sequence parameter encapsulation). The payload value is left for the
    /// caller to decode against this same stream.
    pub fn any_typecode(&mut self) -> &'a [u8] {
        self.align(4);
        let start = self.pos;
        match self.u32() {
            0 => {}
            15 | 17 | 21 => {
                let n = self.u32() as usize;
                self.pos += n;
            }
            other => panic!("unexpected Any TypeCode kind {other}"),
        }
        &self.buf[start..self.pos]
    }
}

/// A type that knows its own CDR encoding. Generated Tango types implement this;
/// the tree-walk of the IR is recovered here by Rust's type system (a struct
/// encodes its fields in order, a `Vec<T>` its elements, etc.).
pub trait Cdr: Sized {
    fn cdr_encode(&self, w: &mut CdrWriter);
    fn cdr_decode(r: &mut CdrReader) -> Self;
}

impl Cdr for bool {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        w.u8(if *self { 1 } else { 0 });
    }
    fn cdr_decode(r: &mut CdrReader) -> Self {
        r.u8() != 0
    }
}

macro_rules! impl_cdr_scalar {
    ($($t:ty => $m:ident),* $(,)?) => {$(
        impl Cdr for $t {
            fn cdr_encode(&self, w: &mut CdrWriter) { w.$m(*self); }
            fn cdr_decode(r: &mut CdrReader) -> Self { r.$m() }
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
    fn cdr_decode(r: &mut CdrReader) -> Self {
        r.string()
    }
}

/// Unbounded `sequence<T>`: `u32` count, then each element. `sequence<octet>`
/// (`Vec<u8>`) falls out of this with byte-identical output.
impl<T: Cdr> Cdr for Vec<T> {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        w.u32(self.len() as u32);
        for e in self {
            e.cdr_encode(w);
        }
    }
    fn cdr_decode(r: &mut CdrReader) -> Self {
        let n = r.u32() as usize;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(T::cdr_decode(r));
        }
        v
    }
}

/// Fixed-length `T[N]` array: each element in order, no length prefix.
impl<T: Cdr, const N: usize> Cdr for [T; N] {
    fn cdr_encode(&self, w: &mut CdrWriter) {
        for e in self {
            e.cdr_encode(w);
        }
    }
    fn cdr_decode(r: &mut CdrReader) -> Self {
        std::array::from_fn(|_| T::cdr_decode(r))
    }
}
