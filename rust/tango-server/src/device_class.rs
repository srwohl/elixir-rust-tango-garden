use std::collections::HashMap;

use tango_types::generated::{DevFailed, TangoAny};

use crate::{
    attribute::{AttributeSpec, LongAttribute},
    device::{DeviceContext, DeviceImpl, DeviceProperties},
    dispatch::dev_failed,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SerialModel {
    #[default]
    ByDevice,
    ByClass,
}

/// Tango CmdArgType codes (not CORBA TypeCode discriminants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSignature {
    pub in_type: i32,
    pub out_type: i32,
}

impl CommandSignature {
    pub const VOID_TO_LONG_ARRAY: Self = Self {
        in_type: 0,
        out_type: 11,
    };
}

mod command_value {
    use tango_types::generated::{
        DevEncoded, DevState, DevVarDoubleStringArray, DevVarLongStringArray, TangoAny,
    };

    pub trait CommandValue: Sized {
        const CODE: i32;
        fn from_any(value: TangoAny) -> Option<Self>;
        fn into_any(self) -> TangoAny;
    }

    macro_rules! command_values {
        ($($ty:ty => $variant:ident, $code:literal;)+) => {
            pub(crate) fn code(value: &TangoAny) -> i32 {
                match value {
                    TangoAny::DevVoid => <() as CommandValue>::CODE,
                    TangoAny::DevState(_) => DevState::CODE,
                    $(TangoAny::$variant(_) => <$ty as CommandValue>::CODE,)+
                }
            }

            $(
                impl CommandValue for $ty {
                    const CODE: i32 = $code;

                    fn from_any(value: TangoAny) -> Option<Self> {
                        match value {
                            TangoAny::$variant(value) => Some(value),
                            _ => None,
                        }
                    }

                    fn into_any(self) -> TangoAny {
                        TangoAny::$variant(self)
                    }
                }
            )+
        };
    }

    command_values! {
        bool   => DevBoolean, 1;
        i16    => DevShort,   2;
        i32    => DevLong,    3;
        f32    => DevFloat,   4;
        f64    => DevDouble,  5;
        u16    => DevUshort,  6;
        u32    => DevUlong,   7;
        String => DevString,  8;
        Vec<u8>     => DevVarCharArray,    9;
        Vec<i16>    => DevVarShortArray,  10;
        Vec<i32>    => DevVarLongArray,   11;
        Vec<f32>    => DevVarFloatArray,  12;
        Vec<f64>    => DevVarDoubleArray, 13;
        Vec<u16>    => DevVarUshortArray, 14;
        Vec<u32>    => DevVarUlongArray,  15;
        Vec<String> => DevVarStringArray, 16;
        DevVarLongStringArray   => DevVarLongStringArray,   17;
        DevVarDoubleStringArray => DevVarDoubleStringArray, 18;
        Vec<bool> => DevVarBooleanArray, 21;
        u8  => DevUchar,   22;
        i64 => DevLong64,  23;
        u64 => DevUlong64, 24;
        Vec<i64> => DevVarLong64Array,  25;
        Vec<u64> => DevVarUlong64Array, 26;
        DevEncoded => DevEncoded, 28;
    }

    impl CommandValue for () {
        const CODE: i32 = 0;

        fn from_any(value: TangoAny) -> Option<Self> {
            matches!(value, TangoAny::DevVoid).then_some(())
        }

        fn into_any(self) -> TangoAny {
            TangoAny::DevVoid
        }
    }

    impl CommandValue for DevState {
        const CODE: i32 = 19;

        fn from_any(value: TangoAny) -> Option<Self> {
            use DevState::*;
            const STATES: [DevState; 14] = [
                ON, OFF, CLOSE, OPEN, INSERT, EXTRACT, MOVING, STANDBY, FAULT, INIT, RUNNING,
                ALARM, DISABLE, UNKNOWN,
            ];
            match value {
                TangoAny::DevState(ordinal) => STATES.get(ordinal as usize).copied(),
                _ => None,
            }
        }

        fn into_any(self) -> TangoAny {
            TangoAny::DevState(self as u32)
        }
    }
}

pub(crate) use command_value::code as command_type;
use command_value::CommandValue;

