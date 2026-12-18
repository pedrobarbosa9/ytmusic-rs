//! v2.1.1: por que uma faixa não tocou — e o que o player faz com isso.
//!
//! Até a v2.1.0 havia só "indisponível ou não" (`is_unavailable_error`), decidido por
//! eliminação: tudo que não parecia rede era "indisponível". Um HTTP 403/429, o limite
//! temporário do YouTube ("try again later") e o "confirme que não é um robô" tiravam
//! o pedido do chat da fila do Nightbot e bloqueavam o vídeo até reiniciar; e o
//! bloqueio regional de uma emissora ("content from Cartoon **Network**") virava
//! "sem internet". Aqui cada caso tem o seu tratamento:
//!
//! | Falha | Faixa | Player |
//! |---|---|---|
//! | [`Failure::Gone`], [`Failure::NeedsLogin`], [`Failure::File`] | indisponível | pula, sem parar a fila |
//! | [`Failure::Track`] | não abriu aqui | pula; 3 seguidas param |
//! | [`Failure::Refused`] | recusada **agora** (nunca "indisponível") | pula; 3 seguidas param |
//! | [`Failure::Network`] | nada a ver com ela | espera a rede e retoma a mesma faixa |
//! | [`Failure::MissingTool`] | vale para todas | para |

use super::resolver::YTDLP_MISSING;
use crate::util::net::{self, NetIssue};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Sem yt-dlp: nenhuma faixa do YouTube toca.
    MissingTool,
    /// O YouTube diz que o vídeo não existe mais ou não é acessível.
    Gone(Gone),
    /// Só com conta: restrição de idade, membros, Premium.
    NeedsLogin,
    /// Arquivo do PC apagado, movido ou corrompido.
    File,
    /// O YouTube recusou o pedido agora; a faixa pode estar boa.
    Refused(Refusal),
    /// A rede não respondeu.
    Network(NetIssue),
    /// Formato que não abre, resposta que o yt-dlp não entende…
    Track,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    Removed,
    Private,
    /// Bloqueio por região ou direitos autorais.
    Blocked,
    /// "Video unavailable", sem motivo.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 401/403/404/410 no servidor de mídia ou na API: URL vencida ou recusada.
    Http,
    /// 429 ou o limite temporário por sessão/IP.
    RateLimit,
    /// "Confirme que não é um robô".
    Bot,
}

const RATE_LIMIT: &[&str] =
    &["rate-limited", "rate limited", "try again later", "too many requests", "http error 429", "http 429", "(429"];
const BOT: &[&str] = &["not a bot", "page needs to be reloaded", "unusual traffic"];
const HTTP_REFUSED: &[&str] = &[
    "http error 401",
    "http error 403",
    "http error 404",
    "http error 410",
    "http 401",
    "http 403",
    "http 404",
    "http 410",
    "(401 unauthorized",
    "(403 forbidden",
    "(404 not found",
    "(410 gone",
    // Textos do `stream.rs`: página no lugar do áudio, redirecionamento, corpo vazio.
    "não respondeu com áudio",
    "redirecionamento para",
    "não enviou dados",
    "ignorou o cabeçalho range",
];
const PRIVATE: &[&str] = &["private video", "video is private"];
const BLOCKED: &[&str] = &[
    "available in your country",
    "available in your location",
    "blocked it",
    "copyright",
    "geo restriction",
    "geo-restricted",
];
const REMOVED: &[&str] = &["has been removed", "removed by the uploader", "has been terminated", "no longer available", "does not exist"];
const UNAVAILABLE: &[&str] =
    &["video is unavailable", "video unavailable", "video is not available", "video isn't available", "video isn’t available"];
/// Acrescentado pelo `Resolver` quando o yt-dlp pede conta e não há sessão.
const LOGIN: &[&str] = &["faça login", "confirm your age", "age-restricted", "members-only", "join this channel", "music premium"];

