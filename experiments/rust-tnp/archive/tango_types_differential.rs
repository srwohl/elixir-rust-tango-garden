//! Cross-language differential: the IR-driven Elixir oracle (`Tango.CDR.Interp`)
//! encodes a canonical sample of each golden type and emits the bytes into
//! `fixtures.json`. Here the *generated Rust* codec decodes those oracle bytes
//! and re-encodes them; the test asserts the result is byte-identical and that
//! decoding consumed the whole buffer.
//!
//! This is the `interp_roundtrip_test` gone cross-language: same goldens, same
//! oracle bytes, a different backend. Green means the generated Rust codec is
//! byte-compatible with the omniORB-validated wire format over the Profile-A
//! (unbounded, no `any`/`objref`/pipe) surface.

use std::path::Path;

use serde_json::Value;
use tango_types::generated;

fn fixtures() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/fixtures.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read {}: {e}\nrun scripts/gen_rust.exs first",
            path.display()
        )
    });
    match serde_json::from_str(&raw).expect("fixtures.json is valid JSON") {
        Value::Array(a) => a,
        _ => panic!("fixtures.json must be a JSON array"),
    }
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
        .collect()
}

#[test]
fn rust_codec_reproduces_oracle_bytes() {
    let fixtures = fixtures();
    assert!(
        !fixtures.is_empty(),
        "no fixtures — run scripts/gen_rust.exs"
    );

    let mut covered = 0usize;
    let mut failures = Vec::new();

    for f in &fixtures {
        let name = f["name"].as_str().expect("fixture.name");
        let expected = hex_to_bytes(f["hex"].as_str().expect("fixture.hex"));

        match generated::roundtrip(name, &expected) {
            Some(Ok(got)) if got == expected => covered += 1,
            Some(Ok(got)) => failures.push(format!(
                "{name}: byte mismatch\n  expected {}\n  got      {}",
                hex(&expected),
                hex(&got)
            )),
            Some(Err(e)) => failures.push(format!("{name}: decode error {e:?}")),
            None => failures.push(format!("{name}: not covered by generated::roundtrip")),
        }
    }

    println!(
        "[rust differential] {covered}/{} Profile-A goldens reproduced byte-identically",
        fixtures.len()
    );

    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
