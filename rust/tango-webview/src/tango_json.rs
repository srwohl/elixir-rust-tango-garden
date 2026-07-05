//! Generic Tango wire-value <-> `serde_json::Value` bridge. Nothing here is
//! device-specific: the Tango `CmdArgType` numbering below is protocol-level
//! (empirically confirmed against a live `TangoTest` device, whose own
//! command names spell out the mapping: `DevDouble` in_type/out_type == 5,
//! `DevVarLongStringArray` == 17, etc.) — the one piece of "hardcoding" this
//! demo allows itself, since it is Tango's own wire enumeration, not
//! anything about a particular device or attribute.

use std::borrow::Cow;

use serde_json::{json, Value};
use tango_types::canonical::{Attribute, AttributeConfig};
use tango_types::generated::{AttrValUnion, DevCmdInfo, TangoAny};

/// Arrays with at most this many elements stay inline JSON: they're cheap to
/// format and stay human-readable in the event log. Anything larger (spectra,
/// images) goes out as a raw little-endian binary payload in the WebSocket
/// frame instead — see [`attr_value_to_json_bin`].
const INLINE_MAX: usize = 16;

/// `Tango::CmdArgType` — shared by command in/out types and attribute
/// `data_type`. Confirmed live: 0-19 and 22-26/29 read directly off a running
/// `TangoTest` (`DevDouble` command == 5, `enum_scalar` attribute == 29, ...);
/// 20/21/27/28/30 filled from the same well-known enum ordering but not
/// individually exercised by TangoTest's own command/attribute set.
pub fn type_name(code: i32) -> &'static str {
    match code {
        0 => "DevVoid",
        1 => "DevBoolean",
        2 => "DevShort",
        3 => "DevLong",
        4 => "DevFloat",
        5 => "DevDouble",
        6 => "DevUShort",
        7 => "DevULong",
        8 => "DevString",
        9 => "DevVarCharArray",
        10 => "DevVarShortArray",
        11 => "DevVarLongArray",
        12 => "DevVarFloatArray",
        13 => "DevVarDoubleArray",
        14 => "DevVarUShortArray",
        15 => "DevVarULongArray",
        16 => "DevVarStringArray",
        17 => "DevVarLongStringArray",
        18 => "DevVarDoubleStringArray",
        19 => "DevState",
        20 => "ConstDevString",
        21 => "DevVarBooleanArray",
        22 => "DevUChar",
        23 => "DevLong64",
        24 => "DevULong64",
        25 => "DevVarLong64Array",
        26 => "DevVarULong64Array",
        27 => "DevInt",
        28 => "DevEncoded",
        29 => "DevEnum",
        30 => "DevPipeBlob",
        _ => "Unknown",
    }
}

