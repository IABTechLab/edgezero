use super::{AxumOutboundClient, destination};
use edgezero_core::EdgeError;
use edgezero_core::outbound::{
    ClientCertificateChain, ClientIdentityError, ClientIdentityHosts, ClientIdentityMaterial,
    ClientIdentityName, OutboundDispatchRequest,
};
use futures_util::future::{BoxFuture, FutureExt as _, Shared};
#[cfg(unix)]
use libc::O_NONBLOCK;
use log::Level;
use reqwest::{Client, Identity, Url};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::pem::{PemObject as _, from_buf};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::ParsedCertificate;
use rustls::sign::CertifiedKey;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read as _};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::task::spawn_blocking;

const MAX_PEM_BYTES: usize = 64 * 1024;

/// One load of a binding, shared by every request that needs it.
type Load = Shared<BoxFuture<'static, Result<Arc<Binding>, LoadFailure>>>;

struct Binding {
    client: Client,
    hosts: String,
    /// Serves requests that require a public destination.
    public: Client,
}

/// Whether the next request may load the binding again.
#[derive(Clone, Eq, PartialEq)]
enum LoadFailure {
    /// Absent or invalid files. Kept until restart, like a loaded binding.
    Retained(ClientIdentityError),
    /// The host could not open or read a file, or set up TLS.
    Transient {
        cause: String,
        reason: ClientIdentityError,
    },
}

impl LoadFailure {
    fn into_reason(self) -> ClientIdentityError {
        match self {
            Self::Retained(reason) | Self::Transient { reason, .. } => reason,
        }
    }
}

impl fmt::Display for LoadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Retained(reason) => write!(f, "{reason}"),
            Self::Transient { cause, .. } => f.write_str(cause),
        }
    }
}

impl From<ClientIdentityError> for LoadFailure {
    fn from(error: ClientIdentityError) -> Self {
        Self::Retained(error)
    }
}

#[derive(Clone)]
pub(super) struct Bindings {
    loads: Arc<Mutex<BTreeMap<ClientIdentityName, Load>>>,
    root: PathBuf,
    #[cfg(test)]
    test_ca: Option<reqwest::Certificate>,
}

impl Bindings {
    /// The load that serves `name`, started again if the last one failed on the host.
    fn current(&self, name: &ClientIdentityName) -> Load {
        let mut loads = self.loads.lock().unwrap_or_else(PoisonError::into_inner);
        let previous = match loads
            .get(name)
            .map(|started| (started, started.clone().now_or_never()))
        {
            Some((_, Some(Err(failure @ LoadFailure::Transient { .. })))) => Some(failure),
            Some((started, _)) => return started.clone(),
            None => None,
        };
        let config = self.clone();
        let id = name.clone();
        // The task is not tied to the request. One that reaches its deadline leaves the
        // result for the next, which might otherwise never load the binding in time.
        let task = spawn_blocking(move || {
            let outcome = load(&config, &id).map(Arc::new);
            if let Err(failure) = &outcome {
                report(&id, failure, previous.as_ref());
            }
            outcome
        });
        let started = async move {
            task.await.unwrap_or_else(|_error| {
                Err(LoadFailure::Transient {
                    cause: "load stopped".to_owned(),
                    reason: invalid(ClientIdentityMaterial::Store),
                })
            })
        }
        .boxed()
        .shared();
        loads.insert(name.clone(), started.clone());
        started
    }

    async fn get(&self, name: &ClientIdentityName) -> Result<Arc<Binding>, ClientIdentityError> {
        self.current(name).await.map_err(LoadFailure::into_reason)
    }

    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            loads: Arc::default(),
            root,
            #[cfg(test)]
            test_ca: None,
        }
    }
}

fn build_client(
    transport: reqwest::ClientBuilder,
    #[cfg(test)] ca: Option<reqwest::Certificate>,
) -> Result<Client, reqwest::Error> {
    #[cfg(test)]
    if let Some(root_ca) = ca {
        return transport.tls_certs_only([root_ca]).build();
    }
    transport.build()
}

fn invalid(which: ClientIdentityMaterial) -> ClientIdentityError {
    ClientIdentityError::MaterialInvalid { which }
}

