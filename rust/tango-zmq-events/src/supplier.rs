//! Loopback Tango ZMQ publisher for IDL 5 attribute events. The caller owns
//! heartbeat scheduling, sampling, and subscription validation.

use std::collections::HashMap;
use std::io;

use tango_cdr::{Cdr, CdrWriter};
use tango_types::generated::{AttributeValue_5, DevVarLongStringArray, ZmqCallInfo};
use zeromq::{PubSocket, Socket, SocketSend, ZmqError, ZmqMessage};

use crate::wire::DUMMY_PADDING_WORD;

const LOOPBACK_EPHEMERAL: &str = "tcp://127.0.0.1:0";
const TANGO_RELEASE: i32 = 1000;
const ZMQ_RELEASE: i32 = 40_304;

/// The admin command's reply data, owned separately from the publishing sockets.
#[derive(Clone, Debug)]
pub struct Rendezvous {
    heartbeat_endpoint: String,
    event_endpoint: String,
    fqdn_prefix: String,
    channel: String,
}

impl Rendezvous {
    /// Reply to the `ZmqEventSubscriptionChange` `info` probe.
    pub fn info(&self) -> DevVarLongStringArray {
        DevVarLongStringArray {
            lvalue: vec![TANGO_RELEASE],
            svalue: vec![
                format!("Heartbeat: {}", self.heartbeat_endpoint),
                format!("Event: {}", self.event_endpoint),
            ],
        }
    }

    /// Reply for a validated subscription. Pass a bare event type such as
    /// `change`, or its `idl5_`-prefixed spelling.
    pub fn subscription(
        &self,
        device: &str,
        attribute: &str,
        event_type: &str,
    ) -> DevVarLongStringArray {
        DevVarLongStringArray {
            lvalue: vec![TANGO_RELEASE, 5, 10_000, 0, 0, ZMQ_RELEASE],
            svalue: vec![
                self.heartbeat_endpoint.clone(),
                self.event_endpoint.clone(),
                self.event_topic(device, attribute, event_type),
                self.channel.clone(),
            ],
        }
    }

    fn event_topic(&self, device: &str, attribute: &str, event_type: &str) -> String {
        let event_type = event_type.to_lowercase();
        let event_type = event_type.strip_prefix("idl5_").unwrap_or(&event_type);
        format!("{}{device}/{attribute}.idl5_{event_type}", self.fqdn_prefix).to_lowercase()
    }
}

/// Owns the separate heartbeat and event PUB sockets and the event counters.
pub struct Supplier {
    heartbeat_pub: PubSocket,
    event_pub: PubSocket,
    rendezvous: Rendezvous,
    counters: HashMap<String, u32>,
}

impl Supplier {
    /// Bind two ephemeral IPv4 loopback PUB endpoints. `database_host` is the
    /// `host:port` used in the Tango topic names, not a bind address.
    pub async fn bind(database_host: &str, server_id: &str) -> io::Result<Self> {
        let mut heartbeat_pub = PubSocket::new();
        let heartbeat_endpoint = heartbeat_pub
            .bind(LOOPBACK_EPHEMERAL)
            .await
            .map_err(zmq_io_error)?
            .to_string();
        let mut event_pub = PubSocket::new();
        let event_endpoint = event_pub
            .bind(LOOPBACK_EPHEMERAL)
            .await
            .map_err(zmq_io_error)?
            .to_string();
        let fqdn_prefix = format!("tango://{database_host}/");
        let channel = format!("{fqdn_prefix}dserver/{server_id}").to_lowercase();
        Ok(Self {
            heartbeat_pub,
            event_pub,
            rendezvous: Rendezvous {
                heartbeat_endpoint,
                event_endpoint,
                fqdn_prefix,
                channel,
            },
            counters: HashMap::new(),
        })
    }

    pub fn rendezvous(&self) -> Rendezvous {
        self.rendezvous.clone()
    }

