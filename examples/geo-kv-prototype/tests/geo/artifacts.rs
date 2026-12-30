use std::{
    ffi::OsStr,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use edgezero_core::geo::kv::{InventoryEntry, Manifest, Receipt, hex};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::process::{Env, run};

pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        digest.update(&chunk[..n]);
    }
    Ok(hex(&digest.finalize()))
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_reader(
        File::open(path).with_context(|| format!("opening {}", path.display()))?,
    )
    .with_context(|| format!("decoding {}", path.display()))
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    serde_json::to_writer_pretty(File::create(path)?, value)?;
    Ok(())
}

pub fn synthetic_csv(country: &str, subdivision: &str) -> [(&'static str, String); 3] {
    use std::fmt::Write;
    let mut ipv4 = String::from("network,geoname_id,registered_country_geoname_id\n");
    for i in 0..120 {
        let id = match i {
            1 => 3,
            2 => 2,
            _ => 1,
        };
        writeln!(ipv4, "192.0.2.{}/32,{id},2", i * 2).unwrap();
    }
    ipv4.push_str("198.51.100.0/24,,1\n203.0.113.0/24,4,1\n");
    [
        (
            "GeoLite2-City-Locations-en.csv",
            format!(
                "geoname_id,country_iso_code,subdivision_1_iso_code\n1,{country},{subdivision}\n2,GB,\n3,XK,\n4,,\n"
            ),
        ),
        ("GeoLite2-City-Blocks-IPv4.csv", ipv4),
        (
            "GeoLite2-City-Blocks-IPv6.csv",
            "network,geoname_id\n2001:db8::/126,2\n".into(),
        ),
    ]
}

pub struct Artifact {
    pub dir: PathBuf,
    pub source: PathBuf,
    pub receipt: Receipt,
    pub inventory: Vec<InventoryEntry>,
    pub manifest: Manifest,
    pub pin: String,
}

impl Artifact {
    pub fn build(
        tool: &Path,
        work: &Path,
        env: &Env,
        source: PathBuf,
        dir: PathBuf,
        budget: usize,
        timeout: Duration,
    ) -> Result<Self> {
        run(
            tool,
            [
                OsStr::new("build"),
                source.as_os_str(),
                dir.as_os_str(),
                OsStr::new(&budget.to_string()),
            ],
            work,
            env,
            timeout,
        )?;
        let receipt: Receipt = read_json(&dir.join("receipt.json"))?;
        let manifest: Manifest = read_json(&dir.join(&receipt.manifest_key))?;
        let inventory = read_json(&dir.join("inventory.json"))?;
        let pin = format!("{}@{}", manifest.generation, hex(&receipt.manifest_hash));
        Ok(Self {
            dir,
            source,
            receipt,
            inventory,
            manifest,
            pin,
        })
    }

    pub fn inventory_digest(&self) -> Result<String> {
        // The tool emits entries in a stable order, but the legacy report hashes
        // their compact JSON rather than the pretty-printed inventory file.
        Ok(hash(serde_json::to_vec(&self.inventory)?))
    }

    pub fn summary(&self) -> Result<Value> {
        Ok(json!({
            "pin": self.pin,
            "objects": self.inventory.len(),
            "encoded_bytes": self.inventory.iter().map(|item| item.bytes).sum::<usize>(),
            "inventory_sha256": self.inventory_digest()?,
            "source": self.manifest.source,
        }))
    }

    pub fn root_v4(&self) -> Result<String> {
        let root = self
            .manifest
            .ipv4
            .as_ref()
            .context("missing synthetic IPv4 root")?;
        Ok(format!(
            "geo/v1/{}/v4/{}",
            self.manifest.generation,
            hex(&root.hash)
        ))
    }
}

pub struct Licensed {
    pub artifact: Artifact,
    pub report: Value,
    pub workload: Vec<String>,
}

impl Licensed {
    pub fn open(artifact: Artifact) -> Result<Self> {
        let report = read_json(&artifact.dir.join("build-report.json"))?;
        let workload = sample_reader_addresses(&artifact.source, &report)?;
        Ok(Self {
            artifact,
            report,
            workload,
        })
    }
}

fn sample_reader_addresses(source: &Path, report: &Value) -> Result<Vec<String>> {
    let mut workload = Vec::new();
    for (family, key) in [(4, "ipv4"), (6, "ipv6")] {
        let count = report[key]["source_networks"]
            .as_u64()
            .context("missing source network count")?;
        let stride = (usize::try_from(count)? / 64).max(1);
        let input = File::open(source.join(format!("GeoLite2-City-Blocks-IPv{family}.csv")))?;
        for (row, line) in BufReader::new(input).lines().enumerate().skip(1) {
            let line = line?;
            if row % stride != 0 {
                continue;
            }
            let address = line.split(',').next().unwrap().split('/').next().unwrap();
            workload.push(if family == 4 {
                address.to_owned()
            } else {
                format!("\"[{address}]\"")
            });
            if row >= stride * 64 {
                break;
            }
        }
    }
    ensure!(
        !workload.is_empty(),
        "City workload requires source networks"
    );
    Ok(workload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_generations_preserve_boundaries_unsupported_country_only_and_missing_geoname() {
        let a = synthetic_csv("US", "CA");
        let b = synthetic_csv("DE", "BE");
        assert_eq!(a[0].0, "GeoLite2-City-Locations-en.csv");
        assert!(a[0].1.contains("1,US,CA\n2,GB,\n3,XK,"));
        assert!(b[0].1.contains("1,DE,BE"));
        assert_eq!(a[1].1, b[1].1);
        assert!(a[1].1.contains("192.0.2.0/32,1,2\n192.0.2.2/32,3,2"));
        assert!(a[1].1.contains("192.0.2.238/32"));
        assert!(a[1].1.contains("198.51.100.0/24,,1"));
        assert!(a[2].1.contains("2001:db8::/126,2"));
    }
}
