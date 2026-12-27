use std::net::SocketAddr;

use edgezero_core::http::Request;

/// Axum-specific context data attached to each request.
#[derive(Clone, Debug)]
pub struct AxumRequestContext {
    pub remote_addr: Option<SocketAddr>,
}

impl AxumRequestContext {
    #[inline]
    pub fn get(request: &Request) -> Option<&AxumRequestContext> {
        request.extensions().get::<AxumRequestContext>()
    }

    #[inline]
    pub fn insert(request: &mut Request, context: AxumRequestContext) {
        request.extensions_mut().insert(context);
    }
}
