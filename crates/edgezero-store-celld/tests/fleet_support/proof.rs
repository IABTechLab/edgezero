use super::{
    Result,
    fault::{FaultProxy, Hold},
    process::{Resources, command},
    require,
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use reqwest::{Client, Method, Response, StatusCode, redirect::Policy, retry::never};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    env,
    ffi::OsString,
    fmt::Write as _,
    fs,
    future::Future,
    io,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

const COMMAND: Duration = Duration::from_secs(120);
const READY: Duration = Duration::from_secs(60);
const BUCKET: &str = "edgezero-fleet-proof";
const ACCESS: &str = "fleetproofaccess";
const SECRET: &str = "fleetproofsecret0123";
const IMAGE: &str = "rustfs/rustfs:1.0.1";

pub(super) fn binary(value: Option<OsString>) -> Result<PathBuf> {
    let binary = value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("CELLD_BIN must select an absolute official celld executable; no passing skip")?;
    Ok(binary)
}

pub(super) fn config() -> Value {
    let policy = json!({
        "version": 1_u8,
        "stores": [{"alias": "state", "namespace": "fleet-proof-state"}],
        "access": {"mode": "trusted-network", "grants": [{"store": "state", "operations": ["read", "write", "delete", "list"]}]}
    });
    json!({
        "name": "edgezero-store", "main": "src/index.js", "no_bundle": true,
        "compatibility_date": "2026-10-01",
        "durable_objects": {"bindings": [{"name": "EDGEZERO_STORE", "class_name": "EdgeZeroStore"}]},
        "migrations": [{"tag": "v1", "new_sqlite_classes": ["EdgeZeroStore"]}],
        "vars": {"EDGEZERO_STORE_POLICY": policy.to_string()}
    })
}

fn node() -> Command {
    let mut command = Command::new("node");
    command
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap_or_default());
    command
}

pub(super) async fn apply_window(source: &Path) -> Result<Duration> {
    let module =
        url::Url::from_file_path(source).map_err(|()| "expected absolute service module path")?;
    let window = command(
        node().args([
            "--input-type=module",
            "--eval",
            "
        const { EdgeZeroStore } = await import(process.argv[1]);
        const value = EdgeZeroStore.internals.LIMITS.applyWindowMs;
        if (!Number.isSafeInteger(value) || value <= 0) throw new Error('invalid applyWindowMs');
        console.log(value);
    ",
            module.as_str(),
        ]),
        Duration::from_secs(10),
    )
    .await?;
    let value = window.trim().parse::<u64>()?;
    require(value > 0, "applyWindowMs must be positive")?;
    Ok(Duration::from_millis(value))
}

fn digest(path: &Path) -> Result<String> {
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(fs::read(path)?) {
        write!(&mut encoded, "{byte:02x}")?;
    }
    Ok(encoded)
}

