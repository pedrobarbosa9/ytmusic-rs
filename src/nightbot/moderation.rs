//! v1.7: moderação do Song Request — regras puras (testáveis sem rede).
//!
//! A [`super::sync::SyncTask`] passa cada pedido **novo** do chat (id ainda não
//! aceito nesta sessão) por [`screen`] antes de entregá-lo ao player:
//!
//! 1. **Blacklist** (tabela `nightbot_blacklist`): música (videoId) ou canal/artista
//!    (nome normalizado por [`artist_key`]). Vale para todos, inclusive o dono do canal.
//! 2. **Anti-repetição** (`nightbot_repeat_min`): a música tocou no app (histórico
//!    local, tabela `plays`) nos últimos N minutos.
//! 3. **Cooldown por pessoa** (`nightbot_user_cooldown_min`): a mesma pessoa teve
//!    outro pedido aceito há menos de N minutos.
//!
//! O dono do canal (a conta conectada) fica fora de 2 e 3. Pedido recusado sai do
//! Nightbot como concluído (`skip`/`DELETE`, nunca entra no pool) e a tela mostra o
//! motivo. Pedido de outro provedor (SoundCloud) não toca no app: fica no Nightbot e a
//! tela avisa uma vez ([`foreign_notice`]).

use std::time::Duration;

use super::api::QueueItem;
use crate::models::{artist_key, BlockEntry, BlockKind, Settings, Track};

/// Regras ligadas (do [`Settings`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rules {
    pub cooldown: Option<Duration>,
    pub repeat: Option<Duration>,
}

impl Rules {
    pub fn from_settings(s: &Settings) -> Self {
        let mins = |m: u32, max: u32| (m > 0).then(|| Duration::from_secs(u64::from(m.min(max)) * 60));
        Self {
            cooldown: mins(s.nightbot_user_cooldown_min, crate::models::MAX_USER_COOLDOWN_MINUTES),
            repeat: mins(s.nightbot_repeat_min, crate::models::MAX_REPEAT_MINUTES),
        }
    }
}

/// Por que um pedido foi recusado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    BlockedVideo,
    BlockedArtist(String),
    /// Tocou dentro da janela (minutos da regra).
    Repeat(u32),
    /// Falta isto para a pessoa poder pedir de novo.
    Cooldown(Duration),
}

/// Música ou artista na blacklist?
pub fn blocked(t: &Track, list: &[BlockEntry]) -> Option<Reject> {
    let artist = artist_key(&t.artist);
    for e in list {
        match e.kind {
            BlockKind::Video if e.value == t.video_id => return Some(Reject::BlockedVideo),
            BlockKind::Artist if !artist.is_empty() && e.value == artist => return Some(Reject::BlockedArtist(e.label.clone())),
            _ => {}
        }
    }
    None
}

/// Decide um pedido novo do chat. `played_recently` = tocou dentro da janela da
/// anti-repetição; `since_last` = tempo desde o último pedido aceito da mesma
/// pessoa; `exempt` = é o dono do canal.
pub fn screen(t: &Track, list: &[BlockEntry], rules: &Rules, played_recently: bool, since_last: Option<Duration>, exempt: bool) -> Option<Reject> {
    if let Some(r) = blocked(t, list) {
        return Some(r);
    }
    if exempt {
        return None;
    }
    if let Some(w) = rules.repeat.filter(|_| played_recently) {
        return Some(Reject::Repeat((w.as_secs() / 60) as u32));
    }
    match (rules.cooldown, since_last) {
        (Some(c), Some(e)) if e < c => Some(Reject::Cooldown(c - e)),
        _ => None,
    }
}

fn minutes_label(d: Duration) -> String {
    let m = d.as_secs().div_ceil(60).max(1);
    if m == 1 {
        "1 min".into()
    } else {
        format!("{m} min")
    }
}

fn short_title(t: &str) -> String {
    let s: String = t.chars().filter(|c| !c.is_control()).take(60).collect();
    if t.chars().count() > 60 {
        format!("{s}…")
    } else {
        s
    }
}

/// Aviso da tela Song Request para um pedido recusado.
pub fn reject_notice(t: &Track, r: &Reject) -> String {
    let who = t.request.as_ref().and_then(|q| q.user.as_deref()).filter(|u| !u.is_empty()).map_or_else(String::new, |u| format!(" de @{u}"));
    let title = short_title(&t.title);
    match r {
        Reject::BlockedVideo => format!("Pedido{who} ignorado: \"{title}\" está bloqueada"),
        Reject::BlockedArtist(a) => format!("Pedido{who} ignorado: o artista \"{}\" está bloqueado", short_title(a)),
        Reject::Repeat(m) => format!("Pedido{who} ignorado: \"{title}\" já tocou nos últimos {m} min"),
        Reject::Cooldown(left) => format!("Pedido{who} ignorado: \"{title}\" — pode pedir de novo em {}", minutes_label(*left)),
    }
}

