//! Integração com o Nightbot Song Request: o app vira o player nativo dos
//! pedidos do chat (sem o player do Nightbot aberto no navegador).
//!
//! - [`api`]: cliente HTTP da API v1 + OAuth (troca/renovação/revogação).
//! - [`token`]: `nightbot.dat` (DPAPI + ACL só do usuário).
//! - [`oauth`]: autorização no navegador padrão + listener loopback efêmero em 127.0.0.1.
//! - [`provider`]: trait [`provider::SongRequestProvider`] (o que é específico do
//!   serviço) e a implementação do Nightbot.
//! - [`sync`]: tarefa tokio genérica do modo de pedidos (polling, prioridade na
//!   fila, pool comunitário, limite de duração, conclusão).
//!
//! O usuário cria um app em nightbot.tv/account/applications (Redirect URI
//! [`crate::models::NIGHTBOT_REDIRECT`]) e cola Client ID/Secret em Configurações.

pub mod api;
pub mod oauth;
pub mod provider;
pub mod sync;
pub mod token;

pub use sync::{NbCmd, NbStatus, NightbotHandle};

/// Página para criar o app OAuth (aberta pelo botão das Configurações).
pub const APPS_URL: &str = "https://nightbot.tv/account/applications";

#[cfg(test)]
mod mock_tests;
