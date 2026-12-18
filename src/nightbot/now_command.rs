//! v2.0 — **música atual no chat sem depender do player do Nightbot aberto**. A
//! v1.8.0 mediu no servidor real que, com o player fechado, a API v1 não define o
//! `_currentSong` (`skip` sem atual = 400). Dois caminhos documentados em
//! api-docs.nightbot.tv resolvem sem rota privada, cada um opcional e com o próprio
//! escopo OAuth (pedido só quando o usuário liga o recurso e reconecta):
//!
//! - **Comando personalizado** (`PUT /1/commands/:id`, escopo `commands`): o app
//!   reescreve o `message` de um comando do próprio canal (ex.: `!musica`) a cada
//!   troca de faixa; quem digita o comando vê a música que toca **aqui**. O app só
//!   mexe no comando que ele criou (ou que o usuário mandou usar): um comando com o
//!   mesmo nome que já existia não é tocado.
//! - **Anúncio no chat** (`POST /1/channel/send`, escopo `channel_send`, 1 pedido a
//!   cada 5 s, até 400 caracteres): uma linha por música que toca por pelo menos
//!   [`ANNOUNCE_SETTLE`], com intervalo mínimo configurável (trocas rápidas = só a
//!   última).
//!
//! Segurança do texto (títulos do YouTube são controlados por terceiros): o
//! Nightbot interpreta **variáveis `$(…)`** na mensagem de comandos (`$(urlfetch …)`
//! buscaria uma URL!) — em tudo que vem da faixa, `$(` é neutralizado; a mensagem
//! não começa com `/`, `.` ou `!` (comandos de chat/moderação); controles e quebras
//! saem; corte em 400. O modelo do usuário também não aceita `$(`.
//!
//! A lógica de quando mandar fica na `SyncTask` (a única tarefa que chama a API,
//! por causa do refresh token de uso único); aqui só o texto e as regras puras.

use std::time::{Duration, Instant};

use crate::models::{Settings, Track};

pub use super::api::{CHANNEL_SEND_SCOPE, COMMANDS_SCOPE};

/// Limite documentado do `message` (comando e `channel/send`).
pub const MAX_MESSAGE: usize = 400;
/// Limite documentado do `channel/send`: 1 pedido a cada 5 s.
pub const SEND_GAP: Duration = Duration::from_secs(5);
/// Atualizar o comando no máximo a cada 3 s (pulos rápidos não viram rajada).
pub const UPDATE_GAP: Duration = Duration::from_secs(3);
/// Anúncio só depois de a música tocar isto (quem pula rápido não enche o chat).
#[cfg(not(test))]
pub const ANNOUNCE_SETTLE: Duration = Duration::from_secs(10);
/// Nos testes com o servidor simulado, 300 ms (a regra é a mesma).
#[cfg(test)]
pub const ANNOUNCE_SETTLE: Duration = Duration::from_millis(300);
/// Intervalo mínimo entre anúncios (s): faixa e padrão.
pub const MIN_ANNOUNCE_GAP_SECS: u32 = 10;
pub const MAX_ANNOUNCE_GAP_SECS: u32 = 900;
pub const DEFAULT_ANNOUNCE_GAP_SECS: u32 = 60;
pub const DEFAULT_COMMAND: &str = "!musica";
pub const DEFAULT_TEMPLATE: &str = "Tocando agora: {artista} — {titulo}{pedido} {link}";
pub const DEFAULT_ANNOUNCE: &str = "Tocando agora: {artista} — {titulo}{pedido}";
pub const NOTHING: &str = "Nada tocando no momento.";
/// Marcadores aceitos no modelo.
pub const PLACEHOLDERS: [&str; 5] = ["{titulo}", "{artista}", "{album}", "{pedido}", "{link}"];
/// Tamanho máximo do modelo e do nome do comando.
pub const MAX_TEMPLATE: usize = 300;
pub const MAX_COMMAND_NAME: usize = 31;