fn id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| format!("fixture entropy: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn ready<F, Fut>(label: &str, budget: Duration, mut probe: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    let mut last_error = None;
    timeout(budget, async {
        loop {
            match probe().await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => last_error = Some(error.to_string()),
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .map_err(|elapsed| {
        format!("timeout waiting for {label}: {elapsed}; last error: {last_error:?}")
    })?;
    Ok(())
}

struct Fleet<'binary> {
    binary: &'binary Path,
    path: PathBuf,
    endpoint: String,
}

impl Fleet<'_> {
    fn process(&self) -> Command {
        let mut cell = Command::new(self.binary);
        cell.env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.path.join("home"))
            .env("AWS_ACCESS_KEY_ID", ACCESS)
            .env("AWS_SECRET_ACCESS_KEY", SECRET)
            .env("AWS_REGION", "us-east-1")
            .env("NO_COLOR", "1");
        cell
    }

    fn args(&self, cell: &mut Command) {
        cell.args([
            "--bucket",
            &format!("s3://{BUCKET}"),
            "--endpoint",
            &self.endpoint,
        ]);
    }

    fn node(
        &self,
        name: &str,
        listen: SocketAddr,
        internal: SocketAddr,
        advertise: SocketAddr,
    ) -> Command {
        let mut cell = self.process();
        self.args(&mut cell);
        cell.args([
            "--listen",
            &listen.to_string(),
            "--internal-listen",
            &internal.to_string(),
            "--advertise",
            &advertise.to_string(),
        ])
        .env("CELLD_NODE", format!("fleet-proof-{name}"))
        .env("CELLD_WATCH", self.path.join(name));
        cell
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "keep the explicit Docker, deployment and two-node startup sequence visible"
)]
pub(super) async fn run(binary: &Path, source: &Path, resources: &mut Resources) -> Result<()> {
    let fingerprint = digest(binary)?;
    let version = command(
        Command::new(binary).arg("--version"),
        Duration::from_secs(10),
    )
    .await?;
    require(
        version.trim() == "celld 0.6.3",
        &format!("expected official celld 0.6.3, got {version}"),
    )?;
    let help = command(Command::new(binary).arg("--help"), Duration::from_secs(10)).await?;
    require(
        !help.contains("--store-api-config"),
        "CELLD_BIN is a modified celld; this proof requires an official release",
    )?;
    println!(
        "celld version: {}; executable SHA-256 {fingerprint}",
        version.trim()
    );
    println!("service src/index.js SHA-256 {}", digest(source)?);
    let apply_window = apply_window(source).await?;

    let image = env::var("CELLD_PROOF_BUCKET_IMAGE").unwrap_or_else(|_| IMAGE.to_owned());
    let label = format!("org.edgezero.fleet-proof={}", id()?);
    let container_id = resources.create_container(
        label,
        &[
            "--pull=never",
            "-p",
            "127.0.0.1::9000",
            "-e",
            &format!("RUSTFS_ACCESS_KEY={ACCESS}"),
            "-e",
            &format!("RUSTFS_SECRET_KEY={SECRET}"),
            &image,
        ],
    )?;
    let bucket = container_id.trim();
    command(resources.docker().args(["start", bucket]), COMMAND).await?;
    let published = command(
        resources.docker().args(["port", bucket, "9000/tcp"]),
        COMMAND,
    )
    .await?;
    let address = published.trim().parse::<SocketAddr>()?;
    require(
        address.ip().is_loopback(),
        "bucket must be published only on loopback",
    )?;
    let endpoint = format!("http://{address}");
    let bucket_url = format!("{endpoint}/{BUCKET}");
    ready("bucket creation", READY, || async {
        command(
            Command::new("curl").args([
                "--silent",
                "--fail",
                "--aws-sigv4",
                "aws:amz:us-east-1:s3",
                "--user",
                &format!("{ACCESS}:{SECRET}"),
                "-X",
                "PUT",
                &bucket_url,
            ]),
            Duration::from_secs(4),
        )
        .await?;
        Ok(true)
    })
    .await?;
    let fleet = Fleet {
        binary,
        path: resources.path().to_owned(),
        endpoint,
    };
    let mut diagnose = fleet.process();
    fleet.args(diagnose.arg("diagnose"));
    print!("{}", command(&mut diagnose, COMMAND).await?);
    let service = fleet.path.join("service");
    fs::create_dir_all(service.join("src"))?;
    fs::copy(source, service.join("src/index.js"))?;
    fs::write(
        service.join("wrangler.json"),
        serde_json::to_vec_pretty(&config())?,
    )?;
    let mut deploy = fleet.process();
    fleet.args(deploy.arg("deploy").arg(service));
    command(&mut deploy, COMMAND).await?;

    // Reserve every port together so neither node can be assigned another's address.
    let ports = [(); 4]
        .map(|()| TcpListener::bind("127.0.0.1:0"))
        .into_iter()
        .collect::<io::Result<Vec<_>>>()?;
    let addresses = ports
        .iter()
        .map(TcpListener::local_addr)
        .collect::<io::Result<Vec<_>>>()?;
    let [a_public, a_internal, b_public, b_internal] =
        addresses.try_into().map_err(|actual: Vec<_>| {
            format!("expected four listener addresses, got {}", actual.len())
        })?;
    let mut fault = FaultProxy::start(b_internal).await?;
    drop(ports);
    resources.node(fleet.node("a", a_public, a_internal, a_internal), "a")?;
    resources.node(fleet.node("b", b_public, b_internal, fault.address()), "b")?;
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .retry(never())
        .connect_timeout(Duration::from_secs(3))
        .timeout(COMMAND)
        .build()?;
    let via_a = Store {
        client: client.clone(),
        base: format!("http://{a_public}"),
    };
    let via_b = Store {
        client,
        base: format!("http://{b_public}"),
    };
    ready("node A", READY, || via_a.healthy()).await?;
    ready("node B", READY, || via_b.healthy()).await?;
    assertions(resources, &via_a, &via_b, &fault, apply_window).await?;
    fault.close().await;
    require(digest(binary)? == fingerprint, "tested executable changed")?;
    println!(
        "Fleet proof passed: ordinary KV and record resend neutralized; records, metadata, allocator and rejection ledger survived owner loss."
    );
    Ok(())
}