    /// Send a heartbeat. The heartbeat header always has counter zero.
    pub async fn heartbeat(&mut self) -> io::Result<()> {
        let topic = format!("{}.heartbeat", self.rendezvous.channel);
        self.heartbeat_pub
            .send(header(topic, 0))
            .await
            .map_err(zmq_io_error)
    }

    /// Publish an IDL 5 attribute value on the same topic as the rendezvous.
    /// PUB delivery is best-effort; counters advance on each publish attempt.
    pub async fn publish(
        &mut self,
        device: &str,
        attribute: &str,
        event_type: &str,
        value: &AttributeValue_5,
    ) -> io::Result<()> {
        let topic = self.rendezvous.event_topic(device, attribute, event_type);
        // cppTango starts the receiver counter at zero and treats zero as a duplicate.
        let next = self.counters.entry(topic.clone()).or_insert(1);
        let ctr = *next;
        *next = ctr.wrapping_add(1);
        self.event_pub
            .send(event_message(topic, ctr, value))
            .await
            .map_err(zmq_io_error)
    }
}

fn zmq_io_error(error: ZmqError) -> io::Error {
    match error {
        ZmqError::Network(error) => error,
        other => io::Error::other(other),
    }
}

fn header(topic: String, ctr: u32) -> ZmqMessage {
    let mut call_info = CdrWriter::new();
    ZmqCallInfo {
        version: 1,
        ctr,
        method_name: String::new(),
        oid: Vec::new(),
        call_is_except: false,
    }
    .cdr_encode(&mut call_info);
    let mut msg = ZmqMessage::from(topic);
    msg.push_back(b"\x01".as_slice().into());
    msg.push_back(call_info.into_bytes().into());
    msg
}

