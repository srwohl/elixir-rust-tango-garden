//! IOR / corbaloc parsing — turns the opaque `"IOR:..."` a Tango device hands
//! out (or an IIOP `corbaloc:` address) into "connect to host:port and
//! address object_key" using CORBA's interoperable object reference format.
//!
//! Wire shape (a CDR encapsulation; each encapsulation begins with a 1-byte
//! byte-order flag, alignment relative to its own offset 0):
//!
//!   IOR { string type_id; sequence<TaggedProfile> profiles }
//!   TaggedProfile { ProfileId tag; sequence<octet> profile_data }
//!   // tag 0 = TAG_INTERNET_IOP, profile_data is itself an encapsulation:
//!   IIOPProfile { Version{octet major, minor}; string host; ushort port;
//!                 sequence<octet> object_key; /* + components (1.1+) */ }

use tango_cdr::{ByteOrder, Cdr, CdrReader, CdrWriter, DecodeError};

const TAG_INTERNET_IOP: u32 = 0;

#[derive(Debug, Clone, PartialEq)]
pub struct Ior {
    pub type_id: String,
    pub profiles: Vec<IiopProfile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IiopProfile {
    pub version: (u8, u8),
    pub host: String,
    pub port: u16,
    pub object_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum IorError {
    /// The string did not start with `"IOR:"` / `"corbaloc:iiop:"`.
    MissingPrefix,
    /// The hex payload after `"IOR:"` failed to decode.
    BadHex,
    /// The CDR content decoded to a malformed encapsulation.
    Decode(DecodeError),
    /// A `corbaloc:iiop:` address did not match `[<major>.<minor>@]host:port/key`.
    BadCorbaloc,
}

impl From<DecodeError> for IorError {
    fn from(e: DecodeError) -> Self {
        IorError::Decode(e)
    }
}

impl Ior {
    /// Build an `Ior` for a single IIOP endpoint, defaulting to IIOP version
    /// `1.0` so a stock CORBA client negotiates GIOP 1.0 from the profile.
    pub fn build(
        type_id: impl Into<String>,
        host: impl Into<String>,
        port: u16,
        object_key: Vec<u8>,
    ) -> Self {
        Self::build_versioned(type_id, host, port, object_key, (1, 0))
    }

    pub fn build_versioned(
        type_id: impl Into<String>,
        host: impl Into<String>,
        port: u16,
        object_key: Vec<u8>,
        version: (u8, u8),
    ) -> Self {
        Ior {
            type_id: type_id.into(),
            profiles: vec![IiopProfile {
                version,
                host: host.into(),
                port,
                object_key,
            }],
        }
    }

    /// The first IIOP profile, the usual connection target.
    pub fn endpoint(&self) -> Option<&IiopProfile> {
        self.profiles.first()
    }

    /// The device's Tango interface (IDL) version, e.g. `5` for `Device_5`,
    /// `1` for the unversioned `"IDL:Tango/Device:1.0"`. `None` when the
    /// `type_id` names no Tango device interface at all (e.g. the Database's
    /// own `IDL:Tango/Device_5:1.0` still resolves; a foreign `type_id` does
    /// not). Callers needing cppTango's "assume >= 5" fallback apply it
    /// themselves — that policy is a `DeviceProxy` concern, not this crate's.
    pub fn idl_version(&self) -> Option<u8> {
        idl_version_from_type_id(&self.type_id)
    }

    /// Encode to the stringified `"IOR:<hex>"` form.
    pub fn encode(&self) -> String {
        let mut w = CdrWriter::with_order(ByteOrder::Little);
        w.u8(1); // encapsulation byte-order flag: little-endian
        w.string(&self.type_id);
        w.u32(self.profiles.len() as u32);
        for p in &self.profiles {
            w.u32(TAG_INTERNET_IOP);
            encode_iiop_profile(p).cdr_encode(&mut w);
        }
        format!("IOR:{}", encode_hex(&w.into_bytes()))
    }
}

/// Parse a stringified IOR (`"IOR:<hex>"`).
pub fn parse(s: &str) -> Result<Ior, IorError> {
    let hex_str = s.strip_prefix("IOR:").ok_or(IorError::MissingPrefix)?;
    let bytes = decode_hex(hex_str).ok_or(IorError::BadHex)?;

    let flag = *bytes
        .first()
        .ok_or(IorError::Decode(DecodeError::Truncated {
            needed: 1,
            have: 0,
        }))?;
    let order = ByteOrder::from_flag(flag);
    let mut r = CdrReader::with_order(&bytes, order);
    r.u8()?; // consume the flag; alignment stays relative to offset 0

    let type_id = r.string()?;
    let nprof = r.u32()?;
    r.guard_len(nprof as usize)?; // each profile is at least a tag + empty seq

    let mut profiles = Vec::new();
    for _ in 0..nprof {
        let tag = r.u32()?;
        let profile_data = Vec::<u8>::cdr_decode(&mut r)?;
        if tag == TAG_INTERNET_IOP {
            profiles.push(parse_iiop_profile(&profile_data)?);
        }
    }

    Ok(Ior { type_id, profiles })
}

/// Parse an IIOP corbaloc address, e.g. `corbaloc:iiop:localhost:10000/database`
/// or `corbaloc:iiop:1.1@localhost:10000/sys/tg_test/1`.
pub fn parse_corbaloc(s: &str) -> Result<IiopProfile, IorError> {
    let rest = s
        .strip_prefix("corbaloc:iiop:")
        .ok_or(IorError::BadCorbaloc)?;

    // `[<major>.<minor>@]host:port/key` — host and port are `[^:/]+` and
    // digits; the object key is everything after the first `/`.
    let (version_part, addr) = match rest.split_once('@') {
        Some((v, rest)) => (Some(v), rest),
        None => (None, rest),
    };
    let version = match version_part {
        Some(v) => {
            let (major, minor) = v.split_once('.').ok_or(IorError::BadCorbaloc)?;
            (
                major.parse().map_err(|_| IorError::BadCorbaloc)?,
                minor.parse().map_err(|_| IorError::BadCorbaloc)?,
            )
        }
        None => (1, 0),
    };

    let (host_port, key) = addr.split_once('/').ok_or(IorError::BadCorbaloc)?;
    let (host, port) = host_port.rsplit_once(':').ok_or(IorError::BadCorbaloc)?;
    if host.is_empty() || key.is_empty() {
        return Err(IorError::BadCorbaloc);
    }
    let port = port.parse().map_err(|_| IorError::BadCorbaloc)?;

    Ok(IiopProfile {
        version,
        host: host.to_string(),
        port,
        object_key: key.as_bytes().to_vec(),
    })
}

// ---- internals ----------------------------------------------------------

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

// Parse "IDL:Tango/Device_5:1.0" -> Some(5); "IDL:Tango/Device:1.0" -> Some(1);
// anything else -> None.
fn idl_version_from_type_id(type_id: &str) -> Option<u8> {
    if let Some(rest) = type_id.strip_prefix("IDL:Tango/Device_") {
        let (num, _) = rest.split_once(':')?;
        num.parse().ok()
    } else if type_id.starts_with("IDL:Tango/Device:") {
        Some(1)
    } else {
        None
    }
}

// The IIOP profile body is its own little-endian encapsulation (this shape
// appears nowhere in the generated IR, so it is built directly on
// `CdrWriter` rather than via the `Cdr` trait).
fn encode_iiop_profile(p: &IiopProfile) -> Vec<u8> {
    let mut w = CdrWriter::with_order(ByteOrder::Little);
    w.u8(1); // this profile's own encapsulation byte-order flag
    w.u8(p.version.0);
    w.u8(p.version.1);
    w.string(&p.host);
    w.u16(p.port);
    p.object_key.cdr_encode(&mut w);
    w.into_bytes()
}

fn parse_iiop_profile(pd: &[u8]) -> Result<IiopProfile, IorError> {
    let flag = *pd.first().ok_or(IorError::Decode(DecodeError::Truncated {
        needed: 1,
        have: 0,
    }))?;
    let order = ByteOrder::from_flag(flag);
    let mut r = CdrReader::with_order(pd, order);
    r.u8()?; // flag
    let major = r.u8()?;
    let minor = r.u8()?;
    let host = r.string()?;
    let port = r.u16()?;
    let object_key = Vec::<u8>::cdr_decode(&mut r)?;
    Ok(IiopProfile {
        version: (major, minor),
        host,
        port,
        object_key,
    })
}
