use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use edgezero_core::geo::kv::hex;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::{
    celld_tls_proxy::{TlsProxy, client_config, pem_identity},
    local_aws::{DYNAMODB_LOCAL_IMAGE, FixtureClient, Service, published_endpoint},
};

use super::{
    artifacts::{hash, random, write_json},
    http::{AuditProxy, Endpoint, Role, operation},
    process::{COMMAND_TIMEOUT, Docker, Env, Process, run, wait_for},
};

const TABLE: &str = "edgezero-geo-proof";
const NAMESPACE: &str = "geo-proof";
const PUBLISH_TOKEN_ENV: &str = "GEO_PUBLISH_TOKEN";
const SERVE_TOKEN_ENV: &str = "GEO_SERVE_TOKEN";

pub struct Dynamo<'a> {
    pub client: FixtureClient,
    pub publish: AuditProxy,
    pub serve: AuditProxy,
    pub docker: Docker<'a>,
}

impl<'a> Dynamo<'a> {
    pub fn launch(rt: &Runtime, work: &'a Path) -> Result<Self> {
        let (docker, address) = Docker::launch(work, DYNAMODB_LOCAL_IMAGE)?;
        let origin = published_endpoint(&address).map_err(|e| anyhow!(e))?;
        let client = FixtureClient::new(&origin, Service::DynamoDb).map_err(|e| anyhow!(e))?;
        wait_for("DynamoDB Local", None, |_| {
            client
                .call("ListTables", &json!({}))
                .map(|_| true)
                .map_err(|e| anyhow!(e))
        })?;
        client.call("CreateTable", &json!({
            "TableName": TABLE,
            "BillingMode": "PAY_PER_REQUEST",
            "KeySchema": [{"AttributeName": "pk", "KeyType": "HASH"}, {"AttributeName": "sk", "KeyType": "RANGE"}],
            "AttributeDefinitions": [{"AttributeName": "pk", "AttributeType": "S"}, {"AttributeName": "sk", "AttributeType": "S"}],
        })).map_err(|e| anyhow!(e))?;
        let target = Endpoint::http(&origin)?;
        let publish = AuditProxy::start(rt, target.clone(), |request| {
            let op = operation(request);
            let write = op == "PutItem";
            (Role::Publisher, op, write)
        })?;
        let serve = AuditProxy::start(rt, target, |request| {
            let op = operation(request);
            let write = !matches!(op.as_str(), "DescribeTable" | "GetItem");
            (Role::Serving, op, write)
        })?;
        Ok(Self {
            client,
            publish,
            serve,
            docker,
        })
    }

    fn call(&self, operation: &str, payload: Value) -> Result<Value> {
        self.client
            .call(operation, &payload)
            .map_err(|e| anyhow!(e))
    }
}

pub struct Celld {
    publisher: String,
    serving: String,
    cert: PathBuf,
    endpoint: Endpoint,
    pub audit: AuditProxy,
    _tls: TlsProxy,
    _process: Process,
}

impl Celld {
    pub fn launch(
        rt: &Runtime,
        root: &Path,
        work: &Path,
        env: &Env,
        binary: &Path,
    ) -> Result<Self> {
        let publisher = hex(&random::<32>()?);
        let serving = hex(&random::<32>()?);
        let service = work.join("service");
        fs::create_dir(&service)?;
        copy_dir(&root.join("services/celld-store/src"), &service.join("src"))?;
        write_json(
            &service.join("wrangler.json"),
            &service_config(&publisher, &serving),
        )?;
        let target = Endpoint::ephemeral()?;
        let port = target.address().port().to_string();
        let mut process = Process::start(
            binary,
            ["dev", ".", "--no-watch", "--logs", "--port", &port],
            &service,
            Some(env),
        )?;
        wait_for("stock celld listener", Some(&mut process), |child| {
            Ok(child
                .as_deref()
                .unwrap()
                .output()?
                .contains(&format!("celld listening on 127.0.0.1:{port}")))
        })?;
        let serving_header = format!("Bearer {serving}");
        let audit = AuditProxy::start(rt, target, move |request| {
            let role = if request
                .headers()
                .get("authorization")
                .is_some_and(|value| value == serving_header.as_str())
            {
                Role::Serving
            } else {
                Role::Publisher
            };
            let op = request.uri().path().rsplit('/').next().unwrap_or("unknown");
            let write = !matches!(request.method().as_str(), "GET" | "HEAD");
            (role, op.to_owned(), write)
        })?;
        // Run certificate generation with the same bounded process ownership
        // and scrubbed environment as the provider CLIs.
        run(
            "openssl",
            [
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=geo-kv-proof",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-addext",
                "extendedKeyUsage=serverAuth",
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ],
            work,
            env,
            COMMAND_TIMEOUT,
        )
        .context("generating the loopback TLS certificate with OpenSSL")?;
        let cert = work.join("cert.pem");
        let (chain, key) = pem_identity(&cert, &work.join("key.pem"));
        let config = client_config(chain[0].clone());
        let tls = TlsProxy::start(chain, key, audit.endpoint.address());
        let endpoint = Endpoint::https(tls.address(), config)?;
        Ok(Self {
            publisher,
            serving,
            cert,
            endpoint,
            audit,
            _tls: tls,
            _process: process,
        })
    }