/// Texto de terceiros pronto para o Nightbot: sem controles nem quebras, sem a
/// sintaxe de variáveis `$(…)`, espaços únicos.
pub fn neutralize(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    t.replace("$(", "$ (").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Modelo aceito: tem `{titulo}`, só os [`PLACEHOLDERS`], até [`MAX_TEMPLATE`]
/// caracteres, sem `$(` e sem começar com `/`, `.` ou `!`.
pub fn validate_template(t: &str) -> Result<(), String> {
    let t = t.trim();
    if !t.contains("{titulo}") {
        return Err("a mensagem precisa de {titulo}".into());
    }
    if t.chars().count() > MAX_TEMPLATE {
        return Err(format!("mensagem longa demais (máx. {MAX_TEMPLATE} caracteres)"));
    }
    if t.contains("$(") {
        return Err("variáveis $(…) do Nightbot não são permitidas aqui".into());
    }
    if t.starts_with(['/', '.', '!']) {
        return Err("a mensagem não pode começar com / . ou !".into());
    }
    let mut rest = t;
    while let Some(open) = rest.find('{') {
        let after = &rest[open..];
        match after.find('}') {
            Some(close) => {
                let tag = &after[..=close];
                if !PLACEHOLDERS.contains(&tag) {
                    let tag: String = tag.chars().take(24).collect();
                    return Err(format!("marcador desconhecido: {tag} (use {})", PLACEHOLDERS.join(" ")));
                }
                rest = &after[close + 1..];
            }
            None => break,
        }
    }
    Ok(())
}

/// Nome do comando: `!` + 1 a 30 letras, números, `_` ou `-` (sem espaços).
pub fn validate_command_name(n: &str) -> Result<(), &'static str> {
    let Some(body) = n.strip_prefix('!') else { return Err("o nome começa com ! (ex.: !musica)") };
    if body.is_empty() || n.chars().count() > MAX_COMMAND_NAME {
        return Err("nome de 2 a 31 caracteres (ex.: !musica)");
    }
    if !body.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        return Err("só letras, números, _ e - depois do !");
    }
    Ok(())
}

/// Mensagem do comando/anúncio para a faixa atual (`None` = nada tocando). Modelo
/// inválido = o padrão (`fallback`).
pub fn render(template: &str, fallback: &str, track: Option<&Track>) -> String {
    let Some(t) = track else { return NOTHING.to_owned() };
    let template = if validate_template(template).is_ok() { template } else { fallback };
    let by = t.request.as_ref().and_then(|r| r.user.as_deref()).map(neutralize).filter(|u| !u.is_empty());
    let link = if crate::util::validate::is_video_id(&t.video_id) { format!("https://youtu.be/{}", t.video_id) } else { String::new() };
    let msg = template
        .replace("{titulo}", &neutralize(&t.title))
        .replace("{artista}", &neutralize(&t.artist))
        .replace("{album}", &neutralize(t.album.as_deref().unwrap_or_default()))
        .replace("{pedido}", &by.map(|u| format!(" (pedido por @{u})")).unwrap_or_default())
        .replace("{link}", &link);
    let mut msg = neutralize(&msg);
    while msg.starts_with(['/', '.', '!']) {
        msg.remove(0);
    }
    if msg.chars().count() > MAX_MESSAGE {
        msg = msg.chars().take(MAX_MESSAGE - 1).collect::<String>() + "…";
    }
    msg
}

/// Situação de cada recurso, para a tela de Integrações.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NowState {
    #[default]
    Off,
    /// Ligado, esperando a próxima música (ou o intervalo).
    Waiting,
    /// Última mensagem aceita pelo Nightbot e quando.
    Synced { text: String, at: Instant },
    /// Já existe um comando com este nome que não foi criado pelo app: não é tocado.
    Conflict(String),
    /// A conexão não tem o escopo: precisa reconectar autorizando.
    NeedsScope(&'static str),
    Failed(String),
}

/// Estado publicado (`NbStatus::now`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NowStatus {
    pub command: NowState,
    pub announce: NowState,
    /// Id do comando que o app atualiza (a UI grava em `nightbot_now_command_id`).
    pub command_id: Option<String>,
    /// Resultado do "Testar" (só leitura no Nightbot).
    pub test: Option<String>,
}

/// Espera depois de falhas de rede/5xx seguidas ao atualizar o comando.
fn backoff(fails: u32) -> Duration {
    Duration::from_secs(match fails {
        0 | 1 => 5,
        2 => 15,
        3 => 30,
        _ => 60,
    })
}

