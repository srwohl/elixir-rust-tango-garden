use std::collections::BTreeMap;
use std::str;

use tango_cdr::{ByteOrder, Cdr, CdrReader, CdrWriter};
use tango_types::generated::TangoAny;
use thiserror::Error;

use crate::MAX_PAYLOAD_LEN;

pub(crate) const SETTINGS: [(&str, &str); 4] = [
    ("negotiation", "1"),
    ("version", "1"),
    ("encoding", "cdr"),
    ("byte_order", "little"),
];
pub(crate) const MAX_FRAME_TEXT: &str = "65536";
const SINGLETONS: [&str; 10] = [
    "negotiation",
    "version",
    "encoding",
    "byte_order",
    "device",
    "server",
    "max_frame",
    "host",
    "pid",
    "reason",
];
const LONG_ARRAY_ID: &str = "IDL:Tango/DevVarLongArray:1.0";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Fault {
    #[error("Malformed")]
    Malformed,
    #[error("Unsupported")]
    Unsupported,
    #[error("DeviceNotHosted")]
    DeviceNotHosted,
    #[error("UnknownOperation")]
    UnknownOperation,
    #[error("DeviceError")]
    DeviceError,
    #[error("{0}")]
    Application(String),
}

impl Fault {
    pub fn reason(&self) -> &str {
        match self {
            Self::Malformed => "Malformed",
            Self::Unsupported => "Unsupported",
            Self::DeviceNotHosted => "DeviceNotHosted",
            Self::UnknownOperation => "UnknownOperation",
            Self::DeviceError => "DeviceError",
            Self::Application(reason) => reason,
        }
    }

    pub(crate) fn decode(payload: &[u8]) -> Result<Self, Self> {
        let fields = decode_record(payload)?;
        Ok(match field(&fields, "reason")? {
            "Malformed" => Self::Malformed,
            "Unsupported" => Self::Unsupported,
            "DeviceNotHosted" => Self::DeviceNotHosted,
            "UnknownOperation" => Self::UnknownOperation,
            "DeviceError" => Self::DeviceError,
            other => Self::Application(other.to_owned()),
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        if !self.reason().is_empty() {
            if let Ok(payload) = encode_record(&[("reason", self.reason())]) {
                return payload;
            }
        }
        encode_record(&[("reason", "DeviceError")]).expect("fixed fallback fault fits a frame")
    }
}

/// Semantic operations supported by the pilot. Commands take `DevVoid` and
/// return one signed Tango `DevLong` carried in a `DevVarLongArray`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    Ping,
    GetName,
    GetStatus,
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Empty,
    Text(String),
    Long(i32),
}

pub(crate) type Fields<'a> = BTreeMap<&'a str, &'a str>;

pub(crate) fn field<'a>(fields: &Fields<'a>, key: &str) -> Result<&'a str, Fault> {
    fields
        .get(key)
        .copied()
        .filter(|s| !s.is_empty())
        .ok_or(Fault::Malformed)
}

pub(crate) fn check_settings(fields: &Fields<'_>) -> Result<(), Fault> {
    let mut compatible = true;
    for (key, selected) in SETTINGS {
        compatible &= fields.get(key).ok_or(Fault::Malformed)? == &selected;
    }
    if compatible {
        Ok(())
    } else {
        Err(Fault::Unsupported)
    }
}

pub(crate) fn encode_record(fields: &[(&str, &str)]) -> Result<Vec<u8>, Fault> {
    let count = u16::try_from(fields.len()).map_err(|_| Fault::Unsupported)?;
    let mut bytes = count.to_be_bytes().to_vec();
    for &(key, value) in fields {
        let size = key
            .len()
            .checked_add(value.len())
            .and_then(|n| n.checked_add(1))
            .filter(|&n| n <= (MAX_PAYLOAD_LEN - bytes.len()).saturating_sub(2))
            .ok_or(Fault::Unsupported)?;
        bytes.extend_from_slice(&(size as u16).to_be_bytes());
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
    }
    Ok(bytes)
}

pub(crate) fn decode_record(mut bytes: &[u8]) -> Result<Fields<'_>, Fault> {
    let count = take_u16(&mut bytes)?;
    let mut fields = Fields::new();
    for _ in 0..count {
        let size = take_u16(&mut bytes)? as usize;
        let entry = str::from_utf8(take(&mut bytes, size)?).map_err(|_| Fault::Malformed)?;
        let (key, value) = entry
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or(Fault::Malformed)?;
        if SINGLETONS.contains(&key) && fields.insert(key, value).is_some() {
            return Err(Fault::Malformed);
        }
    }
    if !bytes.is_empty() {
        return Err(Fault::Malformed);
    }
    Ok(fields)
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], Fault> {
    let value = bytes.get(..n).ok_or(Fault::Malformed)?;
    *bytes = &bytes[n..];
    Ok(value)
}

fn take_u16(bytes: &mut &[u8]) -> Result<u16, Fault> {
    Ok(u16::from_be_bytes(take(bytes, 2)?.try_into().unwrap()))
}

pub(crate) fn identity(value: &str) -> Result<(), Fault> {
    if value.is_empty() || value.as_bytes().contains(&0) {
        Err(Fault::Malformed)
    } else {
        Ok(())
    }
}

pub(crate) fn encode_request(target: &str, operation: &Operation) -> Result<Vec<u8>, Fault> {
    identity(target)?;
    let name = match operation {
        Operation::Ping => "ping",
        Operation::GetName => "_get_name",
        Operation::GetStatus => "_get_status",
        Operation::Command(_) => "command_inout",
    };
    let mut w = CdrWriter::new();
    write_string(&mut w, target)?;
    write_string(&mut w, name)?;
    w.u32(0); // context count
    if let Operation::Command(cmd) = operation {
        write_string(&mut w, cmd)?;
        w.u32(0); // tk_null / DevVoid
    }
    if w.buf.len() > MAX_PAYLOAD_LEN {
        return Err(Fault::Unsupported);
    }
    Ok(w.into_bytes())
}

