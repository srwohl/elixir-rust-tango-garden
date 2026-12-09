#![cfg(feature = "macros")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tango_server::attribute::{AttrValue, Image, TypedAttribute};
use tango_server::device::{DeviceContext, DeviceImpl};
use tango_server::device_class::{CommandSpec, DeviceClassSpec};
use tango_server::registry::{DeviceHandle, DeviceRegistration, DeviceRuntime};
use tango_types::canonical::Attribute;
use tango_types::generated::{
    AttrQuality, AttrValUnion, DevError, DevFailed, ErrSeverity, TangoAny,
};

#[derive(Default)]
struct Counter {
    count: i32,
    deletes: Arc<AtomicUsize>,
}

#[tango_server::device(
    property(name = "initial_count", default = "5"),
    property(name = "max_step", default = "10")
)]
impl Counter {
    #[init]
    fn init_device(&mut self, ctx: &DeviceContext<'_>) -> Result<(), DevFailed> {
        self.count = ctx.properties().parse("initial_count")?.unwrap_or_default();
        Ok(())
    }

    #[delete]
    fn delete_device(&mut self) -> Result<(), DevFailed> {
        self.deletes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    #[attribute(write = set_count)]
    fn count(&self) -> i32 {
        self.count
    }

    fn set_count(&mut self, count: i32) {
        self.count = count;
    }

    #[attribute(
        name = "checkedCount",
        label = "Checked count",
        unit = "ticks",
        min_value = "0",
        max_value = "100"
    )]
    fn checked_count(&self) -> Result<i32, DevFailed> {
        if self.count < 0 {
            return Err(fixture_error("Test_NegativeCount"));
        }
        Ok(self.count)
    }

    #[command(name = "ReadCount")]
    fn read_count(&self) -> i32 {
        self.count
    }

    #[command(name = "Add", is_allowed = can_add)]
    fn add(&mut self, step: i32, ctx: &DeviceContext<'_>) -> Result<i32, DevFailed> {
        let max_step = ctx
            .properties()
            .parse::<i32>("max_step")?
            .unwrap_or_default();
        if !(0..=max_step).contains(&step) {
            return Err(fixture_error("Test_StepOutOfRange"));
        }
        self.count += step;
        Ok(self.count)
    }

    fn can_add(&self) -> bool {
        self.count != 100
    }
}

fn fixture_error(reason: &str) -> DevFailed {
    DevFailed {
        errors: vec![DevError {
            reason: reason.into(),
            severity: ErrSeverity::ERR,
            desc: "Rejected by the counter fixture".into(),
            origin: "device_macros".into(),
        }],
    }
}

// Register the same callbacks manually so the comparison tests the macro's wiring.
struct ManualCounter(Counter);

impl DeviceImpl for ManualCounter {
    fn init_device_with_context(&mut self, ctx: &DeviceContext<'_>) -> Result<(), DevFailed> {
        self.0.init_device(ctx)
    }

    fn delete_device(&mut self) -> Result<(), DevFailed> {
        self.0.delete_device()
    }
}

fn manual_class() -> DeviceClassSpec<ManualCounter> {
    DeviceClassSpec::new()
        .attribute(
            "count",
            TypedAttribute::scalar(|d: &mut ManualCounter| d.0.count())
                .with_setter(|d, value| d.0.set_count(value)),
        )
        .attribute(
            "checkedCount",
            TypedAttribute::try_scalar(|d: &mut ManualCounter| {
                d.0.checked_count().map(AttrValue::from)
            })
            .label("Checked count")
            .unit("ticks")
            .min_value("0")
            .max_value("100"),
        )
        .command(
            "ReadCount",
            CommandSpec::typed(|d: &mut ManualCounter, ()| Ok(d.0.read_count())),
        )
        .command(
            "Add",
            CommandSpec::typed_with_context(|d: &mut ManualCounter, step, ctx| d.0.add(step, ctx))
                .with_is_allowed(|d| d.0.can_add()),
        )
        .property("initial_count", ["5"])
        .property("max_step", ["10"])
}

fn with_channels<D: DeviceImpl + 'static>(
    mut class: DeviceClassSpec<D>,
    count: fn(&D) -> i32,
) -> DeviceClassSpec<D> {
    for (name, offset) in [("channel1", 1), ("channel2", 2)] {
        class = class.attribute(
            name,
            TypedAttribute::scalar(move |d: &mut D| count(d) + offset),
        );
    }
    class.command(
        "Snapshot",
        CommandSpec::typed(move |d: &mut D, ()| Ok(vec![count(d) + 1, count(d) + 2])),
    )
}