impl Failure {
    /// Classifica a mensagem (já redigida) de uma faixa que não tocou. A ordem importa:
    /// "Video unavailable… try again later" é limite temporário, não vídeo removido; e o
    /// motivo dito pelo YouTube vale mais que uma palavra solta que lembre rede.
    pub fn of(msg: &str) -> Self {
        if msg.contains(YTDLP_MISSING) {
            return Failure::MissingTool;
        }
        let m = msg.to_lowercase();
        let has = |list: &[&str]| list.iter().any(|p| m.contains(p));
        if has(RATE_LIMIT) {
            Failure::Refused(Refusal::RateLimit)
        } else if has(BOT) {
            Failure::Refused(Refusal::Bot)
        } else if has(PRIVATE) {
            Failure::Gone(Gone::Private)
        } else if has(BLOCKED) {
            Failure::Gone(Gone::Blocked)
        } else if has(REMOVED) {
            Failure::Gone(Gone::Removed)
        } else if has(UNAVAILABLE) {
            Failure::Gone(Gone::Unknown)
        } else if has(LOGIN) {
            Failure::NeedsLogin
        } else if has(HTTP_REFUSED) {
            Failure::Refused(Refusal::Http)
        } else if let Some(i) = net::classify(msg) {
            Failure::Network(i)
        } else {
            Failure::Track
        }
    }

    /// A falha é da própria faixa (o provedor de pedidos pode concluí-la)?
    pub fn is_unavailable(self) -> bool {
        matches!(self, Failure::Gone(_) | Failure::NeedsLogin | Failure::File | Failure::Track)
    }

    /// Outra tentativa (outro formato, outra execução) não muda nada nesta faixa.
    pub fn is_final(self) -> bool {
        matches!(self, Failure::Gone(_) | Failure::NeedsLogin | Failure::File)
    }

    /// Etiqueta curta para o log.
    pub fn tag(self) -> &'static str {
        match self {
            Failure::MissingTool => "sem yt-dlp",
            Failure::Gone(Gone::Removed) => "removida",
            Failure::Gone(Gone::Private) => "privada",
            Failure::Gone(Gone::Blocked) => "bloqueada",
            Failure::Gone(Gone::Unknown) => "indisponível",
            Failure::NeedsLogin => "exige conta",
            Failure::File => "arquivo",
            Failure::Refused(Refusal::Http) => "recusada pelo YouTube",
            Failure::Refused(Refusal::RateLimit) => "limite temporário do YouTube",
            Failure::Refused(Refusal::Bot) => "verificação antirrobô",
            Failure::Network(NetIssue::Gateway) => "rede: gateway",
            Failure::Network(NetIssue::Timeout) => "rede: tempo esgotado",
            Failure::Network(NetIssue::Proxy) => "rede: proxy",
            Failure::Network(NetIssue::Certificate) => "rede: certificado",
            Failure::Network(NetIssue::Offline) => "rede: sem conexão",
            Failure::Track => "não abriu",
        }
    }

    /// Motivo para o aviso de uma faixa só: "“X” {motivo}".
    fn reason(self) -> &'static str {
        match self {
            Failure::Gone(Gone::Removed) => "foi removida do YouTube",
            Failure::Gone(Gone::Private) => "é privada",
            Failure::Gone(Gone::Blocked) => "está bloqueada na sua região",
            Failure::Gone(Gone::Unknown) => "não está disponível no YouTube",
            Failure::NeedsLogin => "só toca com login (idade, membros ou Premium)",
            Failure::File => "não abriu: o arquivo foi movido, apagado ou está corrompido",
            Failure::Refused(Refusal::Http) => "foi recusada pelo YouTube agora",
            Failure::Refused(Refusal::RateLimit) => "esbarrou no limite temporário do YouTube",
            Failure::Refused(Refusal::Bot) => "não tocou: o YouTube pediu para confirmar que não é um robô",
            Failure::Network(_) => "não baixou: a conexão com o servidor dela falha",
            _ => "não abriu",
        }
    }

    /// Parte do resumo de várias faixas: "2 removidas".
    fn counted(self, n: usize) -> String {
        let one = n == 1;
        match self {
            Failure::Gone(Gone::Removed) => format!("{n} {}", if one { "removida" } else { "removidas" }),
            Failure::Gone(Gone::Private) => format!("{n} {}", if one { "privada" } else { "privadas" }),
            Failure::Gone(Gone::Blocked) => format!("{n} {} na região", if one { "bloqueada" } else { "bloqueadas" }),
            Failure::Gone(Gone::Unknown) => format!("{n} {}", if one { "indisponível" } else { "indisponíveis" }),
            Failure::NeedsLogin => format!("{n} só com login"),
            Failure::File => format!("{n} {}", if one { "arquivo ausente" } else { "arquivos ausentes" }),
            Failure::Refused(_) => format!("{n} {} pelo YouTube", if one { "recusada" } else { "recusadas" }),
            Failure::Network(_) => format!("{n} sem baixar"),
            _ => format!("{n} sem abrir"),
        }
    }
}

