use std::marker::PhantomData;
use std::time::{SystemTime, UNIX_EPOCH};

use tango_types::canonical::{Attribute, AttributeConfig};
use tango_types::generated::{
    ArchiveEventProp, AttrDataFormat, AttrQuality, AttrValUnion, AttrWriteType, AttributeAlarm,
    AttributeDim, ChangeEventProp, DevFailed, DispLevel, EventProperties, PeriodicEventProp,
    TimeVal,
};

use crate::{
    device::{DeviceContext, DeviceImpl},
    dispatch::dev_failed,
};

const SCALAR_DIM: AttributeDim = AttributeDim { dim_x: 1, dim_y: 0 };
const NO_DIM: AttributeDim = AttributeDim { dim_x: 0, dim_y: 0 };

/// A read value with optional author-supplied metadata. Use `value.into()` for
/// valid quality and a timestamp assigned by the runtime after the read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttrValue<T = i32> {
    pub value: T,
    pub quality: AttrQuality,
    pub timestamp: Option<SystemTime>,
}

impl<T> From<T> for AttrValue<T> {
    fn from(value: T) -> Self {
        Self {
            value,
            quality: AttrQuality::ATTR_VALID,
            timestamp: None,
        }
    }
}

/// The operation being checked by an attribute's permission callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttReqType {
    Read,
    Write,
}

/// How a writable scalar's memorized setpoint is used at device startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Memorization {
    /// Seed the setpoint from the database and apply it through the setter.
    Restore,
    /// Seed the setpoint from the database without calling the setter.
    SetpointOnly,
}

/// An image with `width * height` values in row-major order.
#[derive(Debug, Clone, PartialEq)]
pub struct Image<T> {
    pub width: usize,
    pub height: usize,
    pub values: Vec<T>,
}

mod codec {
    use super::{AttrValUnion, AttributeDim, Image};
    use tango_types::generated::{DevEncoded, DevState};

    pub trait Element: Clone {
        const CODE: i32;
        const NAME: &'static str;
        const DISPLAY_FORMAT: &'static str;

        fn into_union(values: Vec<Self>) -> AttrValUnion;
        fn as_slice(value: &AttrValUnion) -> Option<&[Self]>;
        fn append(read: &mut AttrValUnion, setpoint: &AttrValUnion) -> bool;
    }

    // DevEncoded is scalar-only in Tango.
    pub trait ArrayElement: Element {}

    macro_rules! elements {
        ($($ty:ty => $case:ident, $code:literal, $name:literal, $format:literal $(, $array:ident)?;)+) => {
            $(
                impl Element for $ty {
                    const CODE: i32 = $code;
                    const NAME: &'static str = $name;
                    const DISPLAY_FORMAT: &'static str = $format;

                    fn into_union(values: Vec<Self>) -> AttrValUnion {
                        AttrValUnion::$case(values)
                    }

                    fn as_slice(value: &AttrValUnion) -> Option<&[Self]> {
                        match value {
                            AttrValUnion::$case(values) => Some(values),
                            _ => None,
                        }
                    }
                    fn append(read: &mut AttrValUnion, setpoint: &AttrValUnion) -> bool {
                        match (read, setpoint) {
                            (AttrValUnion::$case(read), AttrValUnion::$case(setpoint)) => {
                                read.extend_from_slice(setpoint);
                                true
                            }
                            _ => false,
                        }
                    }
                }
                $(impl $array for $ty {})?
            )+
        };
    }

    // Codes are Tango CmdArgType values, not AttrValUnion discriminants.
    elements! {
        bool   => ATT_BOOL,     1, "DevBoolean",    "%s",  ArrayElement;
        i16    => ATT_SHORT,    2, "DevShort",      "%d",  ArrayElement;
        i32    => ATT_LONG,     3, "DevLong (i32)", "%d",  ArrayElement;
        f32    => ATT_FLOAT,    4, "DevFloat",      "%g",  ArrayElement;
        f64    => ATT_DOUBLE,   5, "DevDouble",     "%g",  ArrayElement;
        u16    => ATT_USHORT,   6, "DevUShort",     "%u",  ArrayElement;
        u32    => ATT_ULONG,    7, "DevULong",      "%u",  ArrayElement;
        String => ATT_STRING,   8, "DevString",     "%s",  ArrayElement;
        DevState => ATT_STATE, 19, "DevState",      "%s",  ArrayElement;
        u8     => ATT_UCHAR,   22, "DevUChar",      "%u",  ArrayElement;
        i64    => ATT_LONG64,  23, "DevLong64",     "%lld", ArrayElement;
        u64    => ATT_ULONG64, 24, "DevULong64",    "%llu", ArrayElement;
        DevEncoded => ATT_ENCODED, 28, "DevEncoded", "Not specified";
    }

    #[cfg(feature = "events")]
    pub trait PushScalar: Element {}
    #[cfg(feature = "events")]
    impl PushScalar for i32 {}
    #[cfg(feature = "events")]
    impl PushScalar for f64 {}

    // Only scalars with standard Tango DB string carriers opt in.
    pub trait MemorizedElement: Element {
        #[cfg(feature = "runner")]
        fn to_db_text(&self) -> String;
        #[cfg(feature = "runner")]
        fn from_db_text(text: &str) -> Option<Self>;
    }

    macro_rules! memorized_numbers {
        ($($ty:ty),+ => $format:literal) => {
            $(
                impl MemorizedElement for $ty {
                    #[cfg(feature = "runner")]
                    fn to_db_text(&self) -> String {
                        format!($format, self)
                    }

                    #[cfg(feature = "runner")]
                    fn from_db_text(text: &str) -> Option<Self> {
                        text.trim().parse().ok()
                    }
                }
            )+
        };
    }

    memorized_numbers!(i16, i32, i64, u8, u16, u32, u64 => "{}");
    // Scientific notation keeps very large and very small values compact.
    memorized_numbers!(f32, f64 => "{:e}");

    impl MemorizedElement for bool {
        #[cfg(feature = "runner")]
        fn to_db_text(&self) -> String {
            u8::from(*self).to_string()
        }