pub(crate) fn decode_request(payload: &[u8]) -> Result<(&str, Option<Operation>), Fault> {
    let mut r = CdrReader::new(payload);
    let target = read_string(&mut r)?;
    let operation = read_string(&mut r)?;
    if read_u32(&mut r)? != 0 {
        return Err(Fault::Unsupported);
    }
    let operation = match operation {
        "ping" => Some(Operation::Ping),
        "_get_name" => Some(Operation::GetName),
        "_get_status" => Some(Operation::GetStatus),
        "command_inout" => {
            let command = read_string(&mut r)?;
            if read_u32(&mut r)? != 0 {
                return Err(Fault::Unsupported);
            }
            Some(Operation::Command(command.to_owned()))
        }
        _ => None,
    };
    at_end(&r)?;
    Ok((target, operation))
}

pub(crate) fn encode_reply(operation: &Operation, reply: Reply) -> Result<Vec<u8>, Fault> {
    let mut w = CdrWriter::new();
    match (operation, reply) {
        (Operation::Ping, Reply::Empty) => {}
        (Operation::GetName | Operation::GetStatus, Reply::Text(text)) => {
            write_string(&mut w, &text)?
        }
        (Operation::Command(_), Reply::Long(value)) => {
            TangoAny::DevVarLongArray(vec![value]).cdr_encode(&mut w)
        }
        _ => return Err(Fault::Unsupported),
    }
    Ok(w.into_bytes())
}

pub(crate) fn decode_reply(operation: &Operation, payload: &[u8]) -> Result<Reply, Fault> {
    let mut r = CdrReader::new(payload);
    let reply = match operation {
        Operation::Ping => Reply::Empty,
        Operation::GetName | Operation::GetStatus => Reply::Text(read_string(&mut r)?.to_owned()),
        Operation::Command(_) => Reply::Long(read_one_long_array(&mut r)?),
    };
    at_end(&r)?;
    Ok(reply)
}

// The legacy TangoAny decoder identifies aliases by repository ID. The pilot
// checks the complete TypeCode and the single element count, not just that ID.
fn read_one_long_array(r: &mut CdrReader<'_>) -> Result<i32, Fault> {
    if read_u32(r)? != 21 {
        // tk_alias
        return Err(Fault::Unsupported);
    }
    let mut alias = read_encapsulation(r)?;
    if read_string(&mut alias)? != LONG_ARRAY_ID
        || read_string(&mut alias)? != "DevVarLongArray"
        || read_u32(&mut alias)? != 19
    // tk_sequence
    {
        return Err(Fault::Unsupported);
    }
    let mut sequence = read_encapsulation(&mut alias)?;
    if read_u32(&mut sequence)? != 3 || read_u32(&mut sequence)? != 0 {
        return Err(Fault::Unsupported); // unbounded sequence<tk_long>
    }
    at_end(&sequence)?;
    at_end(&alias)?;
    if read_u32(r)? != 1 {
        return Err(Fault::Unsupported);
    }
    Ok(read_u32(r)? as i32)
}

fn read_encapsulation<'a>(r: &mut CdrReader<'a>) -> Result<CdrReader<'a>, Fault> {
    let len = read_u32(r)? as usize;
    let data = read_bytes(r, len)?;
    let order = match data.first() {
        Some(0) => ByteOrder::Big,
        Some(1) => ByteOrder::Little,
        _ => return Err(Fault::Malformed),
    };
    let mut sub = CdrReader::with_order(data, order);
    sub.pos = 1;
    Ok(sub)
}

fn write_string(w: &mut CdrWriter, text: &str) -> Result<(), Fault> {
    if text.as_bytes().contains(&0) {
        return Err(Fault::Malformed);
    }
    let aligned = (w.buf.len() + 3) & !3;
    if aligned + 5 > MAX_PAYLOAD_LEN || text.len() > MAX_PAYLOAD_LEN - (aligned + 5) {
        return Err(Fault::Unsupported);
    }
    w.string(text);
    Ok(())
}

fn read_u32(r: &mut CdrReader<'_>) -> Result<u32, Fault> {
    // Check padding before advancing the shared CDR reader on short input.
    let needed = (4 - r.pos % 4) % 4 + 4;
    r.guard_len(needed).map_err(|_| Fault::Malformed)?;
    r.u32().map_err(|_| Fault::Malformed)
}

fn read_string<'a>(r: &mut CdrReader<'a>) -> Result<&'a str, Fault> {
    let len = read_u32(r)? as usize;
    let bytes = read_bytes(r, len)?;
    let text = bytes.strip_suffix(&[0]).ok_or(Fault::Malformed)?;
    if text.contains(&0) {
        return Err(Fault::Malformed);
    }
    str::from_utf8(text).map_err(|_| Fault::Malformed)
}

fn read_bytes<'a>(r: &mut CdrReader<'a>, n: usize) -> Result<&'a [u8], Fault> {
    r.guard_len(n).map_err(|_| Fault::Malformed)?;
    let text = &r.buf[r.pos..r.pos + n];
    r.pos += n;
    Ok(text)
}

fn at_end(r: &CdrReader<'_>) -> Result<(), Fault> {
    if r.at_end() {
        Ok(())
    } else {
        Err(Fault::Malformed)
    }
}
