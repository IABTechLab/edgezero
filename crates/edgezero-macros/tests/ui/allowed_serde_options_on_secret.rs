//! #559: allowed serde options (in any order, across attributes) still compile.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields, default = "Config::new")]
struct Config {
    #[serde(alias = "old_token", default)]
    #[serde(alias = "older_token")]
    #[secret]
    token: Option<String>,
    #[serde(alias = "legacy_key", deserialize_with = "String::deserialize")]
    #[secret]
    api_key: String,
}

impl Config {
    fn new() -> Self {
        Self { token: None, api_key: String::new() }
    }
}

use serde::Deserialize as _;

fn main() {}