        #[cfg(feature = "runner")]
        fn from_db_text(text: &str) -> Option<Self> {
            let text = text.trim();
            if text == "1" || text.eq_ignore_ascii_case("true") {
                Some(true)
            } else if text == "0" || text.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                None
            }
        }
    }

    impl MemorizedElement for String {
        #[cfg(feature = "runner")]
        fn to_db_text(&self) -> String {
            self.clone()
        }

        #[cfg(feature = "runner")]
        fn from_db_text(text: &str) -> Option<Self> {
            Some(text.to_owned())
        }
    }

    pub trait Payload: Sized {
        type Element: Element;

        fn into_parts(self) -> (Vec<Self::Element>, usize, usize);
        fn from_parts(values: &[Self::Element], dim: &AttributeDim) -> Self;
    }

    impl<T: Element> Payload for T {
        type Element = T;

        fn into_parts(self) -> (Vec<T>, usize, usize) {
            (vec![self], 1, 0)
        }

        fn from_parts(values: &[T], _dim: &AttributeDim) -> Self {
            values[0].clone() // The caller has validated the scalar count.
        }
    }

    impl<T: ArrayElement> Payload for Vec<T> {
        type Element = T;

        fn into_parts(self) -> (Vec<T>, usize, usize) {
            let len = self.len();
            (self, len, 0)
        }

        fn from_parts(values: &[T], _dim: &AttributeDim) -> Self {
            values.to_vec()
        }
    }

    impl<T: ArrayElement> Payload for Image<T> {
        type Element = T;

        fn into_parts(self) -> (Vec<T>, usize, usize) {
            (self.values, self.width, self.height)
        }

        fn from_parts(values: &[T], dim: &AttributeDim) -> Self {
            Self {
                width: dim.dim_x as usize,
                height: dim.dim_y as usize,
                values: values.to_vec(),
            }
        }
    }
}

use codec::{ArrayElement, Element, MemorizedElement, Payload};

#[derive(Clone, Copy)]
enum Shape {
    Scalar,
    Spectrum(i32),
    Image(i32, i32),
}

impl Shape {
    fn format(self) -> AttrDataFormat {
        match self {
            Self::Scalar => AttrDataFormat::SCALAR,
            Self::Spectrum(_) => AttrDataFormat::SPECTRUM,
            Self::Image(_, _) => AttrDataFormat::IMAGE,
        }
    }

    fn max_dim(self) -> AttributeDim {
        match self {
            Self::Scalar => SCALAR_DIM,
            Self::Spectrum(dim_x) => AttributeDim { dim_x, dim_y: 0 },
            Self::Image(dim_x, dim_y) => AttributeDim { dim_x, dim_y },
        }
    }

    fn validate_dims(self, width: usize, height: usize, count: usize) -> Option<AttributeDim> {
        let dim_x = i32::try_from(width).ok()?;
        let dim_y = i32::try_from(height).ok()?;
        let max = self.max_dim();
        if dim_x > max.dim_x || dim_y > max.dim_y {
            return None;
        }
        let expected = match self {
            Self::Scalar if dim_x != 1 => return None,
            Self::Scalar | Self::Spectrum(_) => width,
            Self::Image(_, _) => width.checked_mul(height)?,
        };
        (count == expected).then_some(AttributeDim { dim_x, dim_y })
    }

    fn write_dim(self, input: &Attribute, count: usize) -> Result<AttributeDim, DevFailed> {
        let validate = || {
            // Legacy writes use r_dim; newer writes may use w_dim or mirror it
            // in both slots. There is only one payload, so they cannot disagree.
            let dim = if input.r_dim == NO_DIM {
                &input.w_dim
            } else if input.w_dim == NO_DIM || input.r_dim == input.w_dim {
                &input.r_dim
            } else {
                return None;
            };
            // cppTango can leave the format unknown even when writing typed data.
            if input
                .data_format
                .is_some_and(|f| f != AttrDataFormat::FMT_UNKNOWN && f != self.format())
            {
                return None;
            }
            self.validate_dims(
                usize::try_from(dim.dim_x).ok()?,
                usize::try_from(dim.dim_y).ok()?,
                count,
            )
        };
        validate().ok_or_else(|| dev_failed(
            "API_AttrIncorrectDataNumber",
            format!(
                "Attribute {} expects {:?} data within {:?}; got {count} values, format {:?}, read dimensions {}x{}, write dimensions {}x{}",
                input.name, self.format(), self.max_dim(), input.data_format,
                input.r_dim.dim_x, input.r_dim.dim_y, input.w_dim.dim_x, input.w_dim.dim_y,
            ),
        ))
    }
}

fn max_dimension(value: usize) -> i32 {
    assert!(value > 0, "attribute maximum dimensions must be positive");
    i32::try_from(value).expect("attribute maximum dimensions must fit in an i32")
}

type ReadFn<D> = dyn Fn(&str, &mut D) -> Result<Attribute, DevFailed> + Send + Sync;
type WriteFn<D> = dyn Fn(&AttributeSpec<D>, &Attribute, &mut D, &DeviceContext<'_>) -> Result<AttributeDim, DevFailed>
    + Send
    + Sync;
type IsAllowedFn<D> = dyn Fn(&D, AttReqType) -> bool + Send + Sync;

struct Memorized {
    mode: Memorization,
    #[cfg(feature = "runner")]
    encode: fn(&Attribute) -> Result<String, DevFailed>,
    #[cfg(feature = "runner")]
    decode: fn(&str, &str) -> Result<Attribute, DevFailed>,
}

/// A class member whose payload type has been erased for runtime dispatch.
pub struct AttributeSpec<D: DeviceImpl> {
    read: Box<ReadFn<D>>,
    write: Option<Box<WriteFn<D>>>,
    is_allowed: Option<Box<IsAllowedFn<D>>>,
    append: fn(&mut AttrValUnion, &AttrValUnion) -> bool,
    memorized: Option<Memorized>,
    shape: Shape,
    data_type: i32,
    display_format: &'static str,
    label: Option<String>,
    unit: Option<String>,
    min_value: Option<String>,
    max_value: Option<String>,
    #[cfg(feature = "events")]
    pub(crate) manual_change_events: bool,
}

/// A class-level attribute with typed callbacks. Scalars use the element type,
/// spectra use `Vec<T>`, and images use [`Image<T>`]. Callbacks operate on the
/// device instance; the spec does not store a value or setpoint.
///
/// `i16` declares DevShort, not DevEnum. DevEnum needs enum label metadata and
/// is not provided by this API. A declared `DevState` uses `ATT_STATE`, not the
/// `DEVICE_STATE` carrier reserved for the built-in State attribute.
pub struct TypedAttribute<D: DeviceImpl, V> {
    spec: AttributeSpec<D>,
    value: PhantomData<fn() -> V>,
}

impl<D: DeviceImpl, V> TypedAttribute<D, V> {
    /// Set the default discovery label. The attribute name is used if omitted.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.spec.label = Some(label.into());
        self
    }

    /// Set the default discovery unit. The unit is empty if omitted.
    pub fn unit(mut self, unit: impl Into<String>) -> Self {
        self.spec.unit = Some(unit.into());
        self
    }

    /// Set the default minimum value for discovery only, without enforcing it.
    pub fn min_value(mut self, min_value: impl Into<String>) -> Self {
        self.spec.min_value = Some(min_value.into());
        self
    }

    /// Set the default maximum value for discovery only, without enforcing it.
    pub fn max_value(mut self, max_value: impl Into<String>) -> Self {
        self.spec.max_value = Some(max_value.into());
        self
    }
}