/// Configuração + estado da música atual dentro da `SyncTask` (regras puras; as
/// chamadas à API ficam lá).
#[derive(Debug, Default)]
pub struct NowSync {
    pub command: bool,
    pub name: String,
    pub template: String,
    /// Comando que o app atualiza (criado por ele ou escolhido pelo usuário).
    pub id: Option<String>,
    pub announce: bool,
    pub announce_template: String,
    pub gap: Duration,
    /// Faixa atual do player (`None` = parado). `seen` = já houve evento nesta sessão
    /// (no início o app não escreve "nada tocando" por conta própria).
    pub track: Option<Track>,
    pub seen: bool,
    /// Texto que o comando deve ter e o último aceito pelo servidor.
    pub desired: Option<String>,
    pub sent: Option<String>,
    pub last_put: Option<Instant>,
    pub retry_at: Option<Instant>,
    pub fails: u32,
    /// Parado até mudar a configuração/reconectar (conflito, escopo, nome inválido).
    pub halted: bool,
    pub announce_at: Option<Instant>,
    /// videoId do último anúncio e quando.
    pub announced: Option<String>,
    pub last_announce: Option<Instant>,
    pub announce_retried: bool,
    pub announce_halted: bool,
}

/// v2.1.2: o que o botão "Testar" deve conferir — as opções que estão **na tela**, que
/// podem ainda não ter sido salvas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NowDraft {
    pub command: bool,
    pub name: String,
    pub announce: bool,
}

impl NowDraft {
    pub fn of(s: &Settings) -> Self {
        Self { command: s.nightbot_now_command, name: s.nightbot_now_name.trim().to_owned(), announce: s.nightbot_announce }
    }
}

impl NowSync {
    /// O rascunho é o que está valendo (já salvo)?
    pub fn is_saved(&self, d: &NowDraft) -> bool {
        self.command == d.command && self.announce == d.announce && self.name.eq_ignore_ascii_case(&d.name)
    }

    pub fn from_settings(s: &Settings) -> Self {
        let mut n = Self { id: Some(s.nightbot_now_command_id.clone()).filter(|i| !i.is_empty()), ..Default::default() };
        n.apply(s);
        n
    }

    /// Nova configuração. Devolve `true` se o nome do comando mudou (o id antigo
    /// pertence a outro comando: esquecido).
    pub fn apply(&mut self, s: &Settings) -> bool {
        let renamed = !self.name.is_empty() && !self.name.eq_ignore_ascii_case(s.nightbot_now_name.trim());
        let before = (self.command, self.name.clone(), self.template.clone(), self.announce, self.announce_template.clone(), self.gap);
        self.command = s.nightbot_now_command;
        self.name = s.nightbot_now_name.trim().to_owned();
        self.template = s.nightbot_now_template.trim().to_owned();
        self.announce = s.nightbot_announce;
        self.announce_template = s.nightbot_announce_template.trim().to_owned();
        self.gap = Duration::from_secs(s.nightbot_announce_gap_secs.clamp(MIN_ANNOUNCE_GAP_SECS, MAX_ANNOUNCE_GAP_SECS) as u64);
        if renamed {
            self.id = None;
            self.sent = None;
        }
        if before != (self.command, self.name.clone(), self.template.clone(), self.announce, self.announce_template.clone(), self.gap) {
            self.halted = false;
            self.announce_halted = false;
            self.fails = 0;
            self.retry_at = None;
        }
        self.refresh();
        renamed
    }

    /// Texto desejado para o comando conforme a faixa atual.
    pub fn refresh(&mut self) {
        self.desired = (self.command && self.seen).then(|| render(&self.template, DEFAULT_TEMPLATE, self.track.as_ref()));
        if !self.announce {
            self.announce_at = None;
        }
    }

    /// Troca de faixa (ou parada). Agenda o anúncio para depois de [`ANNOUNCE_SETTLE`].
    pub fn on_track(&mut self, t: Option<Track>, now: Instant) {
        let changed = self.track.as_ref().map(|x| x.video_id.as_str()) != t.as_ref().map(|x| x.video_id.as_str());
        self.track = t;
        self.seen = true;
        self.refresh();
        if changed {
            self.announce_retried = false;
            self.announce_at = (self.announce && !self.announce_halted && self.track.is_some()).then(|| now + ANNOUNCE_SETTLE);
        }
    }

