//! Throughput probe for the consumer actor's hot path — ZMQ recv → topic
//! lookup → CDR decode (once) → merged-sink dispatch — with no Tango server
//! involved: `subscribe_into` takes raw endpoints/topics, so a local
//! `PubSocket` can flood it directly. This is the ceiling under everything
//! `tango-pump` builds (its pump/fan-out stages measure separately); run it
//! before considering actor sharding (docs/18 decision 6 revisited) or a
//! libzmq-backed socket swap.
//!
//! ```text
//! cargo run --release -p tango-zmq-events --features tokio \
//!   --example flood_bench -- [topics] [seconds] [payload_doubles]
//! ```

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zeromq::{PubSocket, Socket, SocketSend, ZmqMessage};

use tango_cdr::{ByteOrder, Cdr, CdrWriter};
use tango_types::generated::{
    AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, AttributeValue_5, TimeVal, ZmqCallInfo,
};
use tango_zmq_events::consumer::ConsumerHandle;
use tango_zmq_events::wire::{self, EventKind};

fn call_info_bytes() -> Vec<u8> {
    let mut w = CdrWriter::with_order(ByteOrder::Little);
    ZmqCallInfo {
        version: 1,
        ctr: 1,
        method_name: "push_event".to_string(),
        oid: vec![],
        call_is_except: false,
    }
    .cdr_encode(&mut w);
    w.into_bytes()
}

/// One `AttributeValue_5` body of `n_doubles` doubles, dummy-padded the way
/// a real server frames it (`wire.rs` module doc).
fn event_body(n_doubles: usize) -> Vec<u8> {
    let av = AttributeValue_5 {
        value: AttrValUnion::ATT_DOUBLE(vec![42.5; n_doubles]),
        quality: AttrQuality::ATTR_VALID,
        data_format: if n_doubles > 1 {
            AttrDataFormat::SPECTRUM
        } else {
            AttrDataFormat::SCALAR
        },
        data_type: 5,
        time: TimeVal {
            tv_sec: 0,
            tv_usec: 0,
            tv_nsec: 0,
        },
        name: "double_scalar".to_string(),
        r_dim: AttributeDim {
            dim_x: n_doubles as i32,
            dim_y: 0,
        },
        w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
        err_list: vec![],
    };
    let mut w = CdrWriter::with_order(ByteOrder::Little);
    av.cdr_encode(&mut w);
    let mut body = wire::DUMMY_PADDING_WORD.to_le_bytes().to_vec();
    body.extend(wire::DUMMY_PADDING_WORD.to_le_bytes());
    body.extend(w.into_bytes());
    body
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let n_topics: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(100);
    let seconds: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(10);
    let n_doubles: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(1);

    let mut pub_sock = PubSocket::new();
    let endpoint = pub_sock
        .bind("tcp://127.0.0.1:0")
        .await
        .expect("bind")
        .to_string();

    let handle = ConsumerHandle::spawn();
    let (tx, mut rx) = mpsc::channel(65_536);
    let missed = Arc::new(AtomicU64::new(0));

    let topics: Vec<String> = (0..n_topics)
        .map(|i| format!("bench/dev/{i}/double_scalar.idl5_change"))
        .collect();
    for (i, topic) in topics.iter().enumerate() {
        handle
            .subscribe_into(
                &endpoint,
                &endpoint,
                &format!("bench/dev/{i}.heartbeat"),
                topic,
                EventKind::Change,
                5,
                Arc::from(format!("bench/dev/{i}").as_str()),
                Arc::from("double_scalar"),
                tx.clone(),
                Arc::clone(&missed),
            )
            .await
            .expect("subscribe_into");
    }
    // SUB filter propagation before the flood starts, same as the crate's
    // own loopback tests.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let body = event_body(n_doubles);
    let call_info = call_info_bytes();
    let frame_bytes = body.len() + call_info.len() + topics[0].len() + 1;

    // Two `zeromq`-crate behaviors shape this bench (both found live, both
    // worth knowing for any future PUB-side use of this crate):
    //
    // 1. `PubSocket::send` never blocks — a message a peer's write buffer
    //    can't take is *silently dropped* (ZMQ RFC 29 semantics; `send`
    //    still returns `Ok`). A source-paced flood therefore measures the
    //    consumer's sustainable rate, not delivery completeness — exactly
    //    what this bench wants (a real Tango server drops on a lagging
    //    subscriber the same way).
    // 2. The peer write buffer is only flushed *during* `send` calls (its
    //    `try_send` polls the flush with a noop waker — nothing re-wakes it
    //    later). A publisher that stops sending stalls whatever is still
    //    buffered: the first cut of this bench paced itself off a delivery
    //    counter, backed off, and froze at exactly 128 delivered events.
    //    The flood must be continuous.
    //
    // So: flood flat-out for `duration`, and measure what the consumer
    // actually decodes per second.
    let duration = Duration::from_secs(seconds.clamp(3, 120));
    let published = Arc::new(AtomicU64::new(0));
    let published_pub = Arc::clone(&published);
    let publisher = tokio::spawn(async move {
        let deadline = Instant::now() + duration + Duration::from_secs(1);
        let mut i: usize = 0;
        while Instant::now() < deadline {
            let topic = &topics[i % topics.len()];
            let mut frame = ZmqMessage::from(topic.clone().into_bytes());
            frame.push_back(vec![1u8].into()); // little-endian flag
            frame.push_back(call_info.clone().into());
            frame.push_back(body.clone().into());
            pub_sock.send(frame).await.expect("publish");
            published_pub.fetch_add(1, Ordering::Relaxed);
            i += 1;
            if i % 1024 == 0 {
                tokio::task::yield_now().await;
            }
        }
        drop(pub_sock);
    });

    // The drain side: emulate the pump's recv loop for `duration`, counting
    // everything and reporting sustained ev/s once per second.
    let start = Instant::now();
    let mut last_report = Instant::now();
    let mut last_received = 0u64;
    let mut count: u64 = 0;
    while start.elapsed() < duration {
        match tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
            Ok(Some(_ev)) => {
                count += 1;
                if last_report.elapsed() >= Duration::from_secs(1) {
                    let eps = (count - last_received) as f64 / last_report.elapsed().as_secs_f64();
                    eprintln!("  {count:>10} received  {eps:>10.0} ev/s");
                    last_report = Instant::now();
                    last_received = count;
                }
            }
            Ok(None) => break,
            Err(_) => {
                eprintln!("  drain idle 3s with {count} received — stopping early");
                break;
            }
        }
    }
    let drain_elapsed = start.elapsed();
    publisher.abort();

    let missed = missed.load(Ordering::Relaxed);
    let published = published.load(Ordering::Relaxed);
    println!(
        "flood_bench: {n_topics} topics, payload {n_doubles} doubles (~{frame_bytes} B/frame), \
         {published} publish attempts (ZMQ drops the overrun silently)",
    );
    println!(
        "             {count} decoded+dispatched in {:.2}s = {:.0} ev/s sustained through the \
         actor ({missed} dropped at the full sink)",
        drain_elapsed.as_secs_f64(),
        count as f64 / drain_elapsed.as_secs_f64(),
    );
}