type Execute<D> =
    dyn Fn(&mut D, TangoAny, &DeviceContext<'_>) -> Result<TangoAny, DevFailed> + Send + Sync;

pub struct CommandSpec<D: DeviceImpl> {
    execute: Box<Execute<D>>,
    pub is_allowed: Box<dyn Fn(&D) -> bool + Send + Sync>,
    pub signature: Option<CommandSignature>,
}

impl<D: DeviceImpl> CommandSpec<D> {
    pub fn new(
        execute: impl Fn(&mut D, TangoAny) -> Result<TangoAny, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::new_with_context(move |device, value, _| execute(device, value))
    }

    fn new_with_context(
        execute: impl Fn(&mut D, TangoAny, &DeviceContext<'_>) -> Result<TangoAny, DevFailed>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            execute: Box::new(execute),
            is_allowed: Box::new(|_| true),
            signature: None,
        }
    }

    /// Call the underlying command handler without a server or its resources.
    /// Use the server dispatch path for permission checks and device context.
    pub fn execute(&self, device: &mut D, value: TangoAny) -> Result<TangoAny, DevFailed> {
        let properties = DeviceProperties::default();
        self.execute_with_context(device, value, &DeviceContext::without_events(&properties))
    }

    pub(crate) fn execute_with_context(
        &self,
        device: &mut D,
        value: TangoAny,
        context: &DeviceContext<'_>,
    ) -> Result<TangoAny, DevFailed> {
        (self.execute)(device, value, context)
    }

    /// Register a command whose Tango signature is inferred from its Rust input and output.
    /// Use `()` for DevVoid. Scalars use the corresponding Rust primitives (`String`
    /// for DevString), arrays use `Vec<T>`, and state, encoded and mixed arrays use the
    /// generated `DevState`, `DevEncoded` and `DevVar*StringArray` types.
    /// Only types with a generated `TangoAny` carrier are supported.
    pub fn typed<I: CommandValue, O: CommandValue>(
        execute: impl Fn(&mut D, I) -> Result<O, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::typed_with_context(move |device, value, _| execute(device, value))
    }

    /// Register a typed command that can use device resources, such as
    /// pushing a change event directly.
    pub fn typed_with_context<I: CommandValue, O: CommandValue>(
        execute: impl Fn(&mut D, I, &DeviceContext<'_>) -> Result<O, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::new_with_context(move |author, value, context| {
            let input = I::from_any(value).ok_or_else(|| {
                dev_failed(
                    "API_IncompatibleCmdArgumentType",
                    format!(
                        "Command input is not a valid value of Tango type {}",
                        I::CODE
                    ),
                )
            })?;
            execute(author, input, context).map(O::into_any)
        })
        .with_signature(CommandSignature {
            in_type: I::CODE,
            out_type: O::CODE,
        })
    }

    pub fn with_signature(mut self, signature: CommandSignature) -> Self {
        self.signature = Some(signature);
        self
    }

    pub fn with_is_allowed(
        mut self,
        is_allowed: impl Fn(&D) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.is_allowed = Box::new(is_allowed);
        self
    }

    pub fn void_to_long_array(
        execute: impl Fn(&mut D) -> Result<Vec<i32>, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::new(move |author, _| execute(author).map(TangoAny::DevVarLongArray))
            .with_signature(CommandSignature::VOID_TO_LONG_ARRAY)
    }
}

pub struct DeviceClassSpec<D: DeviceImpl> {
    pub commands: HashMap<String, CommandSpec<D>>,
    pub attributes: HashMap<String, AttributeSpec<D>>,
    pub serial_model: SerialModel,
    /// Names requested from the Database and their compiled fallback values.
    pub property_defaults: HashMap<String, Vec<String>>,
}

impl<D: DeviceImpl> Default for DeviceClassSpec<D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<D: DeviceImpl> DeviceClassSpec<D> {
    pub fn new() -> Self {
        Self {
            commands: HashMap::new(),
            attributes: HashMap::new(),
            serial_model: SerialModel::ByDevice,
            property_defaults: HashMap::new(),
        }
    }

    pub fn command(mut self, name: impl Into<String>, spec: CommandSpec<D>) -> Self {
        self.commands.insert(name.into(), spec);
        self
    }

    /// Register a typed attribute alongside the class's other attributes.
    pub fn attribute(mut self, name: impl Into<String>, spec: impl Into<AttributeSpec<D>>) -> Self {
        self.attributes.insert(name.into(), spec.into());
        self
    }

    /// Register a scalar attribute whose change events are pushed explicitly.
    /// Use the same key with `DeviceContext::change_publisher` to publish.
    #[cfg(feature = "events")]
    pub fn change_attribute<T: crate::attribute::PushScalar>(
        self,
        event: crate::ChangeEvent<T>,
        spec: crate::attribute::TypedAttribute<D, T>,
    ) -> Self {
        self.attribute(event.name(), spec.manual_change_events())
    }

