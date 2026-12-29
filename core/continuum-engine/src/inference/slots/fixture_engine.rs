//! A fixture engine: an HTTP app standing in for the engine, at a root no other fixture has.
//!
//! The process-wide [`directory`](super::directory) outlives every fixture in a test process and keys an
//! endpoint by its root, while the OS hands a closed fixture's port to a later one. A root that was only the
//! bound address let a fixture inherit an earlier fixture's endpoint (its pool, of whatever size, its ledger
//! and its readiness), so a test that asserts its engine was never probed failed whenever its port had served
//! before. A fixture's root therefore carries a path of its own and its app is served under that path: a
//! recycled port names a new fixture, and nothing is dropped from the directory to make room for one.
#![cfg(any(test, feature = "test-fixtures"))]

use axum::Router;
use uuid::Uuid;

/// A fixture engine serving one app until it is dropped.
pub struct FixtureEngine {
    /// What the code under test is given as the engine's root: the bound address and this fixture's own path.
    pub root: String,
    /// The port it bound, for a fixture that names the engine's process by it.
    pub port: u16,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl FixtureEngine {
    /// Serve `app` on a port the OS picks.
    pub async fn serve(app: Router) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let Place { path, root } = Place::at(address);
        let app = Router::new().nest(&path, app);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self { root, port: address.port(), server })
    }
}

impl Drop for FixtureEngine {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// One fixture's place at an address: a path no other fixture has, and the root that carries it.
struct Place {
    path: String,
    root: String,
}

impl Place {
    fn at(address: std::net::SocketAddr) -> Self {
        let path = format!("/{}", Uuid::now_v7());
        Self { root: format!("http://{address}{path}"), path }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::slots::{Probed, SlotDirectory};
    use std::sync::Arc;

    // what this catches (CI 2026-12-24 job 159177864588, "two lanes reserve no scratch slot"; CI 2026-12-25 job
    // 159972209482, "adopted and never probed"): a fixture at a port the OS had handed an earlier fixture was
    // served that fixture's endpoint, because the directory keeps the first pool per root. Two fixtures at one
    // address are two roots: the later one starts unprobed and gets the pool it asks for.
    #[test]
    fn a_recycled_address_names_a_new_fixture() {
        let dir = SlotDirectory { endpoints: dashmap::DashMap::new() };
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], 49152));
        let (earlier, later) = (Place::at(address), Place::at(address));
        let left = dir.ensure_pool(&earlier.root, 4);
        assert!(left.scratch_slot().is_some(), "the earlier fixture's pool reserves a scratch slot");
        assert!(matches!(dir.get(&later.root), Probed::NotAsked), "the later fixture starts unprobed");
        let own = dir.ensure_pool(&later.root, 2);
        assert_eq!((own.n_slots(), own.scratch_slot()), (2, None), "and gets the pool it asks for");
        assert!(Arc::ptr_eq(&left, &dir.ensure_pool(&earlier.root, 2)), "first writer wins per root, as before");
        assert!(later.root.ends_with(&later.path), "the root carries the path its app is served under");
    }
}
