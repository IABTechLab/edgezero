//! #559: container `rename_all` after name/value and list options is rejected.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
#[serde(default = "Config::new", bound(deserialize = ""), rename_all = "kebab-case")]
struct Config {
    #[secret]
    api_token: String,
}

impl Config {
    fn new() -> Self {
        Self { api_token: String::new() }
    }
}

fn main() {}
