//! #559: the all-field guard sees `flatten` after a name/value option.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[secret]
    api_token: String,
    #[serde(default = "std::collections::HashMap::new", flatten)]
    extra: std::collections::HashMap<String, String>,
}

fn main() {}