fn event_message(topic: String, ctr: u32, value: &AttributeValue_5) -> ZmqMessage {
    let mut msg = header(topic, ctr);
    let mut body = CdrWriter::new();
    // Encode at logical offset 8, but send only one padding word before the body.
    body.u32(0);
    body.u32(DUMMY_PADDING_WORD);
    value.cdr_encode(&mut body);
    body.buf.drain(..4);
    msg.push_back(body.into_bytes().into());
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use tango_types::generated::{
        AttrDataFormat, AttrQuality, AttrValUnion, AttributeDim, TimeVal,
    };
    use zeromq::{SocketRecv, SubSocket};

    fn double_scalar() -> AttributeValue_5 {
        AttributeValue_5 {
            value: AttrValUnion::ATT_DOUBLE(vec![123_456.789012345]),
            quality: AttrQuality::ATTR_VALID,
            data_format: AttrDataFormat::SCALAR,
            data_type: 5,
            time: TimeVal {
                tv_sec: 1_700_000_000,
                tv_usec: 123_456,
                tv_nsec: 0,
            },
            name: "double_scalar".into(),
            r_dim: AttributeDim { dim_x: 1, dim_y: 0 },
            w_dim: AttributeDim { dim_x: 0, dim_y: 0 },
            err_list: vec![],
        }
    }

    #[test]
    fn heartbeat_and_event_use_the_expected_frame_layout() {
        let topic = "tango://db:10000/dserver/sample/1.heartbeat";
        let event_topic = "tango://db:10000/sample/dev/1/double_scalar.idl5_change";
        // Little-endian ZmqCallInfo: version 1, counter, empty string and OID, no exception.
        let mut call = *b"\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0";
        let heartbeat = header(topic.to_owned(), 0);
        assert_eq!(
            heartbeat.iter().map(|f| f.as_ref()).collect::<Vec<_>>(),
            [topic.as_bytes(), b"\x01", &call],
        );

        let counter = 0x1020_3040_u32;
        call[4..8].copy_from_slice(&counter.to_le_bytes());
        let value = double_scalar();
        let event = event_message(event_topic.to_owned(), counter, &value);
        // The supplier must transmit just one filler word. Encoding at offset
        // zero gives the same CDR alignment as the supplier's logical offset 8.
        let mut cdr = CdrWriter::new();
        value.cdr_encode(&mut cdr);
        let mut body = b"\xc0\xde\xc0\xde".to_vec();
        body.extend(cdr.into_bytes());
        assert_eq!(
            event.iter().map(|f| f.as_ref()).collect::<Vec<_>>(),
            [event_topic.as_bytes(), b"\x01", &call, &body],
        );
    }

    #[tokio::test]
    async fn loopback_rendezvous_and_counters() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut supplier = Supplier::bind("DB:10000", "Demo/Test").await.unwrap();
            let rendezvous = supplier.rendezvous();
            let reply = rendezvous.subscription("Test/Dev/1", "Double_Scalar", "CHANGE");
            assert_eq!(reply.lvalue, [1000, 5, 10_000, 0, 0, 40_304]);
            let [heartbeat_ep, event_ep, topic, channel] = reply.svalue.as_slice() else {
                panic!("expected a four-string rendezvous");
            };
            assert_ne!(heartbeat_ep, event_ep);
            for endpoint in [heartbeat_ep, event_ep] {
                let port = endpoint.strip_prefix("tcp://127.0.0.1:").unwrap();
                assert_ne!(port.parse::<u16>().unwrap(), 0);
            }
            let info = rendezvous.info();
            assert_eq!(info.lvalue, [1000]);
            assert_eq!(
                info.svalue,
                [
                    format!("Heartbeat: {heartbeat_ep}"),
                    format!("Event: {event_ep}")
                ]
            );
            assert_eq!(
                topic,
                "tango://db:10000/test/dev/1/double_scalar.idl5_change"
            );
            assert_eq!(channel, "tango://db:10000/dserver/demo/test");

            let heartbeat_topic = format!("{channel}.heartbeat");
            let mut heartbeat_sub = SubSocket::new();
            heartbeat_sub.subscribe(&heartbeat_topic).await.unwrap();
            heartbeat_sub.connect(heartbeat_ep).await.unwrap();
            let mut event_sub = SubSocket::new();
            event_sub
                .subscribe("tango://db:10000/test/dev/1/")
                .await
                .unwrap();
            event_sub.connect(event_ep).await.unwrap();
            let value = double_scalar();

            // PUB/SUB filter propagation is asynchronous. Wait for a warm-up
            // event before asserting the very first counter on each test topic.
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            let (heartbeat, warmup) = tokio::select! {
                ready = async { tokio::join!(heartbeat_sub.recv(), event_sub.recv()) } => ready,
                () = async {
                    loop {
                        tick.tick().await;
                        supplier.heartbeat().await.unwrap();
                        supplier.publish("test/dev/1", "warmup", "change", &value).await.unwrap();
                    }
                } => unreachable!(),
            };
            assert_eq!(
                heartbeat.unwrap().into_vec(),
                header(heartbeat_topic, 0).into_vec()
            );
            let warmup = warmup.unwrap();

            let periodic_topic = &rendezvous
                .subscription("test/dev/1", "double_scalar", "periodic")
                .svalue[2];
            for (event_type, topic, ctr) in [
                ("change", topic, 1),
                ("periodic", periodic_topic, 1),
                ("IDL5_CHANGE", topic, 2),
            ] {
                supplier
                    .publish("TEST/DEV/1", "DOUBLE_SCALAR", event_type, &value)
                    .await
                    .unwrap();
                let msg = loop {
                    let msg = event_sub.recv().await.unwrap();
                    if msg.get(0) != warmup.get(0) {
                        break msg;
                    }
                };
                assert_eq!(
                    msg.into_vec(),
                    event_message(topic.clone(), ctr, &value).into_vec()
                );
            }
        })
        .await
        .expect("supplier loopback timed out");
    }
}