#[derive(Clone)]
struct Store {
    client: Client,
    base: String,
}

impl Store {
    fn endpoint(&self, operation: &str, key: &str) -> Result<url::Url> {
        let mut url = url::Url::parse(&format!("{}/v1/stores/state/{operation}", self.base))?;
        url.query_pairs_mut().append_pair("key", key);
        Ok(url)
    }

    async fn healthy(&self) -> Result<bool> {
        Ok(self
            .client
            .get(format!("{}/.well-known/celld/health", self.base))
            .timeout(Duration::from_secs(3))
            .send()
            .await?
            .status()
            .is_success())
    }

    async fn put(&self, key: &str, body: &str, mutation: &str) -> Result<StatusCode> {
        Ok(self
            .client
            .post(self.endpoint("put", key)?)
            .header("x-edgezero-mutation-id", mutation)
            .body(body.to_owned())
            .send()
            .await?
            .status())
    }

    async fn write(&self, key: &str, body: &str) -> Result<()> {
        expect_status(
            self.put(key, body, &id()?).await?,
            StatusCode::NO_CONTENT,
            key,
        )
    }

    async fn value(&self, key: &str) -> Result<String> {
        let response = self.client.get(self.endpoint("value", key)?).send().await?;
        expect_status(response.status(), StatusCode::OK, key)?;
        Ok(response.text().await?)
    }

    async fn records(&self) -> Result<Records<'_>> {
        let capability = self
            .client
            .get(format!("{}/v1/stores/state/capabilities", self.base))
            .send()
            .await?;
        expect_status(capability.status(), StatusCode::OK, "record preparation")?;
        let instance = instance(&capability)?.ok_or("missing prepared instance")?;
        Ok(Records {
            store: self,
            instance,
        })
    }
}

struct RecordReply {
    status: StatusCode,
    instance: Option<String>,
    json: Value,
}

struct Records<'store> {
    store: &'store Store,
    instance: String,
}

impl Records<'_> {
    async fn call(
        &self,
        operation: &str,
        key: &str,
        payload: Option<&Value>,
        mutation: &str,
    ) -> Result<RecordReply> {
        let method = if operation == "record" {
            Method::GET
        } else {
            Method::POST
        };
        let request = self
            .store
            .client
            .request(method, self.store.endpoint(operation, key)?)
            .header("x-edgezero-record-version", "1")
            .header("x-edgezero-expected-instance", &self.instance)
            .header("x-edgezero-mutation-id", mutation)
            .header("content-type", "application/json");
        let response = match payload {
            Some(body) => request.json(body).send().await?,
            None => request.send().await?,
        };
        let status = response.status();
        let instance = instance(&response)?;
        let json = if status == StatusCode::NO_CONTENT {
            Value::Null
        } else {
            response.json().await?
        };
        Ok(RecordReply {
            status,
            instance,
            json,
        })
    }

    async fn row(&self, key: &str) -> Result<Value> {
        let result = self.call("record", key, None, &id()?).await?;
        expect_status(result.status, StatusCode::OK, key)?;
        Ok(result.json)
    }

    async fn put(
        &self,
        key: &str,
        payload: &Value,
        mutation: &str,
        expected: StatusCode,
    ) -> Result<()> {
        let result = self
            .call("record-put", key, Some(payload), mutation)
            .await?;
        expect_status(
            result.status,
            expected,
            &format!("record-put {key}: {}", result.json),
        )
    }

    async fn absent(&self, key: &str) -> Result<()> {
        expect_status(
            self.call("record", key, None, &id()?).await?.status,
            StatusCode::NOT_FOUND,
            key,
        )
    }
}

