//! Supervise both guarded proofs against one official celld executable.
use crate::{Result, checks::output_until, lower_hex, require};
use sha2::{Digest as _, Sha256};
use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const VERSION: &str = "celld 0.6.3";
const PREREQUISITE: &str =
    "CELLD_BIN must explicitly select an absolute official celld executable; no passing skip";
const INHERITED: &[&str] = &[
    "PATH",
    "HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "RUSTC",
    "RUSTDOC",
    "RUSTFLAGS",
    "CARGO_BUILD_JOBS",
    "CARGO_PROFILE_DEV_DEBUG",
    "CARGO_TARGET_DIR",
    "EDGEZERO_GENERATED_TEST_TARGET_DIR",
    "TMPDIR",
];
const CLI_SENTINELS: &str = "generated_native_consumer_uses_stock_celld_store_service\ngenerated_native_consumer_uses_stock_celld_store_records";
const RECORD_SENTINEL: &str = "stock_celld_public_contract_races_and_lost_acknowledgement";

pub(super) fn run(root: &Path) -> Result<()> {
    require(
        cfg!(target_os = "linux"),
        "official celld TLS proof requires Linux fixture trust through SSL_CERT_FILE",
    )?;
    run_selected(root, &selected_binary(env::var_os("CELLD_BIN"))?)
}

fn run_selected(root: &Path, binary: &Path) -> Result<()> {
    let service = root.join("services/celld-store");
    let fingerprint = digest(binary)?;
    let release = |flag| {
        capture(
            fixture_command(binary, root, binary, &service).arg(flag),
            Duration::from_secs(10),
        )
    };
    check_version(&release("--version")?)?;
    require(
        !release("--help")?.contains("--store-api-config"),
        "selected celld is a modified build; this proof requires the official release",
    )?;
    println!("celld executable SHA-256 {fingerprint}");
    for &(sentinels, args) in TARGETS {
        unchanged(binary, &fingerprint)?;
        let mut command = fixture_command(
            &root.join("scripts/run_test_nonzero.sh"),
            root,
            binary,
            &service,
        );
        command
            .args([
                "--ignored",
                sentinels,
                "cargo",
                "test",
                "--offline",
                "--locked",
            ])
            .args(args);
        let result = capture(&mut command, Duration::from_secs(600));
        unchanged(binary, &fingerprint)?;
        print!("{}", result?);
    }
    println!(
        "Generated consumers and stock record contract passed against official celld and the EdgeZero store service."
    );
    Ok(())
}

const TARGETS: &[(&str, &[&str])] = &[
    (
        CLI_SENTINELS,
        &[
            "-p",
            "edgezero-cli",
            "--no-default-features",
            "--features",
            "cli,edgezero-adapter-axum",
            "--test",
            "celld_generated_proof",
            "generated_native_consumer_uses_stock_celld_store_",
        ],
    ),
    (
        RECORD_SENTINEL,
        &[
            "-p",
            "edgezero-store-celld",
            "--no-default-features",
            "--features",
            "records",
            "--test",
            "stock_records_interop",
        ],
    ),
];

fn selected_binary(value: Option<OsString>) -> Result<PathBuf> {
    let path = value.map(PathBuf::from).ok_or(PREREQUISITE)?;
    require(path.is_absolute(), PREREQUISITE)?;
    Ok(path)
}

fn check_version(version: &str) -> Result<()> {
    require(
        version.trim() == VERSION,
        format!(
            "selected celld reports {:?}, not the pinned {VERSION:?}",
            version.trim()
        ),
    )
}

fn fixture_command(program: &Path, root: &Path, binary: &Path, service: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env_clear()
        .envs(
            INHERITED
                .iter()
                .filter_map(|name| env::var_os(name).map(|value| (name, value))),
        )
        .env("RUST_TEST_THREADS", "1")
        .env("CELLD_BIN", binary)
        .env("EDGEZERO_CELLD_STORE_SERVICE", service);
    command
}

fn capture(command: &mut Command, timeout: Duration) -> Result<String> {
    output_until(command, 8 * 1024 * 1024, Instant::now() + timeout)
}

fn digest(binary: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    let mut reader = BufReader::new(File::open(binary)?);
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        sha.update(bytes);
        let count = bytes.len();
        reader.consume(count);
    }
    Ok(lower_hex(&sha.finalize()))
}

fn unchanged(binary: &Path, fingerprint: &str) -> Result<()> {
    require(
        digest(binary)? == fingerprint,
        "celld executable changed during proof",
    )
}

#[cfg(test)]
mod tests;
