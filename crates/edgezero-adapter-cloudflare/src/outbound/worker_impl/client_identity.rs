use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use edgezero_core::{
    ClientIdentityError, ClientIdentityHosts, ClientIdentityMaterial, ClientIdentityName,
    ClientIdentityPolicy, EdgeError, OutboundDispatchRequest,
};
use worker::Env;
use worker::js_sys::{Function, Promise, Reflect};
use worker::send::SendWrapper;
use worker::wasm_bindgen::{JsCast as _, JsValue};
use worker::web_sys::{Request, RequestInit};

pub(super) struct IdentityFetcher {
    binding: JsValue,
    fetch: Function,
    hosts: ClientIdentityHosts,
}

struct CachedBinding {
    name: ClientIdentityName,
    policy: Arc<ClientIdentityPolicy>,
    outcome: Result<Rc<IdentityFetcher>, ClientIdentityError>,
}

/// Shared by client clones for one inbound Worker request.
#[derive(Clone)]
pub(super) struct Bindings {
    env: Env,
    entries: SendWrapper<Rc<RefCell<Vec<CachedBinding>>>>,
}

impl Bindings {
    pub(super) fn new(env: Env) -> Self {
        Self {
            env,
            entries: SendWrapper::default(),
        }
    }

    fn lookup(
        &self,
        name: &ClientIdentityName,
        policy: &Arc<ClientIdentityPolicy>,
    ) -> Result<Rc<IdentityFetcher>, ClientIdentityError> {
        if let Some(entry) = self
            .entries
            .borrow()
            .iter()
            .find(|entry| &entry.name == name && &entry.policy == policy)
        {
            return entry.outcome.clone();
        }
        let outcome = IdentityFetcher::load(&self.env, name, policy).map(Rc::new);
        self.entries.borrow_mut().push(CachedBinding {
            name: name.clone(),
            policy: Arc::clone(policy),
            outcome: outcome.clone(),
        });
        outcome
    }
}

pub(super) fn resolve(
    bindings: Option<&Bindings>,
    request: &OutboundDispatchRequest,
) -> Result<Option<Rc<IdentityFetcher>>, EdgeError> {
    let Some(metadata) = request.client_identity() else {
        return Ok(None);
    };
    let name = metadata.name();
    let error = |reason| EdgeError::client_identity(name, reason);
    let policy = request
        .client_identity_policy()
        .ok_or_else(|| error(ClientIdentityError::Undeclared))?;
    // Only a client built with `with_env` holds the Worker bindings, for
    // example one constructed in `configure`. That is application wiring, not
    // missing operator material.
    let configured = bindings.ok_or_else(|| {
        error(ClientIdentityError::Unsupported {
            adapter: "cloudflare",
        })
    })?;
    let binding = configured.lookup(name, policy).map_err(error)?;
    binding
        .hosts
        .check(request.request().uri())
        .map_err(error)?;
    Ok(Some(binding))
}

impl IdentityFetcher {
    fn load(
        env: &Env,
        name: &ClientIdentityName,
        policy: &ClientIdentityPolicy,
    ) -> Result<Self, ClientIdentityError> {
        let suffix = name.as_str().to_ascii_uppercase().replace('-', "_");
        let read = |key: String, which| {
            let value = Reflect::get(env.as_ref(), &JsValue::from_str(&key))
                .map_err(|_invalid_binding| ClientIdentityError::MaterialInvalid { which })?;
            if value.is_undefined() || value.is_null() {
                Err(ClientIdentityError::MaterialMissing { which })
            } else {
                Ok(value)
            }
        };
        let hosts_text = read(
            format!("EDGEZERO_MTLS_HOSTS_{suffix}"),
            ClientIdentityMaterial::Hosts,
        )?
        .as_string()
        .ok_or(ClientIdentityError::MaterialInvalid {
            which: ClientIdentityMaterial::Hosts,
        })?;
        let hosts = ClientIdentityHosts::parse(&hosts_text, policy)?;
        let binding = read(
            format!("EDGEZERO_MTLS_CERT_{suffix}"),
            ClientIdentityMaterial::Certificate,
        )?;
        let fetch = Reflect::get(&binding, &JsValue::from_str("fetch"))
            .and_then(JsValue::dyn_into::<Function>)
            .map_err(|_invalid_binding| ClientIdentityError::MaterialInvalid {
                which: ClientIdentityMaterial::Certificate,
            })?;
        Ok(Self {
            binding,
            fetch,
            hosts,
        })
    }

    pub(super) fn fetch(
        &self,
        request: &Request,
        init: &RequestInit,
    ) -> Result<Promise, EdgeError> {
        self.fetch
            .call2(&self.binding, request, init)
            .and_then(JsValue::dyn_into::<Promise>)
            .map_err(|error| super::map_fetch_failure(&error))
    }
}
