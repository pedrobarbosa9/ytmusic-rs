//! Fila "A seguir" sem I/O: ordem, faixa atual, repetir e aleatório.
//! O controlador ([`super::controller`]) cuida de rede e áudio; aqui fica só a
//! lógica determinística, coberta por testes unitários.

use crate::models::Track;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    /// Repete a fila inteira.
    All,
    /// Repete a faixa atual.
    One,
}

impl Repeat {
    pub fn to_u8(self) -> u8 {
        match self {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Repeat::All,
            2 => Repeat::One,
            _ => Repeat::Off,
        }
    }

    /// Ordem do botão do site: desativado → fila → faixa atual.
    pub fn cycle(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Repeat::Off => "Repetir: desativado",
            Repeat::All => "Repetir: fila",
            Repeat::One => "Repetir: faixa atual",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Queue {
    pub items: Vec<Track>,
    pub index: Option<usize>,
    pub repeat: Repeat,
    /// Ordem original enquanto o aleatório está ligado (restaurada ao desligar).
    unshuffled: Option<Vec<Track>>,
}

impl Queue {
    pub fn current(&self) -> Option<&Track> {
        self.index.and_then(|i| self.items.get(i))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn shuffled(&self) -> bool {
        self.unshuffled.is_some()
    }

    /// Nova fila (descarta o estado do aleatório).
    pub fn set(&mut self, items: Vec<Track>, index: Option<usize>) {
        self.index = index.filter(|&i| i < items.len());
        self.items = items;
        self.unshuffled = None;
    }

    /// Ordem original guardada pelo aleatório (para persistir a fila).
    pub fn unshuffled(&self) -> Option<&[Track]> {
        self.unshuffled.as_deref()
    }

    /// Restaura uma fila salva, inclusive o estado do aleatório.
    pub fn restore(&mut self, items: Vec<Track>, index: Option<usize>, unshuffled: Option<Vec<Track>>, repeat: Repeat) {
        self.set(items, index);
        self.unshuffled = unshuffled.filter(|u| !u.is_empty());
        self.repeat = repeat;
    }

    pub fn clear(&mut self) {
        self.set(Vec::new(), None);
    }

    /// Faixas depois da atual.
    pub fn remaining(&self) -> usize {
        match self.index {
            Some(i) => self.items.len().saturating_sub(i + 1),
            None => self.items.len(),
        }
    }

    /// Próxima faixa quando a atual termina sozinha (respeita "repetir").
    #[cfg(test)]
    pub fn auto_next(&self) -> Option<usize> {
        let i = self.index?;
        match self.repeat {
            Repeat::One => Some(i),
            _ => self.manual_next(),
        }
    }

    /// Botão "próxima": avança mesmo com "repetir faixa"; volta ao início com repetir ligado.
    pub fn manual_next(&self) -> Option<usize> {
        let i = self.index?;
        if i + 1 < self.items.len() {
            Some(i + 1)
        } else if self.repeat != Repeat::Off && !self.items.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    /// v2.1.1: [`Self::manual_next`] pulando as faixas que `ok` recusa (indisponíveis).
    /// Com "repetir", dá a volta uma vez e pode chegar à própria atual.
    pub fn next_where(&self, ok: impl Fn(&Track) -> bool) -> Option<usize> {
        let (start, n) = (self.index?, self.items.len());
        let last = if self.repeat == Repeat::Off { n.saturating_sub(start + 1) } else { n };
        (1..=last).map(|k| (start + k) % n).find(|&i| ok(&self.items[i]))
    }

    pub fn manual_prev(&self) -> Option<usize> {
        let i = self.index?;
        if i > 0 {
            Some(i - 1)
        } else if self.repeat == Repeat::All && !self.items.is_empty() {
            Some(self.items.len() - 1)
        } else {
            None
        }
    }

    /// "Tocar a seguir": logo depois da atual. Retorna a posição inserida.
    pub fn insert_next(&mut self, t: Track) -> usize {
        let at = self.index.map_or(self.items.len(), |i| (i + 1).min(self.items.len()));
        if let Some(orig) = &mut self.unshuffled {
            let cur = self.index.and_then(|i| self.items.get(i)).map(|c| c.video_id.clone());
            let pos = cur.and_then(|v| orig.iter().position(|o| o.video_id == v)).map_or(orig.len(), |p| p + 1);
            orig.insert(pos, t.clone());
        }
        self.items.insert(at, t);
        at
    }

    /// "Adicionar à fila": no fim.
    pub fn enqueue(&mut self, t: Track) -> usize {
        if let Some(orig) = &mut self.unshuffled {
            orig.push(t.clone());
        }
        self.items.push(t);
        self.items.len() - 1
    }

    /// Remove uma faixa que não é a atual.
    pub fn remove(&mut self, i: usize) -> bool {
        if i >= self.items.len() || Some(i) == self.index {
            return false;
        }
        let t = self.items.remove(i);
        if let Some(orig) = &mut self.unshuffled {
            if let Some(p) = orig.iter().position(|o| o.video_id == t.video_id) {
                orig.remove(p);
            }
        }
        if let Some(cur) = self.index.as_mut() {
            if i < *cur {
                *cur -= 1;
            }
        }
        true
    }

    /// Reordena (arrastar na fila); a faixa atual continua marcada.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        let len = self.items.len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let t = self.items.remove(from);
        self.items.insert(to, t);
        if let Some(cur) = self.index.as_mut() {
            *cur = if *cur == from {
                to
            } else if from < *cur && to >= *cur {
                *cur - 1
            } else if from > *cur && to <= *cur {
                *cur + 1
            } else {
                *cur
            };
        }
        true
    }

    /// Liga/desliga o aleatório: embaralha só as próximas (Fisher–Yates) e,
    /// ao desligar, restaura a ordem original mantendo a faixa atual.
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffled() {
            return;
        }
        if on {
            self.unshuffled = Some(self.items.clone());
            let start = self.index.map_or(0, |i| i + 1);
            if start < self.items.len() {
                shuffle_in_place(&mut self.items[start..]);
            }
        } else if let Some(orig) = self.unshuffled.take() {
            let cur = self.current().map(|t| t.video_id.clone());
            self.index = match cur {
                Some(v) => orig.iter().position(|t| t.video_id == v).or(self.index.map(|i| i.min(orig.len().saturating_sub(1)))),
                None => None,
            };
            self.items = orig;
        }
    }

    /// Pedidos do Nightbot: tira os pedidos pendentes (depois da atual) e insere
    /// `reqs` logo após a faixa atual, na ordem recebida (prioridade sobre a fila
    /// normal, que continua depois deles). A atual nunca sai; pedidos repetidos
    /// ou iguais ao atual são ignorados. Retorna `true` se as próximas mudaram.
    pub fn set_requests(&mut self, reqs: Vec<Track>) -> bool {
        let req_id = |t: &Track| t.request.as_ref().map(|r| r.id.clone());
        let cur_id = self.current().and_then(req_id);
        let mut wanted: Vec<Track> = Vec::with_capacity(reqs.len());
        for t in reqs {
            let Some(id) = req_id(&t) else { continue };
            if Some(&id) != cur_id.as_ref() && !wanted.iter().any(|w| req_id(w).as_ref() == Some(&id)) {
                wanted.push(t);
            }
        }
        let start = self.index.map_or(0, |i| (i + 1).min(self.items.len()));
        let upcoming: Vec<String> = self.items[start..].iter().filter_map(req_id).collect();
        let wanted_ids: Vec<String> = wanted.iter().filter_map(req_id).collect();
        let contiguous = self.items[start..].iter().take(wanted.len()).filter_map(req_id).collect::<Vec<_>>() == wanted_ids;
        if upcoming == wanted_ids && contiguous {
            return false;
        }
        let mut i = start;
        while i < self.items.len() {
            if self.items[i].request.is_some() {
                self.items.remove(i);
            } else {
                i += 1;
            }
        }
        let cur_vid = self.current().map(|t| t.video_id.clone());
        if let Some(orig) = &mut self.unshuffled {
            orig.retain(|t| t.request.is_none() || (cur_id.is_some() && t.request.as_ref().map(|r| &r.id) == cur_id.as_ref()));
            let pos = cur_vid.and_then(|v| orig.iter().position(|o| o.video_id == v)).map_or(0, |p| p + 1);
            for (k, t) in wanted.iter().enumerate() {
                orig.insert((pos + k).min(orig.len()), t.clone());
            }
        }
        for (k, t) in wanted.into_iter().enumerate() {
            self.items.insert(start + k, t);
        }
        true
    }

    /// Chip de refinamento: mantém o histórico e a atual, troca as próximas.
    pub fn replace_upcoming(&mut self, tracks: Vec<Track>) {
        let keep = self.index.map_or(0, |i| i + 1).min(self.items.len());
        self.items.truncate(keep);
        let cur = self.current().map(|t| t.video_id.clone());
        self.items.extend(tracks.into_iter().filter(|t| Some(&t.video_id) != cur.as_ref()));
        self.unshuffled = None;
    }

    /// Continuação do rádio/automix: acrescenta sem repetir faixas já na fila.
    pub fn append(&mut self, tracks: Vec<Track>) -> usize {
        let before = self.items.len();
        for t in tracks {
            if !self.items.iter().any(|x| x.video_id == t.video_id) {
                if let Some(orig) = &mut self.unshuffled {
                    orig.push(t.clone());
                }
                self.items.push(t);
            }
        }
        self.items.len() - before
    }
}

/// Fisher–Yates com semente do relógio (não precisa de qualidade criptográfica).
pub fn shuffle_in_place<T>(v: &mut [T]) {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1;
    for i in (1..v.len()).rev() {
        // xorshift64*
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let r = seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        v.swap(i, (r % (i as u64 + 1)) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track { video_id: id.into(), title: id.into(), ..Default::default() }
    }

    fn ids(q: &Queue) -> Vec<&str> {
        q.items.iter().map(|t| t.video_id.as_str()).collect()
    }

    fn queue(n: usize, cur: usize) -> Queue {
        let mut q = Queue::default();
        q.set((0..n).map(|i| t(&format!("v{i}"))).collect(), Some(cur));
        q
    }

    fn req(id: &str, rid: &str) -> Track {
        Track {
            request: Some(crate::models::SongRequest { id: rid.into(), user: Some("chat".into()), source: Default::default() }),
            ..t(id)
        }
    }

    /// Sorteado do pool tocando e outro sorteado pendente: um pedido ao vivo
    /// substitui o pendente e fica logo depois da atual.
    #[test]
    fn live_request_replaces_pending_pool_track() {
        let pool = |id: &str, rid: &str| Track {
            request: Some(crate::models::SongRequest {
                id: rid.into(),
                user: Some("antigo".into()),
                source: crate::models::RequestSource::Pool,
            }),
            ..t(id)
        };
        let mut q = queue(3, 0);
        q.set_requests(vec![pool("p1", "pool.p1.1")]);
        q.index = Some(1); // o sorteado começou
        assert!(q.set_requests(vec![pool("p2", "pool.p2.2")]));
        assert_eq!(ids(&q), ["v0", "p1", "p2", "v1", "v2"]);
        assert!(q.set_requests(vec![req("r1", "live1")]));
        assert_eq!(ids(&q), ["v0", "p1", "r1", "v1", "v2"], "pedido do chat logo depois da atual, sem o sorteado pendente");
        assert_eq!(q.auto_next(), Some(2));
    }

    #[test]
    fn nightbot_requests_go_right_after_current() {
        let mut q = queue(4, 1);
        assert!(q.set_requests(vec![req("r1", "a"), req("r2", "b")]));
        assert_eq!(ids(&q), ["v0", "v1", "r1", "r2", "v2", "v3"], "pedidos antes da fila normal");
        assert_eq!(q.index, Some(1));
        assert!(!q.set_requests(vec![req("r1", "a"), req("r2", "b")]), "mesma lista = nada muda");
        // Novo pedido no fim; um saiu do Nightbot (pulado lá).
        assert!(q.set_requests(vec![req("r2", "b"), req("r3", "c")]));
        assert_eq!(ids(&q), ["v0", "v1", "r2", "r3", "v2", "v3"]);
        // O pedido atual nunca sai nem duplica; histórico fica.
        q.index = Some(2);
        assert!(!q.set_requests(vec![req("r2", "b"), req("r3", "c"), req("r3", "c"), t("sem-pedido")]));
        assert_eq!(ids(&q), ["v0", "v1", "r2", "r3", "v2", "v3"]);
        // Lista vazia: tira os pendentes, a fila normal continua.
        assert!(q.set_requests(Vec::new()));
        assert_eq!(ids(&q), ["v0", "v1", "r2", "v2", "v3"]);
        assert_eq!(q.current().unwrap().video_id, "r2");
        // Fila vazia: os pedidos viram a fila.
        let mut e = Queue::default();
        assert!(e.set_requests(vec![req("r1", "a")]));
        assert_eq!(ids(&e), ["r1"]);
        assert_eq!(e.index, None);
        // Arrastado para o fim pelo usuário: volta para a frente.
        let mut q = queue(3, 0);
        q.set_requests(vec![req("r1", "a")]);
        q.move_item(1, 3);
        assert_eq!(ids(&q), ["v0", "v1", "v2", "r1"]);
        assert!(q.set_requests(vec![req("r1", "a")]));
        assert_eq!(ids(&q), ["v0", "r1", "v1", "v2"]);
    }

    #[test]
    fn nightbot_requests_with_shuffle_restore_order() {
        let mut q = queue(5, 0);
        q.set_shuffle(true);
        q.set_requests(vec![req("r1", "a")]);
        assert_eq!(q.items[1].video_id, "r1");
        q.set_shuffle(false);
        assert_eq!(ids(&q), ["v0", "r1", "v1", "v2", "v3", "v4"], "ordem original guarda o pedido logo após a atual");
        q.set_shuffle(true);
        q.set_requests(Vec::new());
        q.set_shuffle(false);
        assert_eq!(ids(&q), ["v0", "v1", "v2", "v3", "v4"]);
    }

    #[test]
    fn shuffle_keeps_elements() {
        let mut v: Vec<u32> = (0..100).collect();
        shuffle_in_place(&mut v);
        let mut sorted = v.clone();
        sorted.sort();
        assert_eq!(sorted, (0..100).collect::<Vec<_>>());
        assert_ne!(v, sorted, "probabilidade desprezível de ficar ordenado");
    }

    #[test]
    fn repeat_modes() {
        let mut q = queue(3, 2);
        assert_eq!(q.auto_next(), None, "fim da fila sem repetir");
        assert_eq!(q.manual_next(), None);
        q.repeat = Repeat::All;
        assert_eq!(q.auto_next(), Some(0), "repetir fila volta ao início");
        q.repeat = Repeat::One;
        assert_eq!(q.auto_next(), Some(2), "repetir faixa");
        assert_eq!(q.manual_next(), Some(0), "próxima pula mesmo com repetir faixa");
        assert_eq!(Repeat::Off.cycle().cycle().cycle(), Repeat::Off);
        let mut q = queue(3, 0);
        assert_eq!(q.manual_prev(), None);
        q.repeat = Repeat::All;
        assert_eq!(q.manual_prev(), Some(2));
    }

    #[test]
    fn shuffle_only_upcoming_and_restore() {
        let mut q = queue(50, 10);
        q.set_shuffle(true);
        assert!(q.shuffled());
        assert_eq!(&ids(&q)[..11], &ids(&queue(50, 10))[..11], "histórico e atual intocados");
        assert_ne!(ids(&q), ids(&queue(50, 10)));
        q.enqueue(t("extra"));
        // Avança 3 faixas e desliga: volta à ordem original, na faixa que está tocando.
        q.index = Some(13);
        let playing = q.current().unwrap().video_id.clone();
        q.set_shuffle(false);
        assert!(!q.shuffled());
        assert_eq!(q.items.len(), 51);
        assert_eq!(q.current().unwrap().video_id, playing);
        assert_eq!(q.items[..50].iter().map(|t| t.video_id.clone()).collect::<Vec<_>>(), (0..50).map(|i| format!("v{i}")).collect::<Vec<_>>());
        assert_eq!(q.items[50].video_id, "extra");
    }

    #[test]
    fn insert_remove_move_track_current() {
        let mut q = queue(5, 2);
        assert_eq!(q.insert_next(t("n")), 3);
        assert_eq!(ids(&q), ["v0", "v1", "v2", "n", "v3", "v4"]);
        assert!(!q.remove(2), "não remove a atual");
        assert!(q.remove(0));
        assert_eq!(q.index, Some(1));
        assert_eq!(q.current().unwrap().video_id, "v2");
        // Move a atual para o fim e uma anterior para depois dela.
        assert!(q.move_item(1, 4));
        assert_eq!(q.index, Some(4));
        assert_eq!(q.current().unwrap().video_id, "v2");
        assert!(q.move_item(0, 4));
        assert_eq!(q.index, Some(3));
        assert_eq!(q.current().unwrap().video_id, "v2");
        assert!(q.move_item(4, 0));
        assert_eq!(q.index, Some(4), "inserir antes da atual a desloca");
        assert_eq!(q.current().unwrap().video_id, "v2");
        assert!(!q.move_item(0, 99));
    }

    #[test]
    fn chips_replace_upcoming_and_continuation_dedupes() {
        let mut q = queue(5, 1);
        q.replace_upcoming(vec![t("v1"), t("a"), t("b")]);
        assert_eq!(ids(&q), ["v0", "v1", "a", "b"], "a atual não se repete");
        assert_eq!(q.remaining(), 2);
        assert_eq!(q.append(vec![t("b"), t("c")]), 1);
        assert_eq!(ids(&q), ["v0", "v1", "a", "b", "c"]);
    }
}
