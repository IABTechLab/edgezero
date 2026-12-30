//! One pinned local AWS emulator stack, shared by both guarded Cargo suites.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::{CANCELLED, Result, check_cancelled};

#[path = "aws/command.rs"]
mod command;
#[path = "../../../edgezero-cli/tests/support/local_aws.rs"]
mod local_aws;
#[cfg(test)]
#[path = "aws/tests.rs"]
mod tests;

use command::{capture, cleanup};
use local_aws::{DYNAMODB_LOCAL_IMAGE, Endpoint, FixtureClient, Service, published_endpoint};

// Multi-architecture index digests: Moto 5.2.2 and AppConfig Agent 2.0.224095.
const MOTO_IMAGE: &str = "ghcr.io/getmoto/motoserver@sha256:d8ae5edc2bf080e7e4c13f9bd4b29b53ac3b4427e92956318db3dbe23ec43eb7";
const AGENT_IMAGE: &str = "public.ecr.aws/aws-appconfig/aws-appconfig-agent@sha256:cd604064652c56d9d6dc8435aa0d4bf3e90aa348830fa3b8a7b8650e3500ec3e";
const IMAGES: [&str; 3] = [DYNAMODB_LOCAL_IMAGE, MOTO_IMAGE, AGENT_IMAGE];
const AGENT_TOKEN: &str = "local-agent-token";
const DOCKER_WAIT: Duration = Duration::from_secs(30);
const READY_WAIT: Duration = Duration::from_secs(60);
const CARGO_WAIT: Duration = Duration::from_mins(20);

const SUITES: [(&str, &str, &[&str]); 2] = [
    (
        "generated ordinary and record AWS consumers",
        "generated_native_aws_emulator_contracts\ngenerated_native_aws_emulator_contracts_records",
        &["-p", "edgezero-cli", "--test", "native_aws_emulator_proof"],
    ),
    (
        "record provider against DynamoDB Local",
        "dynamodb_records_local_contract\ndynamodb_records_local_simulated_expiry_reopen",
        &[
            "-p",
            "edgezero-store-aws",
            "--no-default-features",
            "--features",
            "dynamodb-records",
            "--test",
            "dynamodb_records_local",
        ],
    ),
];

pub(super) fn run(root: &Path) -> Result<()> {
    let work = tempfile::Builder::new().prefix("edgezero-aws-").tempdir()?;
    capture(
        work.path(),
        Command::new("docker").arg("info"),
        Duration::from_secs(20),
    )?;
    let resources = Resources::new(work)?;
    let proof = resources
        .start()
        .and_then(|endpoints| resources.test(root, &endpoints));
    if let Err(error) = &proof {
        eprintln!("Native AWS integration failed: {error}");
        resources.logs();
    }
    let released = resources.release();
    let removed = resources.work.close();
    proof.and(released).and(removed.map_err(Into::into))?;
    // A signal during otherwise successful teardown must not yield a green run.
    Ok(check_cancelled(&CANCELLED)?)
}

struct Resources {
    work: tempfile::TempDir,
    config: PathBuf,
    network: String,
    containers: [String; 3],
}

impl Resources {
    fn new(work: tempfile::TempDir) -> Result<Self> {
        let prefix = work
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid AWS temporary directory name")?;
        Ok(Self {
            config: work.path().canonicalize()?.join("configs"),
            network: format!("{prefix}-network"),
            containers: [
                format!("{prefix}-dynamo"),
                format!("{prefix}-moto"),
                format!("{prefix}-agent"),
            ],
            work,
        })
    }

    fn docker(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let output = capture(self.work.path(), Command::new("docker").args(args), timeout)?;
        Ok(output.stdout)
    }

    fn start(&self) -> Result<Endpoints> {
        for image in IMAGES {
            println!("Pulling pinned service {image}");
            self.docker(&["pull", image], Duration::from_mins(3))?;
        }
        fs::create_dir(&self.config)?;
        fs::write(self.config.join("probe:test:ready"), "agent-ready\n")?;
        // This bridge supports the published ports; it is not an egress-deny sandbox.
        self.docker(&["network", "create", &self.network], DOCKER_WAIT)?;
        let [dynamo, moto, agent] = &self.containers;
        self.container(
            dynamo,
            "127.0.0.1::8000",
            &[
                "--network-alias",
                "dynamodb",
                DYNAMODB_LOCAL_IMAGE,
                "-jar",
                "DynamoDBLocal.jar",
                "-inMemory",
                "-sharedDb",
                "-disableTelemetry",
            ],
        )?;
        self.container(moto, "127.0.0.1::5000", &[MOTO_IMAGE])?;
        self.container(
            agent,
            "127.0.0.1::2772",
            &[
                "--mount",
                &format!(
                    "type=bind,source={},target=/configs,readonly",
                    self.config.display()
                ),
                "--env",
                "LOCAL_DEVELOPMENT_DIRECTORY=/configs",
                "--env",
                "SERVICE_REGION=us-east-1",
                "--env",
                "AWS_ACCESS_KEY_ID=DUMMYLOCAL",
                "--env",
                "AWS_SECRET_ACCESS_KEY=DUMMYLOCAL",
                "--env",
                "AWS_EC2_METADATA_DISABLED=true",
                "--env",
                &format!("ACCESS_TOKEN={AGENT_TOKEN}"),
                "--env",
                "HTTP_HOST=0.0.0.0",
                "--env",
                "POLL_INTERVAL=1s",
                AGENT_IMAGE,
            ],
        )?;
        let port = |container, port| -> Result<String> {
            let address = self.docker(&["port", container, port], DOCKER_WAIT)?;
            Ok(published_endpoint(&address)?)
        };
        let endpoints = Endpoints {
            dynamo: port(dynamo, "8000/tcp")?,
            moto: port(moto, "5000/tcp")?,
            agent: port(agent, "2772/tcp")?,
        };
        endpoints.wait_ready()?;
        Ok(endpoints)
    }

