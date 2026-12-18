//! #559: `rename` in a second, separate `#[serde]` attribute is still rejected.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[serde(default, bound(deserialize = ""))]
    #[serde(deserialize_with = "serde::Deserialize::deserialize", rename = "renamed")]
    #[secret]
    token: String,
}

fn main() {}