fn instance(response: &Response) -> Result<Option<String>> {
    Ok(response
        .headers()
        .get("x-edgezero-store-instance")
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()?)
}

fn expect_status(actual: StatusCode, expected: StatusCode, operation: &str) -> Result<()> {
    require(
        actual == expected,
        &format!("{operation}: expected {expected}, got {actual}"),
    )
}

fn generation(row: &Value) -> Result<u64> {
    Ok(row["generation"]
        .as_str()
        .ok_or("missing generation")?
        .parse()?)
}

fn record(body: &str, mode: &str, generation: Option<u64>) -> Value {
    let mut row = json!({"body": STANDARD.encode(body), "metadata": STANDARD.encode("fleet-proof"), "ttl_ms": null, "mode": mode});
    if let Some(value) = generation {
        row["generation"] = json!(value.to_string());
    }
    row
}

#[expect(
    clippy::cognitive_complexity,
    clippy::too_many_lines,
    reason = "keep the proof's ordered state transitions and corresponding observations together"
)]
async fn assertions(
    resources: &mut Resources,
    via_a: &Store,
    via_b: &Store,
    fault: &FaultProxy,
    apply_window: Duration,
) -> Result<()> {
    // Activate the object on B, and leave a pooled peer tunnel via A.
    via_b.write("owner-probe", "b").await?;
    via_a.write("forwarded", "a").await?;
    require(
        via_a.value("forwarded").await? == "a",
        "forwarded read failed",
    )?;
    sleep(Duration::from_millis(300)).await;
    lost_reply(via_a, via_b, fault).await?;

    let records = via_a.records().await?;
    via_a.write("record-baseline", "baseline").await?;
    let mut expected_generation = generation(&records.row("record-baseline").await?)?;
    for mode in ["add", "if-generation-match"] {
        let mutation = id()?;
        fault.arm(&mutation, true, Hold::None);
        let payload = record(mode, mode, (mode != "add").then_some(expected_generation));
        records
            .put("record-resend", &payload, &mutation, StatusCode::NO_CONTENT)
            .await?;
        let (count, dropped, _) = fault.observations();
        require(
            count >= 2 && dropped,
            "record resend did not drop an actual target reply and redeliver",
        )?;
        let row = records.row("record-resend").await?;
        expected_generation += 1;
        require(
            generation(&row)? == expected_generation
                && row["body"] == payload["body"]
                && row["metadata"] == payload["metadata"],
            "record mutation did not apply exactly once",
        )?;
        println!(
            "record {mode}: {count} internal deliveries, one generation allocation, original success"
        );
        sleep(Duration::from_millis(300)).await;
    }
    let late = id()?;
    let until = Instant::now()
        .checked_add(apply_window + Duration::from_secs(1))
        .ok_or("apply window cannot fit clock")?;
    fault.arm(&late, false, Hold::Until(until));
    let delayed = records
        .call(
            "record-put",
            "record-too-late",
            Some(&record("late", "add", None)),
            &late,
        )
        .await?;
    require(
        fault.observations().0 >= 1
            && delayed.status == StatusCode::GATEWAY_TIMEOUT
            && delayed.json["error"] == "deadline"
            && delayed.instance.as_deref() == Some(&records.instance),
        &format!(
            "late delivery did not reach the object's deadline check: {} {}",
            delayed.status, delayed.json
        ),
    )?;
    records.absent("record-too-late").await?;
    println!("record delivery held beyond the apply window: rejected, no row created");

    let surviving = generation(&records.row("record-resend").await?)?;
    let rejected = id()?;
    let payload = record("must-not-appear", "add", None);
    records
        .put(
            "record-resend",
            &payload,
            &rejected,
            StatusCode::PRECONDITION_FAILED,
        )
        .await?;
    expect_status(
        records
            .call("record-delete", "record-resend", None, &id()?)
            .await?
            .status,
        StatusCode::NO_CONTENT,
        "delete record",
    )?;
    records
        .put(
            "record-resend",
            &payload,
            &rejected,
            StatusCode::PRECONDITION_FAILED,
        )
        .await?;
    records.absent("record-resend").await?;
    records
        .put(
            "record-resend",
            &record("takeover-record", "overwrite", None),
            &id()?,
            StatusCode::NO_CONTENT,
        )
        .await?;
    let takeover = records.row("record-resend").await?;
    require(
        generation(&takeover)? > surviving,
        "delete reused generation",
    )?;

    for index in 0_u8..10 {
        via_a
            .write(&format!("takeover-{index}"), &format!("v{index}"))
            .await?;
    }
    resources.kill_owner_node()?;
    ready("takeover by A", Duration::from_secs(90), || async {
        Ok(via_a.value("takeover-9").await? == "v9")
    })
    .await?;
    for index in 0_u8..10 {
        require(
            via_a.value(&format!("takeover-{index}")).await? == format!("v{index}"),
            &format!("acknowledged write {index} lost after takeover"),
        )?;
    }
    require(
        via_a.value("lost-reply").await? == "interleaved",
        "lost-reply value changed after takeover",
    )?;
    require(
        records.row("record-resend").await? == takeover,
        "acknowledged record changed after takeover",
    )?;
    records
        .put(
            "record-resend",
            &record("stale", "if-generation-match", Some(surviving)),
            &id()?,
            StatusCode::PRECONDITION_FAILED,
        )
        .await?;
    records
        .put(
            "record-resend",
            &payload,
            &rejected,
            StatusCode::PRECONDITION_FAILED,
        )
        .await?;
    let after = "record-after-takeover";
    records
        .put(
            after,
            &record("new", "add", None),
            &id()?,
            StatusCode::NO_CONTENT,
        )
        .await?;
    require(
        generation(&records.row(after).await?)? > generation(&takeover)?,
        "allocator moved backward after takeover",
    )
}

