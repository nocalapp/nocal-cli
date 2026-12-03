//! Saved logins and the session. Login itself (PKCE and the browser flow)
//! is not ported yet: the TS CLI still owns `nocal login`.

pub mod session;
pub mod store;
