//! The blocking driver: a thread per connection, the cppTango style.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::acceptor::{Incoming, ParsedRequest, RequestLayout, ServerConnection};
use crate::idl::server::{dispatch_Device_6, Device_6};
use crate::registry::DeviceRegistry;

/// Serve an accepted connection until the peer closes or a bad frame
/// arrives. Dispatches each request against `dev`.
pub fn serve_conn<D: Device_6>(stream: TcpStream, mut dev: D) -> io::Result<()> {
    drive_connection(stream, |conn, request, _| {
        let dispatch = dispatch_Device_6(&mut dev, &request.operation, &request.body);
        conn.submit_reply(request.meta, &dispatch);
    })
}

/// Serve an accepted connection, routing each request by its wire object key.
pub fn serve_registered_conn(stream: TcpStream, registry: &DeviceRegistry) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    drive_connection(stream, |conn, request, layout| {
        crate::giop_dispatch::dispatch_registered(conn, registry, request, layout, peer);
    })
}

fn drive_connection(
    mut stream: TcpStream,
    mut dispatch: impl FnMut(&mut ServerConnection, ParsedRequest, RequestLayout),
) -> io::Result<()> {
    let mut conn = ServerConnection::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        if let Some(bytes) = conn.poll_transmit() {
            stream.write_all(&bytes)?;
        }

        let n = stream.read(&mut buf)?;
        if conn.handle_input(&buf[..n]).is_err() {
            return Ok(()); // bad frame, drop connection
        }

        while let Some(event) = conn.poll_incoming() {
            match event {
                Incoming::Request(request, layout) => dispatch(&mut conn, request, layout),
                Incoming::PeerClosed => return Ok(()),
            }
        }
    }
}

pub fn serve<D, F>(listener: TcpListener, make_device: F) -> io::Result<()>
where
    D: Device_6 + Send + 'static,
    F: Fn() -> D + Clone + Send + 'static,
{
    for stream in listener.incoming() {
        let stream = stream?;
        let make_device = make_device.clone();
        std::thread::spawn(move || {
            let _ = serve_conn(stream, make_device());
        });
    }
    Ok(())
}

/// Serve registered devices using one blocking thread per accepted connection.
pub fn serve_registered(listener: TcpListener, registry: &DeviceRegistry) -> io::Result<()> {
    for stream in listener.incoming() {
        let stream = stream?;
        let registry = registry.clone();
        std::thread::spawn(move || {
            let _ = serve_registered_conn(stream, &registry);
        });
    }
    Ok(())
}
