//! Authorization: the cached [`AuthSession`] and the session store.
//!
//! `b2_authorize_account` itself and the coalesced single-refresh 401 gate live in
//! [`crate::client`], next to the `Client` that owns the session. This module holds the session type
//! and the persistence trait.

mod session;
pub mod store;

pub use session::AuthSession;
pub use store::{FileStore, InMemoryStore, SessionStore, SessionStoreError, StoredSession};

/// Descriptive alias for the file-backed session store.
pub type FileSessionStore = FileStore;
