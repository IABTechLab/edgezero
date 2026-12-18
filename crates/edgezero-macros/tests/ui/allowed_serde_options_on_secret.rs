//! #559: allowed serde options (in any order, across attributes) still compile.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
#[serde(deny_unknown_fields, default = "Config::new")]
struct Config {
    #[serde(default)]
    #[serde(deserialize_with = "Option::deserialize")]
    #[secret]
    token: Option<String>,
    #[serde(deserialize_with = "String::deserialize", default)]
    #[secret]
    api_key: String,
    #[serde(alias = "old_label", default)]
    label: String,
}

impl Config {
    fn new() -> Self {
        Self { token: None, api_key: String::new(), label: String::new() }
    }
}

use serde::Deserialize as _;

fn main() {}