fn load(config: &Bindings, name: &ClientIdentityName) -> Result<Binding, LoadFailure> {
    let root = &config.root;
    let hosts = read(
        root,
        name,
        "hosts",
        ClientIdentityMaterial::Hosts,
        ClientIdentityHosts::MAX_BYTES,
    )?;
    let certificate = read(
        root,
        name,
        "certificate",
        ClientIdentityMaterial::Certificate,
        MAX_PEM_BYTES,
    )?;
    let chain = ClientCertificateChain::parse(&certificate)?;
    let mut certificates = Vec::new();
    for der in CertificateDer::pem_slice_iter(chain.pem().as_bytes()) {
        let cert = der.map_err(|_error| invalid(ClientIdentityMaterial::Certificate))?;
        ParsedCertificate::try_from(&cert)
            .map_err(|_error| invalid(ClientIdentityMaterial::Certificate))?;
        certificates.push(cert);
    }
    let mut key = read(
        root,
        name,
        "private-key",
        ClientIdentityMaterial::Key,
        MAX_PEM_BYTES,
    )?;
    // reqwest takes the last key and all certificates. Reject ambiguous bundles.
    let mut input = key.as_bytes();
    let private_key = from_buf(&mut input)
        .ok()
        .flatten()
        .and_then(|(kind, der)| PrivateKeyDer::from_pem(kind, der))
        .filter(|_| matches!(from_buf(&mut input), Ok(None)))
        .ok_or_else(|| invalid(ClientIdentityMaterial::Key))?;
    // Reject a bad key here. A later failure is the host's, such as unreadable system roots.
    CertifiedKey::from_der(certificates, private_key, &default_provider())
        .map_err(|_error| invalid(ClientIdentityMaterial::Key))?;
    key.push('\n');
    key.push_str(chain.pem());
    let identity = Identity::from_pem(key.as_bytes())
        .map_err(|_error| invalid(ClientIdentityMaterial::Key))?;
    let build = |transport: reqwest::ClientBuilder| {
        build_client(
            // Another dependency can enable reqwest's native-tls default. PEM identities
            // require rustls.
            transport.tls_backend_rustls().identity(identity.clone()),
            #[cfg(test)]
            config.test_ca.clone(),
        )
        .map_err(|error| LoadFailure::Transient {
            cause: format!("TLS setup failed: {error:?}"),
            reason: invalid(ClientIdentityMaterial::Store),
        })
    };
    Ok(Binding {
        // An HTTPS proxy must never receive the origin's client certificate.
        client: build(AxumOutboundClient::transport_builder().no_proxy())?,
        hosts,
        public: build(destination::public_builder())?,
    })
}

fn read(
    root: &Path,
    name: &ClientIdentityName,
    suffix: &str,
    which: ClientIdentityMaterial,
    limit: usize,
) -> Result<String, LoadFailure> {
    let path = root.join(format!("{name}.{suffix}"));
    let failed = |action: &str, error: &io::Error, reason| LoadFailure::Transient {
        cause: format!("cannot {action} the {suffix} file: {error}"),
        reason,
    };
    let mut open = OpenOptions::new();
    open.read(true);
    // As with native store bindings, a FIFO must not stall the blocking pool.
    #[cfg(unix)]
    open.custom_flags(O_NONBLOCK);
    let file = open.open(path).map_err(|error| {
        let reason = ClientIdentityError::MaterialMissing { which };
        if error.kind() == ErrorKind::NotFound {
            LoadFailure::Retained(reason)
        } else {
            failed("open", &error, reason)
        }
    })?;
    let metadata = file
        .metadata()
        .map_err(|error| failed("read", &error, invalid(which)))?;
    if !metadata.is_file() {
        return Err(invalid(which).into());
    }
    let mut value = String::new();
    file.take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_string(&mut value)
        .map_err(|error| {
            if error.kind() == ErrorKind::InvalidData {
                LoadFailure::Retained(invalid(which))
            } else {
                failed("read", &error, invalid(which))
            }
        })?;
    if value.len() > limit {
        return Err(invalid(which).into());
    }
    Ok(value)
}

/// Logs why a binding is unusable, never its contents. A transient failure can repeat on every
/// request, so only a new or changed one is a warning.
fn report(name: &ClientIdentityName, failure: &LoadFailure, previous: Option<&LoadFailure>) {
    let level = if previous == Some(failure) {
        Level::Debug
    } else {
        Level::Warn
    };
    log::log!(level, "client identity {name}: {failure}");
}

pub(super) async fn resolve(
    bindings: Option<&Bindings>,
    prepared: &OutboundDispatchRequest,
) -> Result<(Client, Url), EdgeError> {
    let name = prepared
        .client_identity()
        .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing identity metadata")))?
        .name();
    let error = |reason| EdgeError::client_identity(name, reason);
    let registry = bindings.ok_or_else(|| {
        error(ClientIdentityError::MaterialMissing {
            which: ClientIdentityMaterial::Store,
        })
    })?;
    let binding = registry.get(name).await.map_err(error)?;
    // A clone of the same transport can carry a different manifest policy.
    let policy = prepared
        .client_identity_policy()
        .ok_or_else(|| error(ClientIdentityError::Undeclared))?;
    let hosts = ClientIdentityHosts::parse(&binding.hosts, policy).map_err(error)?;
    let request = prepared.request();
    hosts.check(request.uri()).map_err(error)?;
    let invalid_url = || EdgeError::bad_request("invalid outbound URL");
    let url = Url::parse(&request.uri().to_string()).map_err(|_error| invalid_url())?;
    // The URL parser can normalize numeric hosts. Check the exact URL handed to reqwest.
    hosts
        .check(&url.as_str().parse().map_err(|_error| invalid_url())?)
        .map_err(error)?;
    let client = if request.requires_public_destination() {
        &binding.public
    } else {
        &binding.client
    };
    Ok((client.clone(), url))
}

#[cfg(test)]
mod tests;
