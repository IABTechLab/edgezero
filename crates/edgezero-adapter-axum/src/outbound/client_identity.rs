use super::{AxumOutboundClient, destination};
use edgezero_core::EdgeError;
use edgezero_core::outbound::{
    ClientCertificateChain, ClientIdentityError, ClientIdentityHosts, ClientIdentityMaterial,
    ClientIdentityName, OutboundDispatchRequest,
};
#[cfg(unix)]
use libc::O_NONBLOCK;
use reqwest::{Client, Identity, Url};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::pem::{PemObject as _, from_buf};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::ParsedCertificate;
use rustls::sign::CertifiedKey;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tokio::sync::OnceCell;
use tokio::task::spawn_blocking;

const MAX_PEM_BYTES: usize = 64 * 1024;

type Entry = Arc<OnceCell<Result<Arc<Binding>, ClientIdentityError>>>;

struct Binding {
    client: Client,
    hosts: String,
    identity: Identity,
    public: OnceLock<Client>,
}

/// Whether the next request may load the binding again.
enum LoadFailure {
    /// Absent or invalid files. Kept until restart, like a loaded binding.
    Retained(ClientIdentityError),
    /// The host could not open or read a file, or set up TLS.
    Transient(ClientIdentityError),
}

impl From<ClientIdentityError> for LoadFailure {
    fn from(error: ClientIdentityError) -> Self {
        Self::Retained(error)
    }
}

#[derive(Clone)]
pub(super) struct Bindings {
    entries: Arc<Mutex<BTreeMap<ClientIdentityName, Entry>>>,
    root: PathBuf,
    #[cfg(test)]
    test_ca: Option<reqwest::Certificate>,
}

impl Bindings {
    async fn get(&self, name: &ClientIdentityName) -> Result<Arc<Binding>, ClientIdentityError> {
        let entry = Arc::clone(
            self.entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(name.clone())
                .or_default(),
        );
        entry
            .get_or_try_init(|| async {
                let config = self.clone();
                let id = name.clone();
                match spawn_blocking(move || load(&config, &id)).await {
                    Ok(Ok(binding)) => Ok(Ok(Arc::new(binding))),
                    Ok(Err(LoadFailure::Retained(error))) => Ok(Err(error)),
                    Ok(Err(LoadFailure::Transient(error))) => Err(error),
                    Err(_) => Err(invalid(ClientIdentityMaterial::Store)),
                }
            })
            .await?
            .clone()
    }

    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            entries: Arc::default(),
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
    // An HTTPS proxy must never receive the origin's client certificate.
    // Another dependency can enable reqwest's native-tls default. PEM identities require rustls.
    let transport = AxumOutboundClient::transport_builder()
        .tls_backend_rustls()
        .no_proxy()
        .identity(identity.clone());
    let client = build_client(
        transport,
        #[cfg(test)]
        config.test_ca.clone(),
    )
    .map_err(|_error| LoadFailure::Transient(invalid(ClientIdentityMaterial::Store)))?;
    Ok(Binding {
        client,
        hosts,
        identity,
        public: OnceLock::new(),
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
            LoadFailure::Transient(reason)
        }
    })?;
    let metadata = file
        .metadata()
        .map_err(|_error| LoadFailure::Transient(invalid(which)))?;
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
                LoadFailure::Transient(invalid(which))
            }
        })?;
    if value.len() > limit {
        return Err(invalid(which).into());
    }
    Ok(value)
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
        if let Some(client) = binding.public.get() {
            client
        } else {
            let client = destination::public_builder()
                .tls_backend_rustls()
                .identity(binding.identity.clone())
                .build()
                .map_err(|_error| error(invalid(ClientIdentityMaterial::Store)))?;
            binding.public.get_or_init(|| client)
        }
    } else {
        &binding.client
    };
    Ok((client.clone(), url))
}

#[cfg(test)]
mod tests;
