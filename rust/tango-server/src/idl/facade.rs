// Generated facade for the versioned Tango IDL operations.
#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    unused_imports,
    unused_variables
)]

use super::server::*;
use tango_types::canonical::ProjectError;
use tango_types::generated::*;

/// Map a canonical lift/projection failure to a Tango `DevFailed`. A device that
/// implements one canonical method is served over every wire version; when a
/// value cannot satisfy a version it is asked for (a required field the value
/// never carried, or a value with no counterpart in that version's carrier), the
/// facade returns a fault — never a panic at the dispatch boundary.
fn project_fault(e: ProjectError) -> DevFailed {
    let (reason, desc) = match e {
        ProjectError::Unresolved(field) => (
            "API_UnresolvedCanonicalField",
            format!("canonical field `{field}` is unresolved for this attribute version"),
        ),
        ProjectError::Unmappable(what) => (
            "API_UnmappableCanonicalValue",
            format!("{what} has no counterpart in this version's carrier"),
        ),
    };
    DevFailed {
        errors: vec![DevError {
            reason: reason.to_string(),
            severity: ErrSeverity::ERR,
            desc,
            origin: "Tango.Facade projection".to_string(),
        }],
    }
}

/// Implement one canonical method per concept/verb; `Facade<Self>` then answers
/// every versioned wire operation by lifting requests in and projecting replies.
pub trait TangoDevice {
    fn command_inout(&mut self, command: &str, argin: TangoAny) -> Result<TangoAny, DevFailed>;
    fn read_attribute(
        &mut self,
        name: &str,
    ) -> Result<tango_types::canonical::Attribute, DevFailed>;
    fn read_attribute_config(
        &mut self,
        name: &str,
    ) -> Result<tango_types::canonical::AttributeConfig, DevFailed>;
    fn write_attribute(
        &mut self,
        value: &tango_types::canonical::Attribute,
    ) -> Result<(), DevFailed>;
    fn write_attribute_config(
        &mut self,
        value: &tango_types::canonical::AttributeConfig,
    ) -> Result<(), DevFailed>;
    fn write_read_attribute(
        &mut self,
        value: &tango_types::canonical::Attribute,
    ) -> Result<tango_types::canonical::Attribute, DevFailed>;
}

/// Wraps a canonical `TangoDevice` and implements the versioned wire traits by
/// lifting each request in and projecting each reply to the wire carrier.
pub struct Facade<D: TangoDevice>(pub D);

impl<D: TangoDevice> Device for Facade<D> {
    fn command_inout(&mut self, a0: String, a1: TangoAny) -> Result<TangoAny, DevFailed> {
        self.0.command_inout(&a0, a1)
    }

    fn get_attribute_config(&mut self, a0: Vec<String>) -> Result<Vec<AttributeConfig>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute_config(n)?;
                tango_types::canonical::project_AttributeConfig(&v).map_err(project_fault)
            })
            .collect()
    }

    fn read_attributes(&mut self, a0: Vec<String>) -> Result<Vec<AttributeValue>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute(n)?;
                tango_types::canonical::project_AttributeValue(&v).map_err(project_fault)
            })
            .collect()
    }

    fn set_attribute_config(&mut self, a0: Vec<AttributeConfig>) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeConfig(c);
            self.0.write_attribute_config(&value)?;
        }
        Ok(())
    }

    fn write_attributes(&mut self, a0: Vec<AttributeValue>) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeValue(c).map_err(project_fault)?;
            self.0.write_attribute(&value)?;
        }
        Ok(())
    }
}

impl<D: TangoDevice> Device_2 for Facade<D> {
    fn command_inout_2(
        &mut self,
        a0: String,
        a1: TangoAny,
        _a2: DevSource,
    ) -> Result<TangoAny, DevFailed> {
        self.0.command_inout(&a0, a1)
    }

    fn get_attribute_config_2(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_2>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute_config(n)?;
                tango_types::canonical::project_AttributeConfig_2(&v).map_err(project_fault)
            })
            .collect()
    }

    fn read_attributes_2(
        &mut self,
        a0: Vec<String>,
        _a1: DevSource,
    ) -> Result<Vec<AttributeValue>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute(n)?;
                tango_types::canonical::project_AttributeValue(&v).map_err(project_fault)
            })
            .collect()
    }
}