#[cfg(feature = "events")]
pub(crate) use codec::PushScalar;

#[cfg(feature = "events")]
impl<D: DeviceImpl, T: PushScalar> TypedAttribute<D, T> {
    /// Push changes explicitly with `DeviceContext::push_change_event` or a
    /// background publisher instead of sampling this attribute.
    pub fn manual_change_events(mut self) -> Self {
        self.spec.manual_change_events = true;
        self
    }
}

/// The source-compatible author API for a scalar DevLong attribute.
pub type LongAttribute<D> = TypedAttribute<D, i32>;

impl<D: DeviceImpl> LongAttribute<D> {
    /// Register a read-only attribute with no permission restrictions.
    pub fn new(
        read: impl Fn(&mut D) -> Result<AttrValue, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::try_scalar(read)
    }

    /// Register an infallible read callback. A bare `i32` gets the default
    /// quality and timestamp; return `AttrValue` to supply those explicitly.
    pub fn from_value<V: Into<AttrValue>>(
        read: impl Fn(&mut D) -> V + Send + Sync + 'static,
    ) -> Self {
        Self::new(move |device| Ok(read(device).into()))
    }
}

impl<D: DeviceImpl, T: Element> TypedAttribute<D, T> {
    /// Register an infallible scalar read.
    pub fn scalar(read: impl Fn(&mut D) -> T + Send + Sync + 'static) -> Self {
        Self::try_scalar(move |device| Ok(read(device).into()))
    }

    /// Register a fallible scalar read that can also supply metadata.
    pub fn try_scalar(
        read: impl Fn(&mut D) -> Result<AttrValue<T>, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::for_shape(Shape::Scalar, read)
    }
}

impl<D: DeviceImpl, T: MemorizedElement> TypedAttribute<D, T> {
    /// Persist the last written scalar setpoint in the Tango database.
    /// Use with [`Self::with_setter`] or [`Self::with_write`] in either order.
    /// Requires a writable attribute and a database-backed device at startup.
    pub fn memorized(mut self, mode: Memorization) -> Self {
        self.spec.memorized = Some(Memorized {
            mode,
            #[cfg(feature = "runner")]
            encode: encode_memorized_scalar::<T>,
            #[cfg(feature = "runner")]
            decode: decode_memorized_scalar::<T>,
        });
        self
    }
}

impl<D: DeviceImpl, T: ArrayElement> TypedAttribute<D, Vec<T>> {
    /// Register an infallible spectrum read. `max_len` must be positive and fit in an `i32`.
    pub fn spectrum(
        max_len: usize,
        read: impl Fn(&mut D) -> Vec<T> + Send + Sync + 'static,
    ) -> Self {
        Self::try_spectrum(max_len, move |device| Ok(read(device).into()))
    }

    /// Register a fallible spectrum read that can also supply metadata.
    /// `max_len` must be positive and fit in an `i32`.
    pub fn try_spectrum(
        max_len: usize,
        read: impl Fn(&mut D) -> Result<AttrValue<Vec<T>>, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::for_shape(Shape::Spectrum(max_dimension(max_len)), read)
    }
}

impl<D: DeviceImpl, T: ArrayElement> TypedAttribute<D, Image<T>> {
    /// Register an infallible image read. Both maxima must be positive and fit in an `i32`.
    pub fn image(
        max_width: usize,
        max_height: usize,
        read: impl Fn(&mut D) -> Image<T> + Send + Sync + 'static,
    ) -> Self {
        Self::try_image(max_width, max_height, move |device| Ok(read(device).into()))
    }

    /// Register a fallible image read that can also supply metadata.
    /// Both maxima must be positive and fit in an `i32`.
    pub fn try_image(
        max_width: usize,
        max_height: usize,
        read: impl Fn(&mut D) -> Result<AttrValue<Image<T>>, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self::for_shape(
            Shape::Image(max_dimension(max_width), max_dimension(max_height)),
            read,
        )
    }
}

impl<D: DeviceImpl, V: Payload> TypedAttribute<D, V> {
    fn for_shape(
        shape: Shape,
        read: impl Fn(&mut D) -> Result<AttrValue<V>, DevFailed> + Send + Sync + 'static,
    ) -> Self {
        Self {
            spec: AttributeSpec {
                read: Box::new(move |name, author| {
                    let AttrValue {
                        value,
                        quality,
                        timestamp,
                    } = read(author)?;
                    let (values, width, height) = value.into_parts();
                    let r_dim = shape.validate_dims(width, height, values.len()).ok_or_else(|| {
                        dev_failed(
                            "API_AttrIncorrectDataNumber",
                            format!(
                                "Attribute {name} returned {} values for {width}x{height}, incompatible with {:?} and maximum dimensions {:?}",
                                values.len(), shape.format(), shape.max_dim(),
                            ),
                        )
                    })?;
                    Ok(Attribute {
                        value: V::Element::into_union(values),
                        quality,
                        time: time_val(name, timestamp.unwrap_or_else(SystemTime::now))?,
                        name: name.to_owned(),
                        r_dim,
                        w_dim: NO_DIM,
                        err_list: Vec::new(),
                        data_format: Some(shape.format()),
                        data_type: Some(V::Element::CODE),
                    })
                }),
                write: None,
                is_allowed: None,
                append: V::Element::append,
                memorized: None,
                shape,
                data_type: V::Element::CODE,
                display_format: V::Element::DISPLAY_FORMAT,
                label: None,
                unit: None,
                min_value: None,
                max_value: None,
                #[cfg(feature = "events")]
                manual_change_events: false,
            },
            value: PhantomData,
        }
    }

    /// Make the attribute read-write with an infallible setter.
    pub fn with_setter(self, write: impl Fn(&mut D, V) + Send + Sync + 'static) -> Self {
        self.with_write(move |device, value| {
            write(device, value);
            Ok(())
        })
    }

    /// Make the attribute read-write with a fallible setter.
    pub fn with_write(
        self,
        write: impl Fn(&mut D, V) -> Result<(), DevFailed> + Send + Sync + 'static,
    ) -> Self {
        self.with_write_context(move |device, value, _| write(device, value))
    }