fn exercise(device: &DeviceHandle) {
    let read = |name| device.read_attribute(name).unwrap().value;
    let command = |name, input| device.command_inout(name, input).unwrap();
    assert_eq!(
        command("ReadCount", TangoAny::DevVoid),
        TangoAny::DevLong(5)
    );
    assert_eq!(read("count"), AttrValUnion::ATT_LONG(vec![5]));

    let write = Attribute {
        value: AttrValUnion::ATT_LONG(vec![-2]),
        ..device.read_attribute("count").unwrap()
    };
    device.write_attribute(&write).unwrap();
    assert_eq!(read("count"), AttrValUnion::ATT_LONG(vec![-2]));
    assert_eq!(
        device.read_attribute("checkedCount").unwrap_err(),
        fixture_error("Test_NegativeCount")
    );
    assert_eq!(
        device
            .command_inout("Add", TangoAny::DevLong(11))
            .unwrap_err(),
        fixture_error("Test_StepOutOfRange")
    );
    assert_eq!(command("Add", TangoAny::DevLong(6)), TangoAny::DevLong(4));
    assert_eq!(read("checkedCount"), AttrValUnion::ATT_LONG(vec![4]));
    assert_eq!(read("channel1"), AttrValUnion::ATT_LONG(vec![5]));
    assert_eq!(read("channel2"), AttrValUnion::ATT_LONG(vec![6]));
    assert_eq!(
        command("Snapshot", TangoAny::DevVoid),
        TangoAny::DevVarLongArray(vec![5, 6])
    );
    device
        .write_attribute(&Attribute {
            value: AttrValUnion::ATT_LONG(vec![100]),
            ..write
        })
        .unwrap();
    assert_eq!(
        device
            .command_inout("Add", TangoAny::DevLong(1))
            .unwrap_err()
            .errors[0]
            .reason,
        "API_CommandNotAllowed"
    );
}

#[test]
fn generated_and_builder_members_match_manual_registration() {
    const GENERATED: &str = "test/macros/generated";
    const MANUAL: &str = "test/macros/manual";
    let generated = Counter::default();
    let manual = Counter::default();
    let deletes = [generated.deletes.clone(), manual.deletes.clone()];

    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            with_channels(Counter::class(), Counter::count),
            vec![DeviceRegistration::new(
                GENERATED,
                GENERATED.as_bytes(),
                generated,
            )],
        )
        .unwrap();
    runtime
        .register_class(
            with_channels(manual_class(), |d| d.0.count()),
            vec![DeviceRegistration::new(
                MANUAL,
                MANUAL.as_bytes(),
                ManualCounter(manual),
            )],
        )
        .unwrap();
    let registry = runtime.registry();
    let generated = registry.by_name(GENERATED).unwrap();
    let manual = registry.by_name(MANUAL).unwrap();

    for name in ["ReadCount", "Add", "Snapshot"] {
        let expected = manual.command_signature(name).unwrap().unwrap();
        assert_eq!(
            generated.command_signature(name).unwrap(),
            Some(expected),
            "{name}"
        );
    }
    for name in ["count", "checkedCount", "channel1", "channel2"] {
        let expected = manual.read_attribute_config(name).unwrap();
        assert_eq!(
            generated.read_attribute_config(name).unwrap(),
            expected,
            "{name}"
        );
    }

    exercise(&generated);
    exercise(&manual);
    for count in &deletes {
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
    runtime.shutdown().unwrap();
    for count in deletes {
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}

struct Camera;

// A renamed runtime dependency and a handwritten lifecycle implementation.
use tango_server as runtime;

#[runtime::device(crate = runtime, manual_impl)]
impl Camera {
    #[attribute(max_dim_x = 3)]
    fn trace(&self) -> Vec<i32> {
        vec![1, 2, 3]
    }

    #[attribute(max_dim_x = 2, max_dim_y = 3)]
    fn image(&self) -> AttrValue<Image<f64>> {
        AttrValue {
            value: Image {
                width: 2,
                height: 3,
                values: vec![0.5; 6],
            },
            quality: AttrQuality::ATTR_WARNING,
            timestamp: None,
        }
    }
}

impl DeviceImpl for Camera {}

#[test]
fn shapes_and_quality_use_the_existing_typed_carriers() {
    const NAME: &str = "test/macros/camera";
    let mut runtime = DeviceRuntime::new();
    runtime
        .register_class(
            Camera::class(),
            vec![DeviceRegistration::new(NAME, NAME.as_bytes(), Camera)],
        )
        .unwrap();
    let camera = runtime.registry().by_name(NAME).unwrap();
    let trace = camera.read_attribute("trace").unwrap();
    assert_eq!(trace.value, AttrValUnion::ATT_LONG(vec![1, 2, 3]));
    assert_eq!((trace.r_dim.dim_x, trace.r_dim.dim_y), (3, 0));
    let image = camera.read_attribute("image").unwrap();
    assert_eq!(image.quality, AttrQuality::ATTR_WARNING);
    assert_eq!(image.value, AttrValUnion::ATT_DOUBLE(vec![0.5; 6]));
    assert_eq!((image.r_dim.dim_x, image.r_dim.dim_y), (2, 3));
    runtime.shutdown().unwrap();
}
