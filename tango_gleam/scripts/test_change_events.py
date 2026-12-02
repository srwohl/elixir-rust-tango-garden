"""Verify manual change events on an exported, unpolled Gleam counter."""

from queue import Empty, Queue

import tango


def next_value(events):
    try:
        event = events.get(timeout=6)
    except Empty:
        raise AssertionError("PyTango did not receive the counter change event") from None
    assert not event.err, event.errors
    assert event.attr_value.quality == tango.AttrQuality.ATTR_VALID
    assert event.attr_value.time.totime() > 0
    return event.attr_value.value


def main():
    device = tango.DeviceProxy("test/gleam/counter")
    device.set_timeout_millis(3_000)
    assert not device.polling_status()
    events = Queue()
    event_id = device.subscribe_event("count", tango.EventType.CHANGE_EVENT, events.put)
    try:
        # SyncRead gives the initial snapshot. No explicit reads follow.
        expected = next_value(events)

        for _ in range(2):
            expected += 1
            assert device.command_inout("Increment") == expected
            assert next_value(events) == expected
        assert not device.polling_status()
    finally:
        device.unsubscribe_event(event_id)
    print("PyTango received both pushed counter updates without polling.", flush=True)


if __name__ == "__main__":
    main()
