use super::{AxumOutboundClient, destination};
use edgezero_core::EdgeError;
use edgezero_core::outbound::{
    ClientCertificateChain, ClientIdentityError, ClientIdentityHosts, ClientIdentityMaterial,
    ClientIdentityName, OutboundDispatchRequest,
};
#[cfg(unix)]
use libc::O_NONBLOCK;
use reqwest::{Client, Identity, Url};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::{PemObject as _, SectionKind, from_buf};
use rustls::server::ParsedCertificate;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Read as _;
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
    public: OnceLock<Result<Client, ClientIdentityError>>,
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
            .get_or_init(|| async {
                let config = self.clone();
                let id = name.clone();
                spawn_blocking(move || load(&config, &id).map(Arc::new))
                    .await
                    .unwrap_or_else(|_error| Err(invalid(ClientIdentityMaterial::Store)))
            })
            .await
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

fn load(config: &Bindings, name: &ClientIdentityName) -> Result<Binding, ClientIdentityError> {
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
    for der in CertificateDer::pem_slice_iter(chain.pem().as_bytes()) {
        let cert = der.map_err(|_error| invalid(ClientIdentityMaterial::Certificate))?;
        ParsedCertificate::try_from(&cert)
            .map_err(|_error| invalid(ClientIdentityMaterial::Certificate))?;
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
    if !matches!(
        from_buf(&mut input),
        Ok(Some((
            SectionKind::PrivateKey | SectionKind::RsaPrivateKey | SectionKind::EcPrivateKey,
            _
        )))
    ) || !matches!(from_buf(&mut input), Ok(None))
    {
        return Err(invalid(ClientIdentityMaterial::Key));
    }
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
    .map_err(|_error| invalid(ClientIdentityMaterial::Key))?;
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
) -> Result<String, ClientIdentityError> {
    let path = root.join(format!("{name}.{suffix}"));
    let mut open = OpenOptions::new();
    open.read(true);
    // As with native store bindings, a FIFO must not stall the blocking pool.
    #[cfg(unix)]
    open.custom_flags(O_NONBLOCK);
    let file = open
        .open(path)
        .map_err(|_error| ClientIdentityError::MaterialMissing { which })?;
    if !file.metadata().map_err(|_error| invalid(which))?.is_file() {
        return Err(invalid(which));
    }
    let mut value = String::new();
    file.take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_string(&mut value)
        .map_err(|_error| invalid(which))?;
    if value.len() > limit {
        return Err(invalid(which));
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
        binding
            .public
            .get_or_init(|| {
                destination::public_builder()
                    .tls_backend_rustls()
                    .identity(binding.identity.clone())
                    .build()
                    .map_err(|_error| invalid(ClientIdentityMaterial::Key))
            })
            .as_ref()
            .map_err(|reason| error(reason.clone()))?
    } else {
        &binding.client
    };
    Ok((client.clone(), url))
}

#[cfg(test)]
mod tests;