    fn container(&self, name: &str, publish: &str, args: &[&str]) -> Result<()> {
        let mut command = Command::new("docker");
        command
            .args([
                "run",
                "-d",
                "--pull=never",
                "--name",
                name,
                "--network",
                &self.network,
                "--publish",
                publish,
            ])
            .args(args);
        capture(self.work.path(), &mut command, DOCKER_WAIT)?;
        Ok(())
    }

    fn test(&self, root: &Path, endpoints: &Endpoints) -> Result<()> {
        println!("Pinned local AWS services ready; running generated consumer contracts");
        let work = self.config.parent().ok_or("missing AWS work directory")?;
        for (name, required, args) in SUITES {
            println!("Running {name}");
            let mut command = Command::new("bash");
            command
                .current_dir(root)
                .args([
                    "scripts/run_test_nonzero.sh",
                    "--ignored",
                    required,
                    "cargo",
                    "test",
                    "--offline",
                    "--locked",
                ])
                .args(args)
                .env("RUST_TEST_THREADS", "1")
                .env("TMPDIR", work)
                .env("EDGEZERO_AWS_TEST_DYNAMODB_ENDPOINT", &endpoints.dynamo)
                .env("EDGEZERO_AWS_TEST_SECRETS_ENDPOINT", &endpoints.moto)
                .env("EDGEZERO_AWS_TEST_AGENT_ENDPOINT", &endpoints.agent)
                .env("EDGEZERO_AWS_TEST_AGENT_DIRECTORY", &self.config)
                .env("EDGEZERO_AWS_TEST_AGENT_TOKEN", AGENT_TOKEN);
            let output = capture(self.work.path(), &mut command, CARGO_WAIT)?;
            print!("{}", output.stdout);
            eprint!("{}", output.stderr);
        }
        Ok(())
    }

    fn logs(&self) {
        for name in &self.containers {
            let result = cleanup(
                self.work.path(),
                Command::new("docker").args(["logs", name]),
                Duration::from_secs(10),
            );
            match result {
                Ok(output) => eprintln!("--- {name} logs ---\n{}{}", output.stdout, output.stderr),
                Err(error) => eprintln!("Cannot collect {name} logs: {error}"),
            }
        }
    }

    fn release(&self) -> Result<()> {
        let mut result = Ok(());
        for name in &self.containers {
            let attempt = cleanup(
                self.work.path(),
                Command::new("docker").args(["rm", "-f", name]),
                Duration::from_secs(10),
            );
            result = result.and(attempt.map(|_| ()));
        }
        let network = cleanup(
            self.work.path(),
            Command::new("docker").args(["network", "rm", &self.network]),
            Duration::from_secs(20),
        );
        result.and(network.map(|_| ()))
    }
}

struct Endpoints {
    dynamo: String,
    moto: String,
    agent: String,
}

impl Endpoints {
    fn wait_ready(&self) -> Result<()> {
        let dynamo = FixtureClient::new(&self.dynamo, Service::DynamoDb)?;
        let moto = FixtureClient::new(&self.moto, Service::SecretsManager)?;
        let agent = Endpoint::new(&self.agent)?;
        let deadline = Instant::now() + READY_WAIT;
        let mut last_error;
        loop {
            check_cancelled(&CANCELLED)?;
            match readiness(&dynamo, &moto, agent) {
                Ok(()) => return Ok(()),
                Err(error) => last_error = error,
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "Local AWS services did not become ready within 60 seconds: {last_error}"
                )
                .into());
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

fn readiness(dynamo: &FixtureClient, moto: &FixtureClient, agent: Endpoint) -> Result<()> {
    dynamo.call("ListTables", &json!({}))?;
    moto.call("ListSecrets", &json!({}))?;
    let (status, body) = agent.request(
        "GET",
        "/applications/probe/environments/test/configurations/ready",
        &[("Authorization", &format!("Bearer {AGENT_TOKEN}"))],
        b"",
        4096,
    )?;
    if status != 200 || body != b"agent-ready\n" {
        return Err(format!("unexpected Agent readiness response: HTTP {status}").into());
    }
    Ok(())
}