impl<D: TangoDevice> Device_3 for Facade<D> {
    fn get_attribute_config_3(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_3>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute_config(n)?;
                tango_types::canonical::project_AttributeConfig_3(&v).map_err(project_fault)
            })
            .collect()
    }

    fn read_attributes_3(
        &mut self,
        a0: Vec<String>,
        _a1: DevSource,
    ) -> Result<Vec<AttributeValue_3>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute(n)?;
                tango_types::canonical::project_AttributeValue_3(&v).map_err(project_fault)
            })
            .collect()
    }

    fn set_attribute_config_3(&mut self, a0: Vec<AttributeConfig_3>) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeConfig_3(c);
            self.0.write_attribute_config(&value)?;
        }
        Ok(())
    }

    fn write_attributes_3(&mut self, a0: Vec<AttributeValue>) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeValue(c).map_err(project_fault)?;
            self.0.write_attribute(&value)?;
        }
        Ok(())
    }
}

impl<D: TangoDevice> Device_4 for Facade<D> {
    fn command_inout_4(
        &mut self,
        a0: String,
        a1: TangoAny,
        _a2: DevSource,
        _a3: ClntIdent,
    ) -> Result<TangoAny, DevFailed> {
        self.0.command_inout(&a0, a1)
    }

    fn read_attributes_4(
        &mut self,
        a0: Vec<String>,
        _a1: DevSource,
        _a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_4>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute(n)?;
                tango_types::canonical::project_AttributeValue_4(&v).map_err(project_fault)
            })
            .collect()
    }

    fn set_attribute_config_4(
        &mut self,
        a0: Vec<AttributeConfig_3>,
        _a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeConfig_3(c);
            self.0.write_attribute_config(&value)?;
        }
        Ok(())
    }

    fn write_attributes_4(
        &mut self,
        a0: Vec<AttributeValue_4>,
        _a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeValue_4(c);
            self.0.write_attribute(&value)?;
        }
        Ok(())
    }

    fn write_read_attributes_4(
        &mut self,
        a0: Vec<AttributeValue_4>,
        _a1: ClntIdent,
    ) -> Result<Vec<AttributeValue_4>, DevFailed> {
        a0.iter()
            .map(|c| {
                let value = tango_types::canonical::lift_AttributeValue_4(c);
                let out = self.0.write_read_attribute(&value)?;
                tango_types::canonical::project_AttributeValue_4(&out).map_err(project_fault)
            })
            .collect()
    }
}

impl<D: TangoDevice> Device_5 for Facade<D> {
    fn get_attribute_config_5(
        &mut self,
        a0: Vec<String>,
    ) -> Result<Vec<AttributeConfig_5>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute_config(n)?;
                tango_types::canonical::project_AttributeConfig_5(&v).map_err(project_fault)
            })
            .collect()
    }

    fn read_attributes_5(
        &mut self,
        a0: Vec<String>,
        _a1: DevSource,
        _a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_5>, DevFailed> {
        a0.iter()
            .map(|n| {
                let v = self.0.read_attribute(n)?;
                tango_types::canonical::project_AttributeValue_5(&v).map_err(project_fault)
            })
            .collect()
    }

    fn set_attribute_config_5(
        &mut self,
        a0: Vec<AttributeConfig_5>,
        _a1: ClntIdent,
    ) -> Result<(), DevFailed> {
        for c in a0.iter() {
            let value = tango_types::canonical::lift_AttributeConfig_5(c);
            self.0.write_attribute_config(&value)?;
        }
        Ok(())
    }

    fn write_read_attributes_5(
        &mut self,
        a0: Vec<AttributeValue_4>,
        _a1: Vec<String>,
        _a2: ClntIdent,
    ) -> Result<Vec<AttributeValue_5>, DevFailed> {
        a0.iter()
            .map(|c| {
                let value = tango_types::canonical::lift_AttributeValue_4(c);
                let out = self.0.write_read_attribute(&value)?;
                tango_types::canonical::project_AttributeValue_5(&out).map_err(project_fault)
            })
            .collect()
    }
}
