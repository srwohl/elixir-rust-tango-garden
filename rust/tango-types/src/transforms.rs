//! Hand-written projection transforms — the projection-layer counterpart to
//! `cdr.rs`. When a carrier's relation to the canonical model is *not* a
//! mechanical direct/absent field map — a field whose type changed, or a whole
//! carrier whose shape differs — the semantic map routes it here: `:via` for a
//! single field, `:custom` for a whole carrier. Everything else is generated in
//! `canonical.rs`. This is the only hand-written projection logic.
#![allow(non_snake_case)]

use crate::canonical::{Attribute, ProjectError};
use crate::generated::*;

// ---- value: legacy CORBA `any` <-> modern AttrValUnion --------------------
// Tango attribute values are arrays, so only the `DevVar*Array` Any carriers
// align with an `AttrValUnion` case. Scalars / state / encoded have no
// counterpart on one side or the other and are reported `Unmappable` — the
// misalignment between the two value models made explicit, never papered over.
// The macro defines both directions from one table, so they stay inverses.
macro_rules! attr_value_map {
    ($($any:ident <=> $att:ident),* $(,)?) => {
        pub fn attr_value_lift(v: &TangoAny) -> Result<AttrValUnion, ProjectError> {
            Ok(match v {
                $( TangoAny::$any(x) => AttrValUnion::$att(x.clone()), )*
                _ => return Err(ProjectError::Unmappable(
                    "attr value: this Any carrier has no AttrValUnion case",
                )),
            })
        }
        pub fn attr_value_project(v: &AttrValUnion) -> Result<TangoAny, ProjectError> {
            Ok(match v {
                $( AttrValUnion::$att(x) => TangoAny::$any(x.clone()), )*
                _ => return Err(ProjectError::Unmappable(
                    "attr value: this AttrValUnion case has no Any carrier",
                )),
            })
        }
    };
}

attr_value_map! {
    DevVarBooleanArray <=> ATT_BOOL,
    DevVarShortArray   <=> ATT_SHORT,
    DevVarLongArray    <=> ATT_LONG,
    DevVarLong64Array  <=> ATT_LONG64,
    DevVarFloatArray   <=> ATT_FLOAT,
    DevVarDoubleArray  <=> ATT_DOUBLE,
    DevVarCharArray    <=> ATT_UCHAR,
    DevVarUshortArray  <=> ATT_USHORT,
    DevVarUlongArray   <=> ATT_ULONG,
    DevVarUlong64Array <=> ATT_ULONG64,
    DevVarStringArray  <=> ATT_STRING,
}

// ---- base AttributeValue (:custom) ----------------------------------------
// Base has a single flat dimension (dim_x/dim_y) and no err_list/data_format/
// data_type; canonical carries read+write `AttributeDim`s. Lift maps the flat
// dim into r_dim, zeroes w_dim, and leaves the newer fields unresolved; project
// takes r_dim back to the flat pair and drops what base cannot hold.
pub fn lift_AttributeValue(c: &AttributeValue) -> Result<Attribute, ProjectError> {
    Ok(Attribute {
        value: attr_value_lift(&c.value)?,
        quality: c.quality.clone(),
        time: c.time.clone(),
        name: c.name.clone(),
        r_dim: AttributeDim {
            dim_x: c.dim_x,
            dim_y: c.dim_y,
        },
        w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        err_list: Vec::new(),
        data_format: None,
        data_type: None,
    })
}

pub fn project_AttributeValue(a: &Attribute) -> Result<AttributeValue, ProjectError> {
    Ok(AttributeValue {
        value: attr_value_project(&a.value)?,
        quality: a.quality.clone(),
        time: a.time.clone(),
        name: a.name.clone(),
        dim_x: a.r_dim.dim_x,
        dim_y: a.r_dim.dim_y,
    })
}