/// Aviso de uma faixa pulada.
pub fn skipped_one(title: &str, f: Failure) -> String {
    let title = title.trim();
    let name = if title.is_empty() { "A faixa".to_owned() } else { format!("“{}”", title.chars().take(60).collect::<String>()) };
    format!("{name} {}", f.reason())
}

/// "3 faixas não tocaram: 2 removidas, 1 bloqueada na região" (na ordem em que falharam).
pub fn summary(run: &[Failure]) -> String {
    let mut groups: Vec<(String, Failure, usize)> = Vec::new();
    for f in run {
        match groups.iter_mut().find(|(k, ..)| *k == f.counted(1)) {
            Some(g) => g.2 += 1,
            None => groups.push((f.counted(1), *f, 1)),
        }
    }
    let parts: Vec<String> = groups.iter().map(|(_, f, n)| f.counted(*n)).collect();
    let n = run.len();
    format!("{n} {}: {}", if n == 1 { "faixa não tocou" } else { "faixas não tocaram" }, parts.join(", "))
}

/// O que fazer quando o player desiste ([`super::controller`]), conforme o que falhou por último.
pub fn advice(last: Failure) -> &'static str {
    match last {
        Failure::Refused(Refusal::RateLimit) => "O YouTube limitou os pedidos desta rede por um tempo: espere alguns minutos e dê play.",
        Failure::Refused(Refusal::Bot) => "O YouTube está pedindo confirmação de que não é um robô: entre na sua conta ou espere alguns minutos.",
        Failure::Refused(Refusal::Http) => "O YouTube está recusando os pedidos: espere um pouco e dê play ou atualize o yt-dlp em Configurações › Sistema & Diagnóstico.",
        Failure::Track => "Se acontecer com todas, atualize o yt-dlp em Configurações › Sistema & Diagnóstico.",
        Failure::Network(_) => "A rede está instável: confira a conexão e dê play.",
        _ => "Dê play para tentar a seguinte.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mensagens reais do yt-dlp e do `stream.rs`. As marcadas com (†) eram
    /// classificadas errado na v2.1.0.
    #[test]
    fn v211_failure_table() {
        use Failure::*;
        for (msg, want) in [
            ("yt-dlp não encontrado: coloque o yt-dlp.exe na pasta", MissingTool),
            ("yt-dlp: ERROR: [youtube] x: Video unavailable", Gone(super::Gone::Unknown)),
            ("ERROR: [youtube] x: This video is not available", Gone(super::Gone::Unknown)),
            ("yt-dlp: ERROR: [youtube] x: Private video. Sign in if you've been granted access — faça login para tocar esta faixa", Gone(super::Gone::Private)),
            ("ERROR: [youtube] x: Video unavailable. This video has been removed by the uploader", Gone(super::Gone::Removed)),
            ("ERROR: [youtube] x: This video is no longer available because the YouTube account associated with this video has been terminated.", Gone(super::Gone::Removed)),
            ("ERROR: [youtube] x: The uploader has not made this video available in your country", Gone(super::Gone::Blocked)),
            // (†) "Network" no nome da emissora: aparecia como "sem conexão com a internet".
            ("ERROR: [youtube] x: Video unavailable. This video contains content from Cartoon Network, who has blocked it in your country on copyright grounds", Gone(super::Gone::Blocked)),
            // (†) Limite temporário: começa com "Video unavailable", mas passa sozinho.
            ("ERROR: [youtube] x: Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour.", Refused(Refusal::RateLimit)),
            // (†) Os demais viravam "indisponível".
            ("download falhou: HTTP status client error (429 Too Many Requests)", Refused(Refusal::RateLimit)),
            ("download falhou: HTTP status client error (403 Forbidden)", Refused(Refusal::Http)),
            ("download falhou: HTTP status client error (410 Gone)", Refused(Refusal::Http)),
            ("yt-dlp: ERROR: [youtube] x: Unable to download API page: HTTP Error 403: Forbidden (caused by <HTTPError 403: Forbidden>)", Refused(Refusal::Http)),
            ("download falhou: HTTP 302 (redirecionamento para consent.youtube.com recusado)", Refused(Refusal::Http)),
            ("download falhou: o servidor de mídia não respondeu com áudio", Refused(Refusal::Http)),
            ("yt-dlp: ERROR: [youtube] x: Sign in to confirm you’re not a bot — faça login para tocar esta faixa", Refused(Refusal::Bot)),
            ("yt-dlp: ERROR: [youtube] x: Sign in to confirm your age — faça login para tocar esta faixa", NeedsLogin),
            ("yt-dlp: ERROR: [youtube] x: Join this channel to get access to members-only content — faça login para tocar esta faixa", NeedsLogin),
            ("error sending request: dns error: failed to lookup address information", Network(NetIssue::Offline)),
            ("yt-dlp: ERROR: [youtube] x: Unable to download API page: <urlopen error [WinError 10060] ...>", Network(NetIssue::Timeout)),
            ("conexão interrompida: nenhum dado em 8 s", Network(NetIssue::Offline)),
            ("download falhou: HTTP status server error (503 Service Unavailable)", Network(NetIssue::Gateway)),
            ("yt-dlp: ERROR: [youtube] x: Requested format is not available", Track),
            ("formato de áudio não suportado", Track),
        ] {
            assert_eq!(Failure::of(msg), want, "{msg}");
        }
    }

    #[test]
    fn v211_only_the_tracks_own_fault_is_unavailable() {
        for f in [Failure::Gone(Gone::Unknown), Failure::NeedsLogin, Failure::File, Failure::Track] {
            assert!(f.is_unavailable(), "{f:?}");
        }
        for f in [
            Failure::MissingTool,
            Failure::Refused(Refusal::Http),
            Failure::Refused(Refusal::RateLimit),
            Failure::Refused(Refusal::Bot),
            Failure::Network(NetIssue::Offline),
            Failure::Network(NetIssue::Timeout),
        ] {
            assert!(!f.is_unavailable() && !f.is_final(), "{f:?}");
        }
        assert!(!Failure::Track.is_final(), "formato: o plano B AAC-LC ajuda");
    }

    /// Nenhum aviso pronto pode voltar a parecer erro de rede: era assim que "3 faixas
    /// seguidas não tocaram (… sem conexão)" chegava à tela como "sem internet".
    #[test]
    fn v211_messages_count_explain_and_never_look_like_network() {
        let (r, p, b) = (Failure::Gone(Gone::Removed), Failure::Gone(Gone::Private), Failure::Gone(Gone::Blocked));
        assert_eq!(summary(&[r, b, r]), "3 faixas não tocaram: 2 removidas, 1 bloqueada na região");
        assert_eq!(summary(&[p]), "1 faixa não tocou: 1 privada");
        assert_eq!(skipped_one(" Hino ", r), "“Hino” foi removida do YouTube");
        assert_eq!(skipped_one("", p), "A faixa é privada");
        let all = [
            r,
            p,
            b,
            Failure::Gone(Gone::Unknown),
            Failure::NeedsLogin,
            Failure::File,
            Failure::Track,
            Failure::Refused(Refusal::Http),
            Failure::Refused(Refusal::RateLimit),
            Failure::Refused(Refusal::Bot),
        ];
        for f in all {
            for text in [skipped_one("Faixa", f), summary(&[f, f]), advice(f).to_owned()] {
                assert_eq!(net::friendly(&text), text, "{f:?}");
            }
        }
        assert!(skipped_one(&"x".repeat(500), r).chars().count() < 100, "título enorme cabe no aviso");
    }
}