async fn lost_reply(via_a: &Store, via_b: &Store, fault: &FaultProxy) -> Result<()> {
    let mutation = id()?;
    fault.arm(&mutation, true, Hold::Second);
    let pending = via_a.put("lost-reply", "once", &mutation);
    tokio::pin!(pending);
    tokio::select! {
        result = &mut pending => return Err(format!("stock celld did not hold the resend: {result:?}").into()),
        held = ready("resend of lost call", READY, || async { Ok(fault.observations().2) }) => held?,
    }
    require(
        fault.observations().1,
        "B did not answer before proxy dropped first reply",
    )?;
    require(
        via_b.value("lost-reply").await? == "once",
        "B did not run first delivery",
    )?;
    via_b.write("lost-reply", "interleaved").await?;
    fault.release();
    let status = pending.await?;
    let (deliveries, _, _) = fault.observations();
    println!(
        "lost-reply mutation: client status {status}, proxy forwarded it {deliveries} time(s)"
    );
    expect_status(
        status,
        StatusCode::NO_CONTENT,
        "resent mutation must return first outcome",
    )?;
    require(
        via_a.value("lost-reply").await? == "interleaved",
        "resent mutation applied over a later write",
    )
}

pub(super) fn service_module() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/celld-store/src/index.js")
}

pub(super) fn selected_from_env() -> Result<PathBuf> {
    binary(env::var_os("CELLD_BIN"))
}
