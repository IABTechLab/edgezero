//! `#[secret]` is incompatible with `#[serde(alias)]`: the secret walk looks
//! up only the Rust field name, so a value stored under the alias would be
//! deserialized unresolved (the store key instead of the secret).

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[serde(default, alias = "old_token")]
    #[secret]
    token: Option<String>,
}

fn main() {}
