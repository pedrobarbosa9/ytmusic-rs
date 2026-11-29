//! Autenticação: login efêmero via WebView, importação de cookies e
//! persistência criptografada da sessão.

pub mod import;
pub mod secure_store;
pub mod session;
pub mod webview;

pub use session::Session;