    /// Make the attribute read-write with a setter that can use device
    /// resources, such as pushing a change event directly.
    pub fn with_write_context(
        mut self,
        write: impl Fn(&mut D, V, &DeviceContext<'_>) -> Result<(), DevFailed> + Send + Sync + 'static,
    ) -> Self {
        self.spec.write = Some(Box::new(move |spec, input, author, context| {
            let values = typed_values::<V::Element>(input)?;
            let dim = spec.shape.write_dim(input, values.len())?;
            spec.check_allowed(&input.name, author, AttReqType::Write)?;
            write(author, V::from_parts(values, &dim), context)?;
            Ok(dim)
        }));
        self
    }

    /// Check permission against the current device state before each read or write.
    pub fn with_is_allowed(
        mut self,
        is_allowed: impl Fn(&D, AttReqType) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.spec.is_allowed = Some(Box::new(is_allowed));
        self
    }
}

impl<D: DeviceImpl, V> From<TypedAttribute<D, V>> for AttributeSpec<D> {
    fn from(attribute: TypedAttribute<D, V>) -> Self {
        attribute.spec
    }
}

impl<D: DeviceImpl> AttributeSpec<D> {
    #[cfg(feature = "events")]
    pub(crate) fn manual_event_type(&self) -> Option<i32> {
        self.manual_change_events.then_some(self.data_type)
    }
    pub(crate) fn read(&self, name: &str, author: &mut D) -> Result<Attribute, DevFailed> {
        self.check_allowed(name, author, AttReqType::Read)?;
        (self.read)(name, author)
    }

    #[cfg(test)]
    fn write(&self, value: &Attribute, author: &mut D) -> Result<AttributeDim, DevFailed> {
        let properties = crate::device::DeviceProperties::default();
        self.write_with_context(value, author, &DeviceContext::without_events(&properties))
    }

    pub(crate) fn write_with_context(
        &self,
        value: &Attribute,
        author: &mut D,
        context: &DeviceContext<'_>,
    ) -> Result<AttributeDim, DevFailed> {
        let write = self.write.as_ref().ok_or_else(|| {
            dev_failed(
                "API_AttrNotWritable",
                format!("Attribute {} is not writable", value.name),
            )
        })?;
        write(self, value, author, context)
    }

    pub(crate) fn is_writable(&self) -> bool {
        self.write.is_some()
    }

    pub(crate) fn memorization(&self) -> Option<Memorization> {
        self.memorized.as_ref().map(|memorized| memorized.mode)
    }

    /// Add the setpoint after the read values, using dimensions validated by `write`.
    pub(crate) fn append_setpoint(
        &self,
        read: &mut Attribute,
        value: &AttrValUnion,
        dim: &AttributeDim,
    ) {
        if read.quality != AttrQuality::ATTR_INVALID && (self.append)(&mut read.value, value) {
            read.w_dim = dim.clone();
        }
    }

    /// Encode a standalone scalar write value for the Tango DB `__value` property.
    #[cfg(feature = "runner")]
    pub(crate) fn encode_memorized(&self, value: &Attribute) -> Result<String, DevFailed> {
        (self.memorized_for(&value.name)?.encode)(value)
    }

    /// Decode the Tango DB `__value` property into a standalone scalar write input.
    #[cfg(feature = "runner")]
    pub(crate) fn decode_memorized(&self, name: &str, text: &str) -> Result<Attribute, DevFailed> {
        (self.memorized_for(name)?.decode)(name, text)
    }

    #[cfg(feature = "runner")]
    fn memorized_for(&self, name: &str) -> Result<&Memorized, DevFailed> {
        self.memorized.as_ref().ok_or_else(|| {
            dev_failed(
                "API_AttrNotMemorized",
                format!("Attribute {name} is not memorized"),
            )
        })
    }

    pub(crate) fn config(&self, name: &str) -> AttributeConfig {
        let unspecified = || "Not specified".to_owned();
        let memorization = self.memorization();
        let (writable, writable_attr_name) = if self.is_writable() {
            (AttrWriteType::READ_WRITE, name.to_owned())
        } else {
            (AttrWriteType::READ, "None".to_owned())
        };
        let AttributeDim { dim_x, dim_y } = self.shape.max_dim();
        AttributeConfig {
            name: name.to_owned(),
            writable,
            data_format: self.shape.format(),
            data_type: self.data_type,
            max_dim_x: dim_x,
            max_dim_y: dim_y,
            description: "No description".to_owned(),
            label: self.label.clone().unwrap_or_else(|| name.to_owned()),
            unit: self.unit.clone().unwrap_or_default(),
            standard_unit: "No standard unit".to_owned(),
            display_unit: "No display unit".to_owned(),
            format: self.display_format.to_owned(),
            min_value: self.min_value.clone().unwrap_or_else(unspecified),
            max_value: self.max_value.clone().unwrap_or_else(unspecified),
            min_alarm: Some(unspecified()),
            max_alarm: Some(unspecified()),
            writable_attr_name,
            extensions: Vec::new(),
            level: Some(DispLevel::OPERATOR),
            att_alarm: Some(AttributeAlarm {
                min_alarm: unspecified(),
                max_alarm: unspecified(),
                min_warning: unspecified(),
                max_warning: unspecified(),
                delta_t: unspecified(),
                delta_val: unspecified(),
                extensions: Vec::new(),
            }),
            event_prop: Some(EventProperties {
                ch_event: ChangeEventProp {
                    rel_change: unspecified(),
                    abs_change: unspecified(),
                    extensions: Vec::new(),
                },
                per_event: PeriodicEventProp {
                    period: "1000".to_owned(),
                    extensions: Vec::new(),
                },
                arch_event: ArchiveEventProp {
                    rel_change: unspecified(),
                    abs_change: unspecified(),
                    period: unspecified(),
                    extensions: Vec::new(),
                },
            }),
            sys_extensions: Some(Vec::new()),
            memorized: Some(memorization.is_some()),
            mem_init: Some(memorization == Some(Memorization::Restore)),
            root_attr_name: Some(unspecified()),
            enum_labels: Some(Vec::new()),
        }
    }