    fn request(
        &self,
        rt: &Runtime,
        op: &str,
        key: &str,
        bytes: Bytes,
        serving: bool,
    ) -> Result<(u16, Bytes)> {
        use std::fmt::Write;
        let mut path = format!("/v1/stores/geo/{op}?key=");
        for b in key.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                path.push(char::from(b));
            } else {
                write!(path, "%{b:02X}").unwrap();
            }
        }
        let token = if serving {
            &self.serving
        } else {
            &self.publisher
        };
        self.endpoint.request(
            rt,
            if op == "value" { "GET" } else { "POST" },
            &path,
            &[
                ("authorization", &format!("Bearer {token}")),
                (
                    "x-edgezero-mutation-id",
                    &URL_SAFE_NO_PAD.encode(random::<16>()?),
                ),
            ],
            bytes,
        )
    }
}

fn copy_dir(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let to = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn service_config(publisher: &str, serving: &str) -> Value {
    let policy = json!({
        "version": 1, "stores": [{"alias": "geo", "namespace": NAMESPACE}],
        "access": {"mode": "authenticated", "tokens": [
            {"id": "publisher", "sha256": hash(publisher), "grants": [{"store": "geo", "operations": ["read", "write", "delete", "list"]}]},
            {"id": "serving", "sha256": hash(serving), "grants": [{"store": "geo", "operations": ["read"]}]},
        ]},
    });
    json!({
        "name": "edgezero-store", "main": "src/index.js", "no_bundle": true, "compatibility_date": "2026-10-01",
        "durable_objects": {"bindings": [{"name": "EDGEZERO_STORE", "class_name": "EdgeZeroStore"}]},
        "migrations": [{"tag": "v1", "new_sqlite_classes": ["EdgeZeroStore"]}],
        "vars": {"EDGEZERO_STORE_POLICY": policy.to_string()},
    })
}

#[derive(Clone, Copy)]
pub enum Backend<'a> {
    Celld(&'a Celld),
    Dynamo(&'a Dynamo<'a>),
}

impl<'a> Backend<'a> {
    pub fn name(self) -> &'static str {
        match self {
            Self::Celld(_) => "celld",
            Self::Dynamo(_) => "dynamodb",
        }
    }

    pub fn audit(self, read: bool) -> &'a AuditProxy {
        match self {
            Self::Celld(celld) => &celld.audit,
            Self::Dynamo(dynamo) if read => &dynamo.serve,
            Self::Dynamo(dynamo) => &dynamo.publish,
        }
    }

    pub fn settings(self, base: &Env, work: &Path, read: bool) -> Result<(Env, PathBuf)> {
        let mut env = base.clone();
        let settings = match self {
            Self::Celld(celld) => {
                let (name, token) = if read {
                    (SERVE_TOKEN_ENV, &celld.serving)
                } else {
                    (PUBLISH_TOKEN_ENV, &celld.publisher)
                };
                env.insert("SSL_CERT_FILE", celld.cert.as_os_str().to_owned());
                env.insert(name, token.into());
                json!({"endpoint": celld.endpoint.origin(), "store": "geo", "access": {"mode": "authenticated", "token_env": name}})
            }
            Self::Dynamo(_) => {
                env.insert(
                    "AWS_ENDPOINT_URL_DYNAMODB",
                    self.audit(read).endpoint.origin().into(),
                );
                json!({"region": "us-east-1", "table": TABLE, "namespace": NAMESPACE})
            }
        };
        let role = if read { "serving" } else { "publisher" };
        let path = work.join(format!("{}-{role}.json", self.name()));
        write_json(
            &path,
            &json!({"backend": self.name(), "settings": settings}),
        )?;
        Ok((env, path))
    }

    pub fn bindings(self, work: &Path) -> Result<PathBuf> {
        let bindings = match self {
            Self::Celld(celld) => format!(
                "provider = \"celld-kv\"\nendpoint = \"{}\"\nstore = \"geo\"\n[kv.fixture_geo.access]\nmode = \"authenticated\"\ntoken_env = \"{SERVE_TOKEN_ENV}\"\n",
                celld.endpoint.origin()
            ),
            Self::Dynamo(_) => format!(
                "provider = \"aws-dynamodb\"\nregion = \"us-east-1\"\ntable = \"{TABLE}\"\nnamespace = \"{NAMESPACE}\"\n"
            ),
        };
        let path = work.join(format!("{}-bindings.toml", self.name()));
        fs::write(&path, format!("version = 1\n[kv.fixture_geo]\n{bindings}"))?;
        Ok(path)
    }

    pub fn read(self, rt: &Runtime, key: &str) -> Result<Option<Bytes>> {
        match self {
            Self::Celld(celld) => {
                let (status, body) = celld.request(rt, "value", key, Bytes::new(), false)?;
                ensure!(matches!(status, 200 | 404), "celld read status {status}");
                Ok((status == 200).then_some(body))
            }
            Self::Dynamo(dynamo) => {
                let response = dynamo.call(
                    "GetItem",
                    json!({"TableName": TABLE, "Key": dynamo_key(key), "ConsistentRead": true}),
                )?;
                if response["Item"].is_null() {
                    return Ok(None);
                }
                let encoded = response["Item"]["v"]["B"]
                    .as_str()
                    .context("DynamoDB item lacks binary value")?;
                Ok(Some(STANDARD.decode(encoded)?.into()))
            }
        }
    }

    pub fn put(self, rt: &Runtime, key: &str, bytes: Bytes) -> Result<()> {
        match self {
            Self::Celld(celld) => assert_eq!(celld.request(rt, "put", key, bytes, false)?.0, 204),
            Self::Dynamo(dynamo) => {
                let mut item = dynamo_key(key);
                item["v"] = json!({"B": STANDARD.encode(bytes)});
                dynamo.call("PutItem", json!({"TableName": TABLE, "Item": item}))?;
            }
        }
        Ok(())
    }

    pub fn remove(self, rt: &Runtime, key: &str) -> Result<()> {
        match self {
            Self::Celld(celld) => assert_eq!(
                celld.request(rt, "delete", key, Bytes::new(), false)?.0,
                204
            ),
            Self::Dynamo(dynamo) => {
                dynamo.call(
                    "DeleteItem",
                    json!({"TableName": TABLE, "Key": dynamo_key(key)}),
                )?;
            }
        }
        Ok(())
    }

    pub fn deny_serving_writes(self, rt: &Runtime, manifest_key: &str) -> Result<()> {
        if let Self::Celld(celld) = self {
            assert_eq!(
                celld
                    .request(
                        rt,
                        "put",
                        "must-not-write",
                        Bytes::from_static(b"denied"),
                        true
                    )?
                    .0,
                403
            );
            assert_eq!(
                celld
                    .request(rt, "delete", manifest_key, Bytes::new(), true)?
                    .0,
                403
            );
            assert_eq!(self.read(rt, "must-not-write")?, None);
        }
        Ok(())
    }
}

fn dynamo_key(key: &str) -> Value {
    json!({"pk": {"S": NAMESPACE}, "sk": {"S": key}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn celld_policy_separates_publisher_and_read_only_serving_tokens_without_plaintext() {
        let config = service_config("publisher-token", "serving-token");
        let policy: Value =
            serde_json::from_str(config["vars"]["EDGEZERO_STORE_POLICY"].as_str().unwrap())
                .unwrap();
        assert_eq!(policy["access"]["mode"], "authenticated");
        let tokens = &policy["access"]["tokens"];
        assert_eq!(
            tokens[0]["grants"][0]["operations"],
            json!(["read", "write", "delete", "list"])
        );
        assert_eq!(tokens[1]["grants"][0]["operations"], json!(["read"]));
        assert_eq!(tokens[0]["sha256"], hash("publisher-token"));
        assert_eq!(tokens[1]["sha256"], hash("serving-token"));
        assert!(
            !config.to_string().contains("publisher-token")
                && !config.to_string().contains("serving-token")
        );
    }
}
