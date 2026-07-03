//! IOR/corbaloc parsing and the IIOP client transport (sans-io connection
//! core + blocking `std::net` driver).

pub mod blocking;
pub mod connection;
pub mod ior;
#[cfg(feature = "tokio")]
pub mod tokio;
