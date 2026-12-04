use crate::{config::Config, state::SharedState};
use parking_lot::Mutex;
use std::{collections::HashMap, sync::Arc};

/// Cloneable application state passed to all Axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub state: SharedState,
    pub jwt_secret: String,
    /// One-time sign-in nonces: nonce -> (username, expires unix secs).
    pub login_nonces: Arc<Mutex<HashMap<String, (String, u64)>>>,
}

impl AppState {
    pub fn new(cfg: Config, state: SharedState) -> Self {
        let jwt_secret = cfg.jwt_secret.clone();
        AppState { cfg: Arc::new(cfg), state, jwt_secret, login_nonces: Default::default() }
    }
}
