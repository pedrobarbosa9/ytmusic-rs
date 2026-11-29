//! Cliente InnerTube simulando o cliente web do YouTube Music (`WEB_REMIX`).

pub mod auth_header;
pub mod client;
pub mod context;
pub mod nav;
pub mod parser;

pub use client::InnerTube;
