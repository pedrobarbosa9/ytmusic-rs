//! Provedor de pedidos de música ([`SongRequestProvider`]): a parte que fala
//! com o serviço (Nightbot hoje; StreamElements e afins no futuro). A lógica
//! genérica — prioridade na fila do app, pool comunitário, playlist reserva,
//! limite de duração, conclusão ao trocar de faixa — fica em [`super::sync`] e
//! só conhece este trait.
//!
//! Contrato: cada método faz no máximo uma operação no serviço (com uma nova
//! tentativa interna depois de renovar a credencial, se o serviço exigir);
//! `Err(NbError::Unauthorized)` = sem conta ou credencial recusada de vez
//! ([`SongRequestProvider::broken`] diz qual); `RateLimited` = não chamar nada
//! até passar o prazo; `Network`/5xx = refazer depois.

use std::future::Future;

use zeroize::Zeroizing;

use super::api::{CustomCommand, NbError, NightbotApi, QueueItem, QueueState};
use super::token::NightbotAuth;

/// v1.8.0: o que [`SongRequestProvider::finish`] fez no serviço.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finish {
    /// Era a música atual: `skip`. `head` = o 1º da fila na leitura que decidiu o
    /// `skip` (o serviço o faz de música atual, como o "Next Song" do painel).
    Skipped { head: Option<String> },
    /// Estava na fila: `DELETE`.
    Deleted,
    /// Já tinha saído (painel, moderador): nada feito.
    Gone,
}

pub trait SongRequestProvider: Send + 'static {
    /// Credencial entregue ao conectar (Nightbot: tokens OAuth).
    type Auth: Send + 'static;

    /// Nome para logs e mensagens ("Nightbot").
    fn name(&self) -> &'static str;
    /// Conta conectada (nome de exibição).
    fn user(&self) -> Option<String>;
    /// Credencial recusada e não renovável: espera reconectar.
    fn broken(&self) -> bool;
    /// Pode consultar o serviço.
    fn ready(&self) -> bool {
        self.user().is_some() && !self.broken()
    }
    /// Nova conta/credencial. Devolve o nome de exibição.
    fn connect(&mut self, auth: Self::Auth) -> String;
    /// Desconecta (revoga no serviço, melhor esforço).
    fn disconnect(&mut self) -> impl Future<Output = ()> + Send;
    /// Fila atual (`current` + `queue`, na ordem do serviço).
    fn queue(&mut self) -> impl Future<Output = Result<QueueState, NbError>> + Send;
    /// Pedido tocado/pulado/removido no app: tira do serviço (pula se é o atual,
    /// remove se ainda está na fila, nada se já saiu) e diz o que fez.
    fn finish(&mut self, id: &str) -> impl Future<Output = Result<Finish, NbError>> + Send;
    /// Leva o pedido para o topo da fila do serviço.
    fn promote(&mut self, id: &str) -> impl Future<Output = Result<(), NbError>> + Send;
    /// Pedido da fila começou a tocar no app e a música atual do serviço é uma que
    /// o app não vai tocar (AutoDJ ou pedido já concluído aqui): faz dele a atual
    /// (Nightbot: `promote` se ainda não é o 1º da fila, depois `skip` — o mesmo
    /// "Next Song" do painel). Sem música atual o Nightbot recusa o `skip` (400 "no
    /// song currently playing", medido em 02/12/2026): quem chama não usa isto nesse
    /// caso ([`super::sync::Claim::Idle`]) e confere o resultado com
    /// [`SongRequestProvider::queue`].
    fn make_current(&mut self, id: &str, promote: bool) -> impl Future<Output = Result<(), NbError>> + Send;
    /// Alguns itens aleatórios da playlist reserva do serviço.
    fn reserve_random(&mut self) -> impl Future<Output = Result<Vec<QueueItem>, NbError>> + Send;
    /// v1.7 ("Testar conexão"): confere a credencial atual no serviço e devolve o
    /// nome do canal; escopo faltando = `Err(NbError::Status(403, …))`.
    fn verify(&mut self) -> impl Future<Output = Result<String, NbError>> + Send;

    // ---- v2.0: música atual no chat (opcional para outros serviços) ----------

    /// Escopos concedidos à credencial (lidos uma vez por conexão; lista vazia = o
    /// serviço não informa).
    fn granted(&mut self) -> impl Future<Output = Result<Vec<String>, NbError>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Comandos personalizados do canal.
    fn commands(&mut self) -> impl Future<Output = Result<Vec<CustomCommand>, NbError>> + Send {
        async { Err(NbError::Status(501, "comandos não suportados por este serviço".into())) }
    }
    /// Cria um comando e devolve o id.
    fn create_command(&mut self, _name: &str, _message: &str) -> impl Future<Output = Result<String, NbError>> + Send {
        async { Err(NbError::Status(501, "comandos não suportados por este serviço".into())) }
    }
    /// Troca só a mensagem do comando `id`.
    fn update_command(&mut self, _id: &str, _message: &str) -> impl Future<Output = Result<(), NbError>> + Send {
        async { Err(NbError::Status(501, "comandos não suportados por este serviço".into())) }
    }
    /// Mensagem no chat como o bot.
    fn send_chat(&mut self, _message: &str) -> impl Future<Output = Result<(), NbError>> + Send {
        async { Err(NbError::Status(501, "envio ao chat não suportado por este serviço".into())) }
    }
}

