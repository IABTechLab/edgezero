//! #559: an allowed option before `rename` must not end the scan early.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[serde(alias = "old", rename = "renamed")]
    #[secret]
    token: Option<String>,
}

fn main() {}