    pub fn scalar_long_attribute(self, name: impl Into<String>, spec: LongAttribute<D>) -> Self {
        self.attribute(name, spec)
    }

    /// Declare a startup property. An empty list means no compiled default.
    /// The Database may override it at class scope and then at device scope.
    pub fn property<S: Into<String>>(
        mut self,
        name: impl Into<String>,
        defaults: impl IntoIterator<Item = S>,
    ) -> Self {
        self.property_defaults
            .insert(name.into(), defaults.into_iter().map(Into::into).collect());
        self
    }

    pub(crate) fn default_properties(&self) -> DeviceProperties {
        let mut properties = DeviceProperties::default();
        for (name, defaults) in &self.property_defaults {
            properties.set(name, defaults.clone());
        }
        properties
    }

    pub fn serialization(mut self, model: SerialModel) -> Self {
        self.serial_model = model;
        self
    }
}

#[cfg(test)]
mod tests {
    use tango_types::generated::{DevState, DevVarLongStringArray};

    use super::*;

    struct Device(f64);
    impl DeviceImpl for Device {}

    #[test]
    fn typed_command_infers_signature_and_rejects_mismatched_any() {
        let class = DeviceClassSpec::new().command(
            "scale",
            CommandSpec::typed(|d: &mut Device, input: f64| -> Result<f64, DevFailed> {
                d.0 *= input;
                Ok(d.0)
            }),
        );
        let spec = &class.commands["scale"];
        assert_eq!(
            spec.signature,
            Some(CommandSignature {
                in_type: 5,
                out_type: 5
            })
        );
        let mut d = Device(3.0);
        let wrong = spec.execute(&mut d, TangoAny::DevFloat(2.0)).unwrap_err();
        assert_eq!(wrong.errors[0].reason, "API_IncompatibleCmdArgumentType");
        assert_eq!(d.0, 3.0);
        assert_eq!(
            spec.execute(&mut d, TangoAny::DevDouble(2.0)).unwrap(),
            TangoAny::DevDouble(6.0)
        );
        assert_eq!(d.0, 6.0);
    }

    #[test]
    fn typed_commands_use_void_state_array_and_struct_carriers() {
        let state = CommandSpec::typed(|_: &mut Device, _: ()| Ok(DevState::ALARM));
        assert_eq!(
            state.signature,
            Some(CommandSignature {
                in_type: 0,
                out_type: 19
            })
        );
        assert_eq!(
            state.execute(&mut Device(0.0), TangoAny::DevVoid).unwrap(),
            TangoAny::DevState(11)
        );
        let state_input = CommandSpec::typed(|_: &mut Device, input: DevState| {
            assert_eq!(input, DevState::OFF);
            Ok(())
        });
        let error = state_input
            .execute(&mut Device(0.0), TangoAny::DevState(14))
            .unwrap_err();
        assert_eq!(error.errors[0].reason, "API_IncompatibleCmdArgumentType");
        assert_eq!(
            state_input
                .execute(&mut Device(0.0), TangoAny::DevState(1))
                .unwrap(),
            TangoAny::DevVoid
        );

        let mixed = CommandSpec::typed(|_: &mut Device, input: Vec<u8>| {
            Ok(DevVarLongStringArray {
                lvalue: input.into_iter().map(i32::from).collect(),
                svalue: vec!["raw".into()],
            })
        });
        assert_eq!(
            mixed.signature,
            Some(CommandSignature {
                in_type: 9,
                out_type: 17
            })
        );
        assert_eq!(
            mixed
                .execute(&mut Device(0.0), TangoAny::DevVarCharArray(vec![1, 255]))
                .unwrap(),
            TangoAny::DevVarLongStringArray(DevVarLongStringArray {
                lvalue: vec![1, 255],
                svalue: vec!["raw".into()]
            })
        );
    }

    #[test]
    fn typed_command_preserves_author_error_and_permission_callback() {
        let denied = dev_failed("AuthorError", "command failed");
        let expected = denied.clone();
        let spec = CommandSpec::typed(move |_: &mut Device, _: bool| -> Result<u64, DevFailed> {
            Err(denied.clone())
        })
        .with_is_allowed(|d| d.0 > 0.0);
        assert!(!(spec.is_allowed)(&Device(0.0)));
        let mut d = Device(1.0);
        assert!((spec.is_allowed)(&d));
        assert_eq!(
            spec.execute(&mut d, TangoAny::DevBoolean(false))
                .unwrap_err(),
            expected
        );
    }
}