    fn check_allowed(&self, name: &str, author: &D, request: AttReqType) -> Result<(), DevFailed> {
        if self
            .is_allowed
            .as_ref()
            .is_some_and(|f| !f(author, request))
        {
            return Err(dev_failed(
                "API_AttrNotAllowed",
                format!("{request:?} not allowed for attribute {name}"),
            ));
        }
        Ok(())
    }
}

fn typed_values<T: Element>(input: &Attribute) -> Result<&[T], DevFailed> {
    T::as_slice(&input.value)
        .filter(|_| input.data_type.map_or(true, |ty| ty == T::CODE))
        .ok_or_else(|| {
            dev_failed(
                "API_IncompatibleAttrDataType",
                format!("Attribute {} expects {}", input.name, T::NAME),
            )
        })
}

#[cfg(feature = "runner")]
fn encode_memorized_scalar<T: MemorizedElement>(input: &Attribute) -> Result<String, DevFailed> {
    let values = typed_values::<T>(input)?;
    Shape::Scalar.write_dim(input, values.len())?;
    Ok(values[0].to_db_text())
}

#[cfg(feature = "runner")]
fn decode_memorized_scalar<T: MemorizedElement>(
    name: &str,
    text: &str,
) -> Result<Attribute, DevFailed> {
    let value = T::from_db_text(text).ok_or_else(|| {
        dev_failed(
            "API_BadMemorizedValue",
            format!(
                "Invalid Tango __value for attribute {name}: expected {}",
                T::NAME
            ),
        )
    })?;
    Ok(Attribute {
        value: T::into_union(vec![value]),
        quality: AttrQuality::ATTR_VALID,
        time: TimeVal {
            tv_sec: 0,
            tv_usec: 0,
            tv_nsec: 0,
        },
        name: name.to_owned(),
        r_dim: NO_DIM,
        w_dim: SCALAR_DIM,
        err_list: Vec::new(),
        data_format: Some(AttrDataFormat::SCALAR),
        data_type: Some(T::CODE),
    })
}

pub(crate) fn time_val(name: &str, timestamp: SystemTime) -> Result<TimeVal, DevFailed> {
    const NANOS_PER_SEC: i128 = 1_000_000_000;

    let nanos = match timestamp.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos() as i128,
        Err(before_epoch) => -(before_epoch.duration().as_nanos() as i128),
    };
    let secs = nanos.div_euclid(NANOS_PER_SEC);
    let subsec_nanos = nanos.rem_euclid(NANOS_PER_SEC) as i32;
    Ok(TimeVal {
        tv_sec: i32::try_from(secs).map_err(|_| {
            dev_failed(
                "API_AttrInvalidTimestamp",
                format!("Timestamp for attribute {name} is outside the Tango TimeVal range"),
            )
        })?,
        tv_usec: subsec_nanos / 1_000,
        tv_nsec: subsec_nanos % 1_000,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::device_class::DeviceClassSpec;
    use tango_types::{
        canonical,
        generated::{DevEncoded, DevState},
    };

    struct Counter(i32);
    impl DeviceImpl for Counter {}

    const DEV_LONG: i32 = 3;

    fn counter() -> AttributeSpec<Counter> {
        LongAttribute::new(|d: &mut Counter| Ok(d.0.into()))
            .with_write(|d, n| {
                d.0 = n;
                Ok(())
            })
            .into()
    }

    #[test]
    fn read_projects_with_default_metadata() {
        let read = counter().read("count", &mut Counter(42)).unwrap();
        let wire = canonical::project_AttributeValue_5(&read).unwrap();
        assert_eq!(wire.name, "count");
        assert_eq!(wire.value, AttrValUnion::ATT_LONG(vec![42]));
        assert_eq!(wire.quality, AttrQuality::ATTR_VALID);
        assert!(wire.time.tv_sec > 0);
        assert_eq!(wire.data_format, AttrDataFormat::SCALAR);
        assert_eq!(wire.data_type, DEV_LONG);
        assert_eq!(wire.r_dim, SCALAR_DIM);
        assert_eq!(wire.w_dim, NO_DIM);
        assert!(wire.err_list.is_empty());
    }

    #[test]
    fn read_preserves_custom_quality_and_timestamp() {
        let attr = AttributeSpec::from(LongAttribute::new(|d: &mut Counter| {
            Ok(AttrValue {
                quality: AttrQuality::ATTR_WARNING,
                timestamp: Some(UNIX_EPOCH - Duration::from_nanos(1)),
                ..d.0.into()
            })
        }));
        let read = attr.read("count", &mut Counter(42)).unwrap();
        assert_eq!(read.quality, AttrQuality::ATTR_WARNING);
        assert_eq!(read.time.tv_sec, -1);
        assert_eq!(read.time.tv_usec, 999_999);
        assert_eq!(read.time.tv_nsec, 999);
    }

    #[test]
    fn writes_accept_legacy_and_current_scalar_dimensions() {
        let attr = counter();
        let mut d = Counter(0);
        let mut input = attr.read("count", &mut Counter(-42)).unwrap();
        let legacy = canonical::project_AttributeValue(&input).unwrap();
        let dim = attr
            .write(&canonical::lift_AttributeValue(&legacy).unwrap(), &mut d)
            .unwrap();
        assert_eq!(dim, SCALAR_DIM);
        assert_eq!(d.0, -42);

        input.value = AttrValUnion::ATT_LONG(vec![i32::MAX]);
        input.r_dim = NO_DIM;
        input.w_dim = SCALAR_DIM;
        let current = canonical::project_AttributeValue_4(&input).unwrap();
        let dim = attr
            .write(&canonical::lift_AttributeValue_4(&current), &mut d)
            .unwrap();
        assert_eq!(dim, SCALAR_DIM);
        assert_eq!(d.0, i32::MAX);

        input.value = AttrValUnion::ATT_LONG(vec![17]);
        input.data_format = Some(AttrDataFormat::FMT_UNKNOWN);
        let cpp_write = canonical::project_AttributeValue_4(&input).unwrap();
        attr.write(&canonical::lift_AttributeValue_4(&cpp_write), &mut d)
            .unwrap();
        assert_eq!(d.0, 17);

        input.value = AttrValUnion::ATT_LONG(vec![i32::MIN]);
        input.r_dim = SCALAR_DIM;
        input.data_format = Some(AttrDataFormat::SCALAR);
        attr.write(&input, &mut d).unwrap();
        assert_eq!(d.0, i32::MIN);
    }

    #[test]
    fn malformed_writes_leave_the_device_unchanged() {
        let attr = counter();
        let mut d = Counter(0);
        let input = attr.read("count", &mut Counter(42)).unwrap();
        for bad in [
            Attribute {
                data_type: Some(5),
                ..input.clone()
            },
            Attribute {
                value: AttrValUnion::ATT_LONG64(vec![42]),
                ..input.clone()
            },
        ] {
            assert_eq!(
                attr.write(&bad, &mut d).unwrap_err().errors[0].reason,
                "API_IncompatibleAttrDataType"
            );
        }
        for bad in [
            Attribute {
                data_format: Some(AttrDataFormat::SPECTRUM),
                ..input.clone()
            },
            Attribute {
                value: AttrValUnion::ATT_LONG(vec![]),
                ..input.clone()
            },
            Attribute {
                value: AttrValUnion::ATT_LONG(vec![42, 43]),
                ..input.clone()
            },
            Attribute {
                r_dim: NO_DIM,
                ..input.clone()
            },
            Attribute {
                w_dim: AttributeDim { dim_x: 1, dim_y: 1 },
                ..input.clone()
            },
            Attribute {
                r_dim: AttributeDim {
                    dim_x: -1,
                    dim_y: 0,
                },
                w_dim: SCALAR_DIM,
                ..input
            },
        ] {
            assert_eq!(
                attr.write(&bad, &mut d).unwrap_err().errors[0].reason,
                "API_AttrIncorrectDataNumber"
            );
        }
        assert_eq!(d.0, 0);
    }

    #[test]
    fn permissions_distinguish_reads_and_writes() {
        let attr = AttributeSpec::from(
            LongAttribute::new(|_: &mut Counter| panic!("read must be denied"))
                .with_write(|d, n| {
                    d.0 = n;
                    Ok(())
                })
                .with_is_allowed(|d, request| request == AttReqType::Write && d.0 == 0),
        );
        let mut d = Counter(0);
        let input = counter().read("count", &mut Counter(42)).unwrap();
        assert_eq!(
            attr.read("count", &mut d).unwrap_err().errors[0].reason,
            "API_AttrNotAllowed"
        );
        attr.write(&input, &mut d).unwrap();
        let next = counter().read("count", &mut Counter(43)).unwrap();
        assert_eq!(
            attr.write(&next, &mut d).unwrap_err().errors[0].reason,
            "API_AttrNotAllowed"
        );
        assert_eq!(d.0, 42);
    }

    struct Device {
        enabled: bool,
        trace: Vec<f64>,
        frame: Image<u16>,
    }

    impl DeviceImpl for Device {}

    #[test]
    fn class_erases_typed_scalar_spectrum_image_and_fallible_read() {
        let class = DeviceClassSpec::new()
            .attribute(
                "enabled",
                TypedAttribute::scalar(|d: &mut Device| d.enabled)
                    .with_setter(|d, value| d.enabled = value),
            )
            .attribute(
                "trace",
                TypedAttribute::spectrum(8, |d: &mut Device| d.trace.clone())
                    .with_setter(|d, value| d.trace = value),
            )
            .attribute(
                "frame",
                TypedAttribute::image(4, 4, |d: &mut Device| d.frame.clone())
                    .with_setter(|d, value| d.frame = value),
            )
            .attribute(
                "broken",
                TypedAttribute::try_scalar(|_: &mut Device| -> Result<AttrValue<f64>, DevFailed> {
                    Err(dev_failed("ReadFailed", "broken attribute"))
                }),
            );
        let mut d = Device {
            enabled: false,
            trace: vec![1.0, 2.0],
            frame: Image {
                width: 2,
                height: 1,
                values: vec![1, 2],
            },
        };

        let enabled = &class.attributes["enabled"];
        let mut input = enabled.read("enabled", &mut d).unwrap();
        assert_eq!(input.value, AttrValUnion::ATT_BOOL(vec![false]));
        assert_eq!(input.data_type, Some(1));
        input.value = AttrValUnion::ATT_BOOL(vec![true]);
        enabled.write(&input, &mut d).unwrap();
        assert!(d.enabled);

        let trace = &class.attributes["trace"];
        let cfg = canonical::project_AttributeConfig_5(&trace.config("trace")).unwrap();
        assert_eq!(cfg.data_format, AttrDataFormat::SPECTRUM);
        assert_eq!(cfg.data_type, 5);
        assert_eq!((cfg.max_dim_x, cfg.max_dim_y), (8, 0));
        assert_eq!(cfg.writable, AttrWriteType::READ_WRITE);
        let mut read = trace.read("trace", &mut d).unwrap();
        assert_eq!(read.value, AttrValUnion::ATT_DOUBLE(vec![1.0, 2.0]));
        assert_eq!(read.r_dim, AttributeDim { dim_x: 2, dim_y: 0 });
        let input = Attribute {
            value: AttrValUnion::ATT_DOUBLE(vec![3.0]),
            r_dim: SCALAR_DIM,
            ..read.clone()
        };
        let legacy = canonical::project_AttributeValue(&input).unwrap();
        let dim = trace
            .write(&canonical::lift_AttributeValue(&legacy).unwrap(), &mut d)
            .unwrap();
        assert_eq!(d.trace, vec![3.0]);
        trace.append_setpoint(&mut read, &input.value, &dim);
        assert_eq!(read.value, AttrValUnion::ATT_DOUBLE(vec![1.0, 2.0, 3.0]));
        assert_eq!(read.r_dim, AttributeDim { dim_x: 2, dim_y: 0 });
        assert_eq!(read.w_dim, SCALAR_DIM);

        let frame = &class.attributes["frame"];
        let cfg = frame.config("frame");
        assert_eq!(cfg.data_format, AttrDataFormat::IMAGE);
        assert_eq!(cfg.data_type, 6);
        assert_eq!((cfg.max_dim_x, cfg.max_dim_y), (4, 4));
        let mut read = frame.read("frame", &mut d).unwrap();
        assert_eq!(read.value, AttrValUnion::ATT_USHORT(vec![1, 2]));
        assert_eq!(read.r_dim, AttributeDim { dim_x: 2, dim_y: 1 });
        assert_eq!(read.w_dim, NO_DIM);
        let input = Attribute {
            value: AttrValUnion::ATT_USHORT(vec![3, 4, 5, 6, 7, 8]),
            data_format: Some(AttrDataFormat::FMT_UNKNOWN),
            r_dim: NO_DIM,
            w_dim: AttributeDim { dim_x: 3, dim_y: 2 },
            ..read.clone()
        };
        let dim = frame.write(&input, &mut d).unwrap();
        frame.append_setpoint(&mut read, &input.value, &dim);
        assert_eq!(
            read.value,
            AttrValUnion::ATT_USHORT(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert_eq!(read.r_dim, AttributeDim { dim_x: 2, dim_y: 1 });
        assert_eq!(read.w_dim, AttributeDim { dim_x: 3, dim_y: 2 });
        assert_eq!(
            d.frame,
            Image {
                width: 3,
                height: 2,
                values: vec![3, 4, 5, 6, 7, 8]
            }
        );
        for malformed in [
            Attribute {
                r_dim: AttributeDim { dim_x: 2, dim_y: 3 },
                ..input.clone()
            },
            Attribute {
                w_dim: AttributeDim { dim_x: 6, dim_y: 1 },
                ..input.clone()
            },
            Attribute {
                data_format: Some(AttrDataFormat::SPECTRUM),
                ..input.clone()
            },
            Attribute {
                value: AttrValUnion::ATT_USHORT(vec![0; 5]),
                ..input
            },
        ] {
            assert_eq!(
                frame.write(&malformed, &mut d).unwrap_err().errors[0].reason,
                "API_AttrIncorrectDataNumber"
            );
        }
        assert_eq!(d.frame.values, vec![3, 4, 5, 6, 7, 8]);

        let broken = &class.attributes["broken"];
        assert_eq!(broken.config("broken").data_type, 5);
        assert_eq!(
            broken.read("broken", &mut d).unwrap_err().errors[0].reason,
            "ReadFailed"
        );
    }

    #[test]
    fn reads_validate_dimensions_and_preserve_empty_arrays() {
        let trace =
            AttributeSpec::from(TypedAttribute::spectrum(2, |_: &mut Counter| vec![0.0; 3]));
        let image = AttributeSpec::from(TypedAttribute::image(2, 2, |_: &mut Counter| Image {
            width: 2,
            height: 2,
            values: vec![0u8; 3],
        }));
        for attr in [trace, image] {
            assert_eq!(
                attr.read("bad", &mut Counter(0)).unwrap_err().errors[0].reason,
                "API_AttrIncorrectDataNumber"
            );
        }

        let trace = AttributeSpec::from(
            TypedAttribute::spectrum(2, |_: &mut Counter| Vec::<i32>::new())
                .with_setter(|d, values| d.0 = values.len() as i32),
        );
        let mut d = Counter(-1);
        let empty = trace.read("empty", &mut d).unwrap();
        assert_eq!(empty.r_dim, NO_DIM);
        assert_eq!(empty.value, AttrValUnion::ATT_LONG(Vec::new()));
        trace.write(&empty, &mut d).unwrap();
        assert_eq!(d.0, 0);

        let image = AttributeSpec::from(TypedAttribute::image(2, 2, |_: &mut Counter| Image {
            width: 0,
            height: 1,
            values: Vec::<u8>::new(),
        }));
        let empty = image.read("empty", &mut d).unwrap();
        assert_eq!(empty.r_dim, AttributeDim { dim_x: 0, dim_y: 1 });
        assert_eq!(empty.value, AttrValUnion::ATT_UCHAR(Vec::new()));
    }

    #[test]
    fn uchar_state_and_encoded_use_their_declared_scalar_carriers() {
        let encoded = DevEncoded {
            encoded_format: "raw".into(),
            encoded_data: vec![255],
        };
        let attr = AttributeSpec::from(TypedAttribute::scalar(|_: &mut Counter| 255u8));
        let state = AttributeSpec::from(TypedAttribute::scalar(|_: &mut Counter| DevState::ON));
        let packet = AttributeSpec::from(TypedAttribute::scalar({
            let encoded = encoded.clone();
            move |_: &mut Counter| encoded.clone()
        }));
        for (attr, code, payload) in [
            (attr, 22, AttrValUnion::ATT_UCHAR(vec![255])),
            (state, 19, AttrValUnion::ATT_STATE(vec![DevState::ON])),
            (packet, 28, AttrValUnion::ATT_ENCODED(vec![encoded])),
        ] {
            let value = attr.read("scalar", &mut Counter(0)).unwrap();
            assert_eq!(value.value, payload);
            assert_eq!(value.data_type, Some(code));
            assert_eq!(attr.config("scalar").data_type, code);
        }
    }

    #[test]
    fn append_setpoint_requires_valid_read_quality_and_matching_carriers() {
        let attr = counter();
        let read = attr.read("count", &mut Counter(42)).unwrap();
        let setpoint = AttrValUnion::ATT_LONG(vec![7]);
        for (mut read, value) in [
            (
                Attribute {
                    quality: AttrQuality::ATTR_INVALID,
                    ..read.clone()
                },
                setpoint.clone(),
            ),
            (read.clone(), AttrValUnion::ATT_LONG64(vec![7])),
            (
                Attribute {
                    value: AttrValUnion::ATT_LONG64(vec![42]),
                    ..read.clone()
                },
                AttrValUnion::ATT_LONG64(vec![7]),
            ),
        ] {
            let before = read.clone();
            attr.append_setpoint(&mut read, &value, &SCALAR_DIM);
            assert_eq!(read, before);
        }

        let mut read = Attribute {
            quality: AttrQuality::ATTR_WARNING,
            ..read
        };
        attr.append_setpoint(&mut read, &setpoint, &SCALAR_DIM);
        assert_eq!(read.value, AttrValUnion::ATT_LONG(vec![42, 7]));
        assert_eq!(read.r_dim, SCALAR_DIM);
        assert_eq!(read.w_dim, SCALAR_DIM);
        assert_eq!(read.quality, AttrQuality::ATTR_WARNING);
    }

    #[test]
    fn failed_setter_returns_its_error_instead_of_dimensions() {
        let attr = AttributeSpec::from(
            LongAttribute::from_value(|d: &mut Counter| d.0)
                .with_write(|_, _| Err(dev_failed("WriteFailed", "setter rejected value"))),
        );
        let input = counter().read("count", &mut Counter(42)).unwrap();
        assert_eq!(
            attr.write(&input, &mut Counter(0)).unwrap_err().errors[0].reason,
            "WriteFailed"
        );
    }

    #[test]
    fn config_projects_for_read_only_and_read_write() {
        let ro = AttributeSpec::from(LongAttribute::new(|d: &mut Counter| Ok(d.0.into())));
        let mut d = Counter(0);
        let input = counter().read("count", &mut Counter(42)).unwrap();
        assert_eq!(
            ro.write(&input, &mut d).unwrap_err().errors[0].reason,
            "API_AttrNotWritable"
        );
        assert_eq!(d.0, 0);

        let cfg = canonical::project_AttributeConfig_5(&ro.config("count")).unwrap();
        assert_eq!(cfg.writable, AttrWriteType::READ);
        assert_eq!(cfg.writable_attr_name, "None");
        let cfg = canonical::project_AttributeConfig_5(&counter().config("count")).unwrap();
        assert_eq!(cfg.writable, AttrWriteType::READ_WRITE);
        assert_eq!(cfg.writable_attr_name, "count");
        assert_eq!(cfg.data_format, AttrDataFormat::SCALAR);
        assert_eq!(cfg.data_type, DEV_LONG);
        assert_eq!((cfg.max_dim_x, cfg.max_dim_y), (1, 0));
        assert!(!cfg.memorized);
        assert!(!cfg.mem_init);
    }

    #[test]
    fn config_projects_authored_metadata() {
        let attr = AttributeSpec::from(
            TypedAttribute::scalar(|d: &mut Counter| d.0)
                .label(String::from("Counter value"))
                .unit("widgets")
                .min_value("-10")
                .max_value(String::from("10")),
        );
        let cfg = canonical::project_AttributeConfig_5(&attr.config("count")).unwrap();
        assert_eq!(cfg.name, "count");
        assert_eq!(cfg.label, "Counter value");
        assert_eq!(cfg.unit, "widgets");
        assert_eq!(cfg.min_value, "-10");
        assert_eq!(cfg.max_value, "10");
    }

    #[test]
    fn config_preserves_defaults_for_omitted_metadata() {
        let cfg = counter().config("count");
        assert_eq!(cfg.label, "count");
        assert_eq!(cfg.unit, "");
        assert_eq!(cfg.min_value, "Not specified");
        assert_eq!(cfg.max_value, "Not specified");

        let attr =
            AttributeSpec::from(TypedAttribute::scalar(|d: &mut Counter| d.0).max_value("10"));
        let cfg = attr.config("count");
        assert_eq!(cfg.label, "count");
        assert_eq!(cfg.unit, "");
        assert_eq!(cfg.min_value, "Not specified");
        assert_eq!(cfg.max_value, "10");
    }

    #[test]
    fn memorization_projects_authored_mode_in_either_builder_order() {
        let scalar = || LongAttribute::from_value(|d: &mut Counter| d.0);
        let restore = AttributeSpec::from(
            scalar()
                .with_setter(|d, n| d.0 = n)
                .memorized(Memorization::Restore),
        );
        let setpoint_only = AttributeSpec::from(
            scalar()
                .memorized(Memorization::SetpointOnly)
                .with_setter(|d, n| d.0 = n),
        );
        for (attr, mode, mem_init) in [
            (restore, Memorization::Restore, true),
            (setpoint_only, Memorization::SetpointOnly, false),
        ] {
            assert!(attr.is_writable());
            assert_eq!(attr.memorization(), Some(mode));
            let cfg = canonical::project_AttributeConfig_5(&attr.config("count")).unwrap();
            assert!(cfg.memorized);
            assert_eq!(cfg.mem_init, mem_init);
        }

        let read_only = AttributeSpec::from(scalar().memorized(Memorization::Restore));
        assert!(!read_only.is_writable());
        assert_eq!(read_only.memorization(), Some(Memorization::Restore));
        assert_eq!(counter().memorization(), None);
    }

    #[cfg(feature = "runner")]
    #[test]
    fn memorized_scalars_round_trip_tango_db_text() {
        fn check<T: MemorizedElement + Send + Sync + 'static>(value: T, text: &str) {
            let attr = AttributeSpec::from(
                TypedAttribute::scalar(move |_: &mut Counter| value.clone())
                    .with_setter(|_, _| {})
                    .memorized(Memorization::Restore),
            );
            let mut device = Counter(0);
            let input = attr.read("scalar", &mut device).unwrap();
            assert_eq!(attr.encode_memorized(&input).unwrap(), text);
            let decoded = attr.decode_memorized("scalar", text).unwrap();
            assert_eq!(decoded.value, input.value);
            assert_eq!(decoded.name, "scalar");
            assert_eq!(decoded.data_type, Some(T::CODE));
            assert_eq!(decoded.data_format, Some(AttrDataFormat::SCALAR));
            assert_eq!(decoded.r_dim, NO_DIM);
            assert_eq!(decoded.w_dim, SCALAR_DIM);
            assert_eq!(attr.write(&decoded, &mut device).unwrap(), SCALAR_DIM);
        }

        check(false, "0");
        check(true, "1");
        check(i16::MIN, "-32768");
        check(i32::MIN, "-2147483648");
        check(i64::MIN, "-9223372036854775808");
        check(u8::MAX, "255");
        check(u16::MAX, "65535");
        check(u32::MAX, "4294967295");
        check(u64::MAX, "18446744073709551615");
        check(f32::MAX, "3.4028235e38");
        check(f64::from_bits(1), "5e-324");
        check("  keep hére\t\n".to_owned(), "  keep hére\t\n");
        check(String::new(), "");
    }

    #[cfg(feature = "runner")]
    #[test]
    fn memorized_codec_checks_type_shape_and_db_text() {
        let boolean = AttributeSpec::from(
            TypedAttribute::scalar(|_: &mut Counter| false)
                .with_setter(|d, yes| d.0 = i32::from(yes))
                .memorized(Memorization::SetpointOnly),
        );
        for (text, expected) in [(" TrUE ", 1), ("fAlSe", 0)] {
            let decoded = boolean.decode_memorized("enabled", text).unwrap();
            let mut device = Counter(-1);
            assert_eq!(boolean.write(&decoded, &mut device).unwrap(), SCALAR_DIM);
            assert_eq!(device.0, expected);
        }
        assert_eq!(
            boolean.decode_memorized("enabled", "2").unwrap_err().errors[0].reason,
            "API_BadMemorizedValue"
        );

        let long = AttributeSpec::from(
            LongAttribute::from_value(|d: &mut Counter| d.0)
                .with_setter(|d, n| d.0 = n)
                .memorized(Memorization::Restore),
        );
        let input = long.decode_memorized("count", " 42 ").unwrap();
        assert_eq!(long.encode_memorized(&input).unwrap(), "42");
        for text in ["", "2147483648", "42 1"] {
            assert_eq!(
                long.decode_memorized("count", text).unwrap_err().errors[0].reason,
                "API_BadMemorizedValue"
            );
        }
        for bad in [
            Attribute {
                value: AttrValUnion::ATT_LONG64(vec![42]),
                ..input.clone()
            },
            Attribute {
                data_type: Some(5),
                ..input.clone()
            },
        ] {
            assert_eq!(
                long.encode_memorized(&bad).unwrap_err().errors[0].reason,
                "API_IncompatibleAttrDataType"
            );
        }
        for bad in [
            Attribute {
                value: AttrValUnion::ATT_LONG(vec![42, 7]),
                ..input.clone()
            },
            Attribute {
                data_format: Some(AttrDataFormat::SPECTRUM),
                ..input.clone()
            },
            Attribute {
                w_dim: NO_DIM,
                ..input.clone()
            },
        ] {
            assert_eq!(
                long.encode_memorized(&bad).unwrap_err().errors[0].reason,
                "API_AttrIncorrectDataNumber"
            );
        }
        assert_eq!(
            counter().encode_memorized(&input).unwrap_err().errors[0].reason,
            "API_AttrNotMemorized"
        );
        assert_eq!(
            counter()
                .decode_memorized("count", "42")
                .unwrap_err()
                .errors[0]
                .reason,
            "API_AttrNotMemorized"
        );
    }
}
