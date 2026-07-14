//! The blocking driver: a thread per connection, the cppTango style.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};

use tango_server_api::server::{dispatch_Device_6, Device_6};

use crate::acceptor::{Event, ServerConnection};

/// Serve an accepted connection until the peer closes or a bad frame
/// arrives. Dispatches each request against `dev`.
pub fn serve_conn<D: Device_6>(mut stream: TcpStream, mut dev: D) -> io::Result<()> {
    let mut conn = ServerConnection::new();
    let mut buf = [0u8; 64*1024];

    loop {
        if let Some(bytes) = conn.poll_transmit() {
            stream.write_all(&bytes)?;
        }

        let n = stream.read(&mut buf)?;
        if conn.handle_input(&buf[..n]).is_err() {
            return Ok(()); // bad frame, drop connection
        }

        while let Some(event) = conn.poll_event() {
            match event {
                Event::Request(parsed_request) => {
                    let dispatch = dispatch_Device_6(&mut dev, &parsed_request.operation, &parsed_request.body);
                    conn.submit_reply(parsed_request.meta, &dispatch);
                },
                Event::PeerClosed => return Ok(()),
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