/// Build a [`TangoAny`] argin for `command_inout` from a type code (a
/// command's declared `in_type`) and a JSON value the caller supplied
/// (scalar for scalar types, a JSON array for `DevVar*Array` types).
pub fn any_from_type_code(code: i32, value: &Value) -> Result<TangoAny, String> {
    fn f64_of(v: &Value, what: &str) -> Result<f64, String> {
        v.as_f64()
            .ok_or_else(|| format!("{what}: expected a number"))
    }
    fn str_of(v: &Value, what: &str) -> Result<String, String> {
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{what}: expected a string"))
    }
    fn arr_of<'a>(v: &'a Value, what: &str) -> Result<&'a Vec<Value>, String> {
        v.as_array()
            .ok_or_else(|| format!("{what}: expected an array"))
    }

    Ok(match code {
        0 => TangoAny::DevVoid,
        1 => TangoAny::DevBoolean(value.as_bool().ok_or("expected a boolean")?),
        2 => TangoAny::DevShort(f64_of(value, "DevShort")? as i16),
        3 => TangoAny::DevLong(f64_of(value, "DevLong")? as i32),
        4 => TangoAny::DevFloat(f64_of(value, "DevFloat")? as f32),
        5 => TangoAny::DevDouble(f64_of(value, "DevDouble")?),
        6 => TangoAny::DevUshort(f64_of(value, "DevUShort")? as u16),
        7 => TangoAny::DevUlong(f64_of(value, "DevULong")? as u32),
        8 | 20 => TangoAny::DevString(str_of(value, "DevString")?),
        9 => TangoAny::DevVarCharArray(
            arr_of(value, "DevVarCharArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "byte")? as u8))
                .collect::<Result<_, String>>()?,
        ),
        10 => TangoAny::DevVarShortArray(
            arr_of(value, "DevVarShortArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "short")? as i16))
                .collect::<Result<_, String>>()?,
        ),
        11 => TangoAny::DevVarLongArray(
            arr_of(value, "DevVarLongArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "long")? as i32))
                .collect::<Result<_, String>>()?,
        ),
        12 => TangoAny::DevVarFloatArray(
            arr_of(value, "DevVarFloatArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "float")? as f32))
                .collect::<Result<_, String>>()?,
        ),
        13 => TangoAny::DevVarDoubleArray(
            arr_of(value, "DevVarDoubleArray")?
                .iter()
                .map(|v| f64_of(v, "double"))
                .collect::<Result<_, String>>()?,
        ),
        14 => TangoAny::DevVarUshortArray(
            arr_of(value, "DevVarUShortArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "ushort")? as u16))
                .collect::<Result<_, String>>()?,
        ),
        15 => TangoAny::DevVarUlongArray(
            arr_of(value, "DevVarULongArray")?
                .iter()
                .map(|v| Ok(f64_of(v, "ulong")? as u32))
                .collect::<Result<_, String>>()?,
        ),
        16 => TangoAny::DevVarStringArray(
            arr_of(value, "DevVarStringArray")?
                .iter()
                .map(|v| str_of(v, "string"))
                .collect::<Result<_, String>>()?,
        ),
        21 => TangoAny::DevVarBooleanArray(
            arr_of(value, "DevVarBooleanArray")?
                .iter()
                .map(|v| v.as_bool().ok_or_else(|| "expected a boolean".to_string()))
                .collect::<Result<_, String>>()?,
        ),
        23 => TangoAny::DevLong64(f64_of(value, "DevLong64")? as i64),
        24 => TangoAny::DevUlong64(f64_of(value, "DevULong64")? as u64),
        25 => TangoAny::DevVarLong64Array(
            arr_of(value, "DevVarLong64Array")?
                .iter()
                .map(|v| Ok(f64_of(v, "long64")? as i64))
                .collect::<Result<_, String>>()?,
        ),
        26 => TangoAny::DevVarUlong64Array(
            arr_of(value, "DevVarULong64Array")?
                .iter()
                .map(|v| Ok(f64_of(v, "ulong64")? as u64))
                .collect::<Result<_, String>>()?,
        ),
        22 => TangoAny::DevUchar(f64_of(value, "DevUChar")? as u8),
        other => {
            return Err(format!(
                "unsupported argin type code {other} ({})",
                type_name(other)
            ))
        }
    })
}

/// [`TangoAny`] -> JSON, generic over every variant this crate's wire types
/// enumerate — used to hand a `command_inout` argout back to the browser
/// without the caller needing to know the command's declared type up front.
pub fn any_to_json(a: &TangoAny) -> Value {
    match a {
        TangoAny::DevVoid => Value::Null,
        TangoAny::DevBoolean(v) => json!(v),
        TangoAny::DevShort(v) => json!(v),
        TangoAny::DevLong(v) => json!(v),
        TangoAny::DevFloat(v) => json!(v),
        TangoAny::DevDouble(v) => json!(v),
        TangoAny::DevUshort(v) => json!(v),
        TangoAny::DevUlong(v) => json!(v),
        TangoAny::DevUchar(v) => json!(v),
        TangoAny::DevLong64(v) => json!(v),
        TangoAny::DevUlong64(v) => json!(v),
        TangoAny::DevString(v) => json!(v),
        TangoAny::DevState(v) => json!({"code": v, "name": type_name(19)}),
        TangoAny::DevEncoded(e) => {
            json!({"format": e.encoded_format, "bytes": e.encoded_data.len()})
        }
        TangoAny::DevVarStringArray(v) => json!(v),
        TangoAny::DevVarShortArray(v) => json!(v),
        TangoAny::DevVarLongArray(v) => json!(v),
        TangoAny::DevVarUshortArray(v) => json!(v),
        TangoAny::DevVarUlongArray(v) => json!(v),
        TangoAny::DevVarLong64Array(v) => json!(v),
        TangoAny::DevVarUlong64Array(v) => json!(v),
        TangoAny::DevVarFloatArray(v) => json!(v),
        TangoAny::DevVarBooleanArray(v) => json!(v),
        TangoAny::DevVarDoubleArray(v) => json!(v),
        TangoAny::DevVarCharArray(v) => json!(v),
        TangoAny::DevVarLongStringArray(v) => json!({"lvalue": v.lvalue, "svalue": v.svalue}),
        TangoAny::DevVarDoubleStringArray(v) => json!({"dvalue": v.dvalue, "svalue": v.svalue}),
    }
}

/// [`AttrValUnion`] -> JSON — an attribute's value payload, read side.
pub fn attr_value_to_json(v: &AttrValUnion) -> Value {
    match v {
        AttrValUnion::ATT_BOOL(v) => json!(v),
        AttrValUnion::ATT_SHORT(v) => json!(v),
        AttrValUnion::ATT_LONG(v) => json!(v),
        AttrValUnion::ATT_LONG64(v) => json!(v),
        AttrValUnion::ATT_FLOAT(v) => json!(v),
        AttrValUnion::ATT_DOUBLE(v) => json!(v),
        AttrValUnion::ATT_UCHAR(v) => json!(v),
        AttrValUnion::ATT_USHORT(v) => json!(v),
        AttrValUnion::ATT_ULONG(v) => json!(v),
        AttrValUnion::ATT_ULONG64(v) => json!(v),
        AttrValUnion::ATT_STRING(v) => json!(v),
        AttrValUnion::ATT_STATE(v) => json!(v.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>()),
        AttrValUnion::DEVICE_STATE(s) => json!(format!("{s:?}")),
        AttrValUnion::ATT_ENCODED(v) => {
            json!(v
                .iter()
                .map(|e| json!({"format": e.encoded_format, "bytes": e.encoded_data.len()}))
                .collect::<Vec<_>>())
        }
        AttrValUnion::ATT_NO_DATA(_) => Value::Null,
    }
}

/// Build the [`AttrValUnion`] a `write_attribute` needs from this attribute's
/// `data_type` (from its own [`AttributeConfig`], discovered — never
/// hardcoded) plus a JSON scalar (SCALAR format) or array (SPECTRUM/IMAGE)
/// the browser posted.
pub fn attr_value_from_json(
    data_type: i32,
    values: &[f64],
    strings: &[String],
    bools: &[bool],
) -> Result<AttrValUnion, String> {
    Ok(match data_type {
        1 => AttrValUnion::ATT_BOOL(bools.to_vec()),
        2 => AttrValUnion::ATT_SHORT(values.iter().map(|v| *v as i16).collect()),
        3 => AttrValUnion::ATT_LONG(values.iter().map(|v| *v as i32).collect()),
        4 => AttrValUnion::ATT_FLOAT(values.iter().map(|v| *v as f32).collect()),
        5 => AttrValUnion::ATT_DOUBLE(values.to_vec()),
        6 => AttrValUnion::ATT_USHORT(values.iter().map(|v| *v as u16).collect()),
        7 => AttrValUnion::ATT_ULONG(values.iter().map(|v| *v as u32).collect()),
        8 => AttrValUnion::ATT_STRING(strings.to_vec()),
        22 => AttrValUnion::ATT_UCHAR(values.iter().map(|v| *v as u8).collect()),
        23 => AttrValUnion::ATT_LONG64(values.iter().map(|v| *v as i64).collect()),
        24 => AttrValUnion::ATT_ULONG64(values.iter().map(|v| *v as u64).collect()),
        other => {
            return Err(format!(
                "unsupported attribute data_type {other} ({})",
                type_name(other)
            ))
        }
    })
}

/// Pull a flat `values`/`strings`/`bools` triple out of whatever JSON shape
/// the browser posted for an attribute write (`{"value": <scalar-or-array>}`)
/// — one scalar becomes a one-element vector, matching every Tango SCALAR
/// write on the wire.
pub fn split_write_value(value: &Value) -> (Vec<f64>, Vec<String>, Vec<bool>) {
    let items: Vec<&Value> = match value.as_array() {
        Some(a) => a.iter().collect(),
        None => vec![value],
    };
    let values = items.iter().filter_map(|v| v.as_f64()).collect();
    let strings = items
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let bools = items.iter().filter_map(|v| v.as_bool()).collect();
    (values, strings, bools)
}

/// Every field of the attribute JSON except `value` — the part the inline-JSON
/// and binary-frame shapes share verbatim. Only `value` legitimately diverges
/// (inline number array vs `__bin__` descriptor), so the callers supply it and
/// this envelope is defined once.
fn attribute_envelope(a: &Attribute, value: Value) -> Value {
    json!({
        "name": a.name,
        "value": value,
        "quality": format!("{:?}", a.quality),
        "time_sec": a.time.tv_sec,
        "r_dim": {"x": a.r_dim.dim_x, "y": a.r_dim.dim_y},
        "w_dim": {"x": a.w_dim.dim_x, "y": a.w_dim.dim_y},
        "errors": a.err_list.iter().map(|e| json!({
            "reason": e.reason, "desc": e.desc, "origin": e.origin, "severity": format!("{:?}", e.severity),
        })).collect::<Vec<_>>(),
    })
}

pub fn attribute_to_json(a: &Attribute) -> Value {
    attribute_envelope(a, attr_value_to_json(&a.value))
}

/// A bulk numeric attribute value as `(dtype, element_count, raw LE bytes)` —
/// the borrow that the WebSocket frame appends verbatim (a memcpy, no decimal
/// formatting). `Cow::Borrowed` reinterprets the `Vec<T>` in place via
/// `bytemuck`; only `ATT_BOOL` needs an owned copy (Rust `bool` isn't `Pod`).
/// Returns `None` for the non-numeric variants (strings/states/no-data), which
/// stay inline JSON. Byte order is native — assumed little-endian on both the
/// server and every realistic browser, which the typed-array decode relies on.
fn bulk_payload(v: &AttrValUnion) -> Option<(&'static str, usize, Cow<'_, [u8]>)> {
    Some(match v {
        AttrValUnion::ATT_UCHAR(x) => ("u8", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_SHORT(x) => ("i16", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_USHORT(x) => ("u16", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_LONG(x) => ("i32", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_ULONG(x) => ("u32", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_LONG64(x) => ("i64", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_ULONG64(x) => ("u64", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_FLOAT(x) => ("f32", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_DOUBLE(x) => ("f64", x.len(), Cow::Borrowed(bytemuck::cast_slice(x))),
        AttrValUnion::ATT_BOOL(x) => (
            "bool",
            x.len(),
            Cow::Owned(x.iter().map(|b| *b as u8).collect()),
        ),
        // Non-numeric variants stay inline JSON. Listed explicitly (rather than
        // a `_` catch-all) so adding a numeric `AttrValUnion` variant is a
        // compile error here until it's given a dtype, instead of silently
        // losing the binary-transport win.
        AttrValUnion::ATT_STRING(_)
        | AttrValUnion::ATT_STATE(_)
        | AttrValUnion::DEVICE_STATE(_)
        | AttrValUnion::ATT_ENCODED(_)
        | AttrValUnion::ATT_NO_DATA(_) => return None,
    })
}

/// Value payload for the WebSocket frame: the inline-JSON [`attr_value_to_json`]
/// for scalars and small arrays, but for large numeric arrays (and `DevEncoded`
/// image bytes) a `{"__bin__": {dtype, off, len}}` descriptor whose raw bytes
/// are appended to `payloads` — the offset is into the frame's trailing binary
/// region. This is where the server-CPU win lives: no `Value` tree of a million
/// `Number` nodes and no decimal formatting for the big arrays, just a slice
/// handed to the frame writer. The browser reads the descriptor and views the
/// bytes as a typed array (zero-copy) for the eventual visualization.
pub fn attr_value_to_json_bin<'a>(
    v: &'a AttrValUnion,
    payloads: &mut Vec<Cow<'a, [u8]>>,
    off: &mut usize,
) -> Value {
    // DevEncoded carries the raw image bytes (JPEG/RGB/GRAY...) — ship them as
    // binary rather than the old `{format, bytes: len}` summary that dropped
    // the pixels entirely; this is exactly the payload the viz path wants.
    if let AttrValUnion::ATT_ENCODED(list) = v {
        return json!(list
            .iter()
            .map(|e| {
                let bytes: &[u8] = &e.encoded_data;
                if bytes.is_empty() {
                    return json!({"format": e.encoded_format, "bytes": 0});
                }
                let d = json!({
                    "format": e.encoded_format,
                    "__bin__": {"dtype": "u8", "off": *off, "len": bytes.len()},
                });
                payloads.push(Cow::Borrowed(bytes));
                *off += bytes.len();
                d
            })
            .collect::<Vec<_>>());
    }

    let Some((dtype, len, bytes)) = bulk_payload(v) else {
        return attr_value_to_json(v); // strings / states / no-data: inline
    };
    if len <= INLINE_MAX {
        return attr_value_to_json(v); // small: cheap to format, keep readable
    }
    let byte_len = bytes.len();
    let descriptor = json!({"__bin__": {"dtype": dtype, "off": *off, "len": len}});
    payloads.push(bytes);
    *off += byte_len;
    descriptor
}

/// [`attribute_to_json`] for the WebSocket frame — same [`attribute_envelope`],
/// but the `value` field routes through [`attr_value_to_json_bin`] so a large
/// array becomes a binary descriptor instead of an inline JSON number array.
pub fn attribute_to_json_bin<'a>(
    a: &'a Attribute,
    payloads: &mut Vec<Cow<'a, [u8]>>,
    off: &mut usize,
) -> Value {
    attribute_envelope(a, attr_value_to_json_bin(&a.value, payloads, off))
}

pub fn attribute_config_to_json(c: &AttributeConfig) -> Value {
    json!({
        "name": c.name,
        "writable": format!("{:?}", c.writable),
        "data_format": format!("{:?}", c.data_format),
        "data_type": c.data_type,
        "data_type_name": type_name(c.data_type),
        "max_dim_x": c.max_dim_x,
        "max_dim_y": c.max_dim_y,
        "description": c.description,
        "label": c.label,
        "unit": c.unit,
        "format": c.format,
        "min_value": c.min_value,
        "max_value": c.max_value,
        "min_alarm": c.min_alarm,
        "max_alarm": c.max_alarm,
        "writable_attr_name": c.writable_attr_name,
        "level": c.level.map(|l| format!("{l:?}")),
        "memorized": c.memorized,
        "enum_labels": c.enum_labels,
    })
}

pub fn command_info_to_json(c: &DevCmdInfo) -> Value {
    json!({
        "cmd_name": c.cmd_name,
        "in_type": c.in_type,
        "in_type_name": type_name(c.in_type),
        "out_type": c.out_type,
        "out_type_name": type_name(c.out_type),
        "in_type_desc": c.in_type_desc,
        "out_type_desc": c.out_type_desc,
    })
}