/// Pedido de outro provedor (SoundCloud…) que o app não toca.
pub fn foreign_notice(item: &QueueItem) -> String {
    let who = item.user.as_deref().filter(|u| !u.is_empty()).map_or_else(String::new, |u| format!(" de @{u}"));
    let provider = match item.provider.as_str() {
        "soundcloud" => "SoundCloud".to_owned(),
        "" => "outro serviço".to_owned(),
        p => p.to_owned(),
    };
    if item.provider == "youtube" {
        format!("Pedido{who} ignorado: \"{}\" tem um link do YouTube inválido", short_title(&item.title))
    } else {
        format!(
            "Pedido{who} ignorado: \"{}\" é do {provider} — o app só toca YouTube (desative o {provider} nos provedores do Nightbot)",
            short_title(&item.title)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{RequestSource, SongRequest};

    fn req(video: &str, artist: &str, user: &str) -> Track {
        Track {
            video_id: video.into(),
            title: "Música".into(),
            artist: artist.into(),
            request: Some(SongRequest { id: format!("id-{video}"), user: Some(user.into()), source: RequestSource::Queue }),
            ..Default::default()
        }
    }

    fn entry(kind: BlockKind, value: &str, label: &str) -> BlockEntry {
        BlockEntry { kind, value: value.into(), label: label.into(), added_at: 0 }
    }

    #[test]
    fn v17_blacklist_blocks_video_and_artist_for_everyone() {
        let list = [entry(BlockKind::Video, "dQw4w9WgXcQ", "Never"), entry(BlockKind::Artist, "artista ruim", "Artista Ruim")];
        let rules = Rules::default();
        assert_eq!(screen(&req("dQw4w9WgXcQ", "Outro", "fulano"), &list, &rules, false, None, false), Some(Reject::BlockedVideo));
        // Variações do nome do canal caem na mesma chave.
        for a in ["Artista Ruim", "ARTISTA  RUIM", "Artista Ruim - Topic", "artista ruimVEVO"] {
            assert_eq!(
                screen(&req("aaaaaaaaaaa", a, "fulano"), &list, &rules, false, None, false),
                Some(Reject::BlockedArtist("Artista Ruim".into())),
                "{a}"
            );
        }
        // O dono do canal também não passa pela blacklist.
        assert!(screen(&req("dQw4w9WgXcQ", "", "dono"), &list, &rules, false, None, true).is_some());
        assert_eq!(screen(&req("bbbbbbbbbbb", "Artista Bom", "fulano"), &list, &rules, false, None, false), None);
        assert_eq!(screen(&req("bbbbbbbbbbb", "", "fulano"), &list, &rules, false, None, false), None, "sem artista não casa com nada");
    }

    #[test]
    fn v17_cooldown_and_repeat_rules() {
        let s = Settings { nightbot_user_cooldown_min: 5, nightbot_repeat_min: 30, ..Default::default() };
        let rules = Rules::from_settings(&s);
        assert_eq!(rules, Rules { cooldown: Some(Duration::from_secs(300)), repeat: Some(Duration::from_secs(1800)) });
        let t = req("ccccccccccc", "X", "fulano");
        assert_eq!(screen(&t, &[], &rules, true, None, false), Some(Reject::Repeat(30)));
        assert_eq!(screen(&t, &[], &rules, false, Some(Duration::from_secs(60)), false), Some(Reject::Cooldown(Duration::from_secs(240))));
        assert_eq!(screen(&t, &[], &rules, false, Some(Duration::from_secs(300)), false), None, "janela cumprida");
        assert_eq!(screen(&t, &[], &rules, false, None, false), None, "primeiro pedido da pessoa");
        // Dono do canal fica fora das duas regras.
        assert_eq!(screen(&t, &[], &rules, true, Some(Duration::ZERO), true), None);
        // Regras desligadas (0) não recusam nada.
        let off = Rules::from_settings(&Settings::default());
        assert_eq!(screen(&t, &[], &off, true, Some(Duration::ZERO), false), None);
        // Valores salvos acima do teto são limitados.
        let big = Rules::from_settings(&Settings { nightbot_user_cooldown_min: 9999, nightbot_repeat_min: 99999, ..Default::default() });
        assert_eq!(big.cooldown, Some(Duration::from_secs(120 * 60)));
        assert_eq!(big.repeat, Some(Duration::from_secs(720 * 60)));
    }

    #[test]
    fn v17_moderation_notices_are_clear() {
        let t = req("ddddddddddd", "X", "fulano");
        assert_eq!(reject_notice(&t, &Reject::BlockedVideo), "Pedido de @fulano ignorado: \"Música\" está bloqueada");
        assert!(reject_notice(&t, &Reject::Cooldown(Duration::from_secs(61))).ends_with("pode pedir de novo em 2 min"));
        assert!(reject_notice(&t, &Reject::Repeat(30)).contains("últimos 30 min"));
        let sc = QueueItem {
            id: "x".into(),
            video_id: None,
            title: "Faixa\u{7}".into(),
            artist: String::new(),
            duration: None,
            user: Some("ciclano".into()),
            provider: "soundcloud".into(),
        };
        let n = foreign_notice(&sc);
        assert!(n.starts_with("Pedido de @ciclano ignorado: \"Faixa\" é do SoundCloud"), "{n}");
        assert!(n.contains("só toca YouTube"));
        let yt = QueueItem { provider: "youtube".into(), ..sc };
        assert!(foreign_notice(&yt).contains("link do YouTube inválido"));
    }
}