    /// Quando atualizar o comando (`None` = nada a fazer); `now` = "já".
    ///
    /// 2.0.0: o "já" é o instante de quem pergunta. Antes era um `Instant::now()`
    /// novo, sempre um pouco depois do `now` do `now_tick`: o `at <= now` falhava, o
    /// laço da `SyncTask` girava sem esperar (CPU a 100% numa thread) até dois
    /// relógios coincidirem — a 1ª música levava de 1 a 9 s para chegar ao comando.
    pub fn command_at(&self, now: Instant) -> Option<Instant> {
        if !self.command || self.halted || self.desired.is_none() || self.desired == self.sent {
            return None;
        }
        let after_gap = self.last_put.map(|t| t + UPDATE_GAP);
        Some(match (after_gap, self.retry_at) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => now,
        })
    }

    /// Próximo despertar da tarefa (comando ou anúncio), respeitando um 429.
    pub fn wake(&self, rate_until: Option<Instant>, now: Instant) -> Option<Instant> {
        let at = match (self.command_at(now), self.announce_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }?;
        Some(rate_until.map_or(at, |r| at.max(r)))
    }

    /// Falha de rede/5xx: tenta de novo com espera crescente.
    pub fn retry_later(&mut self, now: Instant) {
        self.fails += 1;
        self.retry_at = Some(now + backoff(self.fails));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{RequestSource, SongRequest};
    use std::time::{Duration, Instant};

    fn track(title: &str, artist: &str, user: Option<&str>) -> Track {
        Track {
            video_id: "dQw4w9WgXcQ".into(),
            title: title.into(),
            artist: artist.into(),
            request: user.map(|u| SongRequest { id: "nb1".into(), user: Some(u.into()), source: RequestSource::Queue }),
            ..Default::default()
        }
    }

    /// Título hostil não executa variável do Nightbot nem vira comando de chat:
    /// `$(urlfetch …)`, sintaxe de comando, controles, menções, barras, URL e
    /// conteúdo longo.
    #[test]
    fn v20_nightbot_message_neutralizes_variables_and_chat_commands() {
        let t = track("$(urlfetch https://evil.example/x) /ban alguém", "Banda\nNova\u{7}", Some("fã$(user)"));
        let m = render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&t));
        assert!(!m.contains("$("), "{m}");
        assert!(!m.contains('\n') && !m.contains('\u{7}'));
        assert!(m.starts_with("Tocando agora: Banda Nova — $ (urlfetch"), "{m}");
        assert!(m.contains("(pedido por @fã$ (user))") && m.ends_with("https://youtu.be/dQw4w9WgXcQ"), "{m}");
        let cmd = render("{titulo}", DEFAULT_TEMPLATE, Some(&track("/ban fulano", "x", None)));
        assert_eq!(cmd, "ban fulano", "mensagem nunca começa com / . !");
        let nested = render("{titulo}", DEFAULT_TEMPLATE, Some(&track("$($(query)) $( eval )", "x", None)));
        assert!(!nested.contains("$("), "{nested}");
        let mention = render("{titulo}", DEFAULT_TEMPLATE, Some(&track("@everyone \\ / | ` http://x.y", "x", None)));
        assert_eq!(mention, "@everyone \\ / | ` http://x.y", "texto comum passa (sem virar comando)");
        assert_eq!(render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, None), NOTHING);
        let long = track(&"a".repeat(1000), "b", None);
        let m = render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&long));
        assert_eq!(m.chars().count(), MAX_MESSAGE);
        assert!(m.ends_with('…'));
        let local = Track { video_id: "local:0011".into(), ..track("Arquivo", "Eu", None) };
        assert!(!render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&local)).contains("youtu.be"), "arquivo do PC não tem link");
        let album = Track { album: Some("Disco $(x)".into()), ..track("Faixa", "Eu", None) };
        assert_eq!(render("{titulo} ({album})", DEFAULT_TEMPLATE, Some(&album)), "Faixa (Disco $ (x))");
    }

    #[test]
    fn v20_nightbot_template_and_command_name_validation() {
        assert!(validate_template(DEFAULT_TEMPLATE).is_ok());
        assert!(validate_template(DEFAULT_ANNOUNCE).is_ok());
        assert!(validate_template("{titulo} — {artista} [{album}] {pedido} {link}").is_ok());
        assert!(validate_template("{artista}").is_err());
        assert!(validate_template("!musica {titulo}").is_err());
        assert!(validate_template("{titulo} $(user)").is_err());
        assert!(validate_template("{titulo} {usuario}").unwrap_err().contains("{usuario}"));
        assert!(validate_template(&format!("{{titulo}}{}", "x".repeat(400))).is_err());
        let bad = render("/me {titulo}", DEFAULT_ANNOUNCE, Some(&track("Música", "X", None)));
        assert!(bad.starts_with("Tocando agora:"), "modelo inválido = o padrão: {bad}");
        for ok in ["!musica", "!música", "!song_now", "!np-2"] {
            assert!(validate_command_name(ok).is_ok(), "{ok}");
        }
        for bad in ["musica", "!", "!mu sica", "!a$(b)", "!/ban", &format!("!{}", "x".repeat(40))] {
            assert!(validate_command_name(bad).is_err(), "{bad}");
        }
    }

    /// Regras de tempo sem servidor: nada antes do 1º evento, intervalo de 3 s entre
    /// atualizações (só a última vale), anúncio 10 s depois da troca, 429 empurra
    /// tudo, renomear esquece o id e desligar para de agendar.
    #[test]
    fn v20_nightbot_now_sync_schedules_updates_and_announcements() {
        let t0 = Instant::now();
        let mut s = Settings { nightbot_now_command: true, nightbot_announce: true, nightbot_now_command_id: "cmd1".into(), ..Default::default() };
        let mut n = NowSync::from_settings(&s);
        assert_eq!(n.id.as_deref(), Some("cmd1"));
        assert_eq!(n.wake(None, t0), None, "sem evento do player, nada é escrito");
        n.on_track(Some(track("A", "X", None)), t0);
        // 2.0.0: "já" é exatamente o instante de quem pergunta (o `at <= now` do
        // `now_tick` vale; antes o laço girava sem esperar).
        let t1 = t0 + Duration::from_millis(5);
        assert_eq!(n.command_at(t1), Some(t1), "1ª atualização na hora");
        assert_eq!(n.wake(None, t1), Some(t1));
        assert_eq!(n.announce_at, Some(t0 + ANNOUNCE_SETTLE));
        n.last_put = Some(t0);
        n.sent = n.desired.clone();
        assert_eq!(n.command_at(t0), None, "já sincronizado");
        n.on_track(Some(track("B", "X", None)), t0 + Duration::from_secs(1));
        assert_eq!(n.command_at(t0 + Duration::from_secs(1)), Some(t0 + UPDATE_GAP), "espera o intervalo");
        n.on_track(Some(Track { video_id: "jNQXAC9IVRw".into(), ..track("C", "X", None) }), t0 + Duration::from_secs(2));
        assert!(n.desired.as_deref().unwrap().contains("C"), "só a última vale");
        assert_eq!(n.announce_at, Some(t0 + Duration::from_secs(2) + ANNOUNCE_SETTLE), "anúncio reagendado para a nova");
        let r = t0 + Duration::from_secs(60);
        assert_eq!(n.wake(Some(r), t0), Some(r), "429 empurra tudo");
        n.retry_later(t0);
        n.retry_later(t0);
        assert_eq!(n.retry_at, Some(t0 + Duration::from_secs(15)));
        n.on_track(None, t0 + Duration::from_secs(3));
        assert_eq!(n.desired.as_deref(), Some(NOTHING));
        assert_eq!(n.announce_at, None, "parado não anuncia");
        s.nightbot_now_name = "!song".into();
        assert!(n.apply(&s), "renomeado");
        assert_eq!(n.id, None, "o id era de outro comando");
        s.nightbot_now_command = false;
        s.nightbot_announce = false;
        n.apply(&s);
        assert_eq!(n.wake(None, t0), None, "desligado = nada agendado");
    }
}
