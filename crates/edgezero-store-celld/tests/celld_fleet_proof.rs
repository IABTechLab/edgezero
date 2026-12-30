//! Explicit two-node official celld proof. Run `cargo test --offline --locked -p
//! edgezero-store-celld --no-default-features --features records --test
//! celld_fleet_proof -- --ignored --exact tests::fleet_proof --nocapture` with
//! absolute `CELLD_BIN`, Docker (local `rustfs/rustfs:1.0.1` or
//! `CELLD_PROOF_BUCKET_IMAGE`), Node.js (reads the service apply window), and
//! curl with `SigV4` support.
#![cfg(all(unix, feature = "records"))]

#[cfg(test)]
#[path = "fleet_support/entry.rs"]
mod tests;
