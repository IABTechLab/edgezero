//! #559: a name/value option before `rename` must not end the scan early.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[serde(default = "Option::default", rename = "renamed")]
    #[secret]
    token: Option<String>,
}

fn main() {}