pub type TokenSaver = Box<dyn Fn(&NightbotAuth) + Send + Sync>;

/// Nightbot (API v1 + OAuth com refresh de uso único).
pub struct NightbotProvider {
    api: NightbotApi,
    auth: Option<NightbotAuth>,
    save: TokenSaver,
    broken: bool,
    /// v2.0: escopos concedidos (`GET /1/me`), lidos uma vez por conexão.
    scopes: Option<Vec<String>>,
}

impl NightbotProvider {
    pub fn new(api: NightbotApi, save: TokenSaver, auth: Option<NightbotAuth>) -> Self {
        Self { api, auth, save, broken: false, scopes: None }
    }

    /// Token válido (renova perto de expirar). A cópia é zerada ao sair de escopo.
    async fn token(&mut self) -> Result<Zeroizing<String>, NbError> {
        if self.broken {
            return Err(NbError::Unauthorized);
        }
        let needs = self.auth.as_ref().map(|a| a.needs_refresh() && !a.refresh_token.is_empty()).ok_or(NbError::Unauthorized)?;
        if needs {
            self.refresh().await?;
        }
        self.auth.as_ref().map(|a| Zeroizing::new(a.access_token.clone())).ok_or(NbError::Unauthorized)
    }

    /// Renova (o refresh antigo deixa de valer). 4xx = sessão perdida (`broken`).
    async fn refresh(&mut self) -> Result<(), NbError> {
        let Some(auth) = self.auth.as_mut() else { return Err(NbError::Unauthorized) };
        let refresh = Zeroizing::new(auth.refresh_token.clone());
        match self.api.refresh(&auth.creds(), &refresh).await {
            Ok(t) => {
                auth.apply(&t);
                (self.save)(auth);
                tracing::info!("token do Nightbot renovado");
                Ok(())
            }
            Err(e) => {
                tracing::warn!("renovar token do Nightbot: {e}");
                if matches!(e, NbError::Unauthorized | NbError::Status(400..=499, _)) {
                    self.broken = true;
                    return Err(NbError::Unauthorized);
                }
                Err(e)
            }
        }
    }

    /// Chamada com token; 401 = renova uma vez e refaz.
    async fn with_token<T, F, Fut>(&mut self, call: F) -> Result<T, NbError>
    where
        F: Fn(NightbotApi, Zeroizing<String>) -> Fut,
        Fut: Future<Output = Result<T, NbError>>,
    {
        let token = self.token().await?;
        match call(self.api.clone(), token).await {
            Err(NbError::Unauthorized) => {
                self.refresh().await?;
                let token = self.token().await?;
                let r = call(self.api.clone(), token).await;
                if matches!(r, Err(NbError::Unauthorized)) {
                    self.broken = true;
                }
                r
            }
            r => r,
        }
    }
}

#[cfg(test)]
impl NightbotProvider {
    /// Teste ao vivo da v1.6.0: pede uma música com o token (renovado e salvo se preciso).
    pub(crate) async fn add_for_test(&mut self, q: &str) -> Result<QueueItem, NbError> {
        let q = q.to_owned();
        self.with_token(|api, t| {
            let q = q.clone();
            async move { api.add_for_test(&t, &q).await }
        })
        .await
    }

    /// Diagnóstico ao vivo da v1.8.0: `POST /queue/play`.
    pub(crate) async fn play_for_test(&mut self) -> Result<(), NbError> {
        self.with_token(|api, t| async move { api.play_for_test(&t).await }).await
    }

    /// Diagnóstico ao vivo da v1.8.0: `DELETE /queue/:id` direto (mesmo na atual).
    pub(crate) async fn delete_for_test(&mut self, id: &str) -> Result<(), NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move { api.delete_item(&t, &id).await }
        })
        .await
    }

    /// Teste ao vivo da v2.0: (nome, mensagem) do comando no servidor.
    pub(crate) async fn command_for_test(&mut self, id: &str) -> Result<(String, String), NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move { api.command_for_test(&t, &id).await }
        })
        .await
    }

    /// Limpeza do teste ao vivo da v2.0: apaga o comando de teste.
    pub(crate) async fn delete_command_for_test(&mut self, id: &str) -> Result<(), NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move { api.delete_command_for_test(&t, &id).await }
        })
        .await
    }
}

impl SongRequestProvider for NightbotProvider {
    type Auth = NightbotAuth;

    fn name(&self) -> &'static str {
        "Nightbot"
    }

    fn user(&self) -> Option<String> {
        self.auth.as_ref().map(|a| a.user.clone())
    }

    fn broken(&self) -> bool {
        self.broken
    }

    fn connect(&mut self, auth: NightbotAuth) -> String {
        let user = auth.user.clone();
        self.auth = Some(auth);
        self.broken = false;
        self.scopes = None;
        user
    }

    async fn disconnect(&mut self) {
        if let Some(a) = self.auth.take() {
            self.api.revoke(&a.access_token).await;
        }
        self.broken = false;
        self.scopes = None;
    }

    async fn queue(&mut self) -> Result<QueueState, NbError> {
        self.with_token(|api, t| async move { api.queue(&t).await }).await
    }

    async fn finish(&mut self, id: &str) -> Result<Finish, NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move {
                match api.queue(&t).await? {
                    st if st.current.as_ref().is_some_and(|c| c.id == id) => {
                        api.skip(&t).await?;
                        Ok(Finish::Skipped { head: st.queue.first().map(|q| q.id.clone()) })
                    }
                    st if st.queue.iter().any(|q| q.id == id) => api.delete_item(&t, &id).await.map(|()| Finish::Deleted),
                    _ => Ok(Finish::Gone), // já saiu (pulado no painel do Nightbot / por um moderador)
                }
            }
        })
        .await
    }

    async fn promote(&mut self, id: &str) -> Result<(), NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move { api.promote(&t, &id).await }
        })
        .await
    }

    async fn make_current(&mut self, id: &str, promote: bool) -> Result<(), NbError> {
        let id = id.to_owned();
        self.with_token(|api, t| {
            let id = id.clone();
            async move {
                if promote {
                    api.promote(&t, &id).await?;
                }
                api.skip(&t).await
            }
        })
        .await
    }

    async fn reserve_random(&mut self) -> Result<Vec<QueueItem>, NbError> {
        self.with_token(|api, t| async move { api.playlist_random(&t).await }).await
    }

    async fn verify(&mut self) -> Result<String, NbError> {
        let (name, scopes) = self.with_token(|api, t| async move { api.me_info(&t).await }).await?;
        self.scopes = Some(scopes.clone());
        let missing = missing_scopes(&scopes);
        if !missing.is_empty() {
            return Err(NbError::Status(403, format!("token sem o escopo {} (reconecte para autorizar de novo)", missing.join(", "))));
        }
        Ok(name)
    }

    async fn granted(&mut self) -> Result<Vec<String>, NbError> {
        if let Some(s) = &self.scopes {
            return Ok(s.clone());
        }
        let (_, scopes) = self.with_token(|api, t| async move { api.me_info(&t).await }).await?;
        self.scopes = Some(scopes.clone());
        Ok(scopes)
    }

    async fn commands(&mut self) -> Result<Vec<CustomCommand>, NbError> {
        self.with_token(|api, t| async move { api.commands(&t).await }).await
    }

    async fn create_command(&mut self, name: &str, message: &str) -> Result<String, NbError> {
        let (name, message) = (name.to_owned(), message.to_owned());
        self.with_token(|api, t| {
            let (name, message) = (name.clone(), message.clone());
            async move { api.create_command(&t, &name, &message).await }
        })
        .await
    }

    async fn update_command(&mut self, id: &str, message: &str) -> Result<(), NbError> {
        let (id, message) = (id.to_owned(), message.to_owned());
        self.with_token(|api, t| {
            let (id, message) = (id.clone(), message.clone());
            async move { api.update_command(&t, &id, &message).await }
        })
        .await
    }

    async fn send_chat(&mut self, message: &str) -> Result<(), NbError> {
        let message = message.to_owned();
        self.with_token(|api, t| {
            let message = message.clone();
            async move { api.channel_send(&t, &message).await }
        })
        .await
    }
}

/// Escopos de [`super::api::SCOPES`] que faltam (lista vazia na resposta = não
/// informada: não reclama).
pub fn missing_scopes(granted: &[String]) -> Vec<&'static str> {
    if granted.is_empty() {
        return Vec::new();
    }
    super::api::SCOPES.split(' ').filter(|s| !granted.iter().any(|g| g == s)).collect()
}
