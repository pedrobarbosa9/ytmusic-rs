//! Navegação: pilha de telas com voltar/avançar. Cada entrada guarda o próprio
//! conteúdo (voltar é instantâneo); entradas antigas liberam os dados para
//! limitar a memória e são recarregadas se revisitadas.

use tokio::task::AbortHandle;

use crate::models::{BrowseTarget, LibrarySort, LibraryTab, LocalStats, Page, SearchResults, StatsPeriod};

const MAX_STACK: usize = 24;
/// Quantas telas atrás da atual mantêm o conteúdo carregado.
const KEEP_LOADED_BEHIND: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    Explore,
    Browse(BrowseTarget),
    Search { query: String, params: Option<String> },
    Library(LibraryTab),
    /// Tela dedicada do Song Request (Nightbot): desenhada direto do estado do
    /// player e do Nightbot, sem conteúdo a carregar.
    SongRequest,
}

impl Route {
    pub fn sidebar_index(&self) -> Option<usize> {
        match self {
            Route::Home => Some(0),
            Route::Explore => Some(1),
            Route::Library(_) => Some(2),
            Route::SongRequest => Some(3),
            _ => None,
        }
    }
}

pub enum Content {
    Page(Box<Page>),
    Search(Box<SearchResults>),
    /// Aba Estatísticas (SQLite local).
    Stats(Box<LocalStats>),
}

pub struct PageState {
    pub id: u64,
    pub route: Route,
    pub content: Option<Content>,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    /// v2.1.1: falha de rede ao carregar: quando a tela tenta de novo sozinha e quantas
    /// vezes já tentou (zera quando carrega).
    pub retry_at: Option<std::time::Instant>,
    pub retries: u32,
    /// v2.1.1: "carregar mais" falhou: a continuação fica guardada e a lista mostra um
    /// botão (antes ela era descartada e a lista acabava ali até reabrir a página).
    pub more_error: Option<String>,
    pub task: Option<AbortHandle>,
    /// Chip de humor selecionado (Início).
    pub home_params: Option<String>,
    pub sort: LibrarySort,
    /// Período das estatísticas locais (aba Estatísticas).
    pub stats_period: StatsPeriod,
    /// Rolagem programática pendente (modo soak).
    pub scroll_to: Option<f32>,
}

impl PageState {
    fn new(id: u64, route: Route) -> Self {
        Self {
            id,
            route,
            content: None,
            loading: false,
            loading_more: false,
            error: None,
            retry_at: None,
            retries: 0,
            more_error: None,
            task: None,
            home_params: None,
            sort: LibrarySort::default(),
            stats_period: StatsPeriod::default(),
            scroll_to: None,
        }
    }

    pub fn page(&self) -> Option<&Page> {
        match &self.content {
            Some(Content::Page(p)) => Some(p),
            _ => None,
        }
    }

    pub fn page_mut(&mut self) -> Option<&mut Page> {
        match &mut self.content {
            Some(Content::Page(p)) => Some(p),
            _ => None,
        }
    }

    pub fn stats(&self) -> Option<&LocalStats> {
        match &self.content {
            Some(Content::Stats(s)) => Some(s),
            _ => None,
        }
    }

    pub fn search(&self) -> Option<&SearchResults> {
        match &self.content {
            Some(Content::Search(s)) => Some(s),
            _ => None,
        }
    }

    /// Tela assentada para o `--soak`/`--shots`: carregada (ou com erro) e sem
    /// carregamento em andamento. Song Request não tem conteúdo a carregar.
    pub fn settled(&self) -> bool {
        self.route == Route::SongRequest || (!self.loading && !self.loading_more && (self.content.is_some() || self.error.is_some()))
    }

    pub fn needs_load(&self) -> bool {
        self.route != Route::SongRequest && self.content.is_none() && !self.loading && self.error.is_none()
    }

    /// Cancela requisições em andamento desta tela (HTTP é abortado junto).
    pub fn suspend(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
            self.loading = false;
            self.loading_more = false;
        }
    }
}

pub struct Nav {
    pub stack: Vec<PageState>,
    pub pos: usize,
    next_id: u64,
}

impl Nav {
    pub fn new(route: Route) -> Self {
        Self { stack: vec![PageState::new(1, route)], pos: 0, next_id: 2 }
    }

    pub fn current(&self) -> &PageState {
        &self.stack[self.pos]
    }

    pub fn current_mut(&mut self) -> &mut PageState {
        &mut self.stack[self.pos]
    }

    pub fn find_mut(&mut self, id: u64) -> Option<&mut PageState> {
        self.stack.iter_mut().find(|s| s.id == id)
    }

    pub fn can_back(&self) -> bool {
        self.pos > 0
    }

    pub fn can_forward(&self) -> bool {
        self.pos + 1 < self.stack.len()
    }

    /// Abre `route` (se já for a tela atual, não empilha de novo).
    pub fn push(&mut self, route: Route) {
        if self.current().route == route {
            return;
        }
        self.current_mut().suspend();
        self.stack.truncate(self.pos + 1);
        self.stack.push(PageState::new(self.next_id, route));
        self.next_id += 1;
        if self.stack.len() > MAX_STACK {
            self.stack.remove(0);
        }
        self.pos = self.stack.len() - 1;
        self.trim();
    }

    pub fn back(&mut self) -> bool {
        if !self.can_back() {
            return false;
        }
        self.current_mut().suspend();
        self.pos -= 1;
        true
    }

    pub fn forward(&mut self) -> bool {
        if !self.can_forward() {
            return false;
        }
        self.current_mut().suspend();
        self.pos += 1;
        true
    }

    /// Libera o conteúdo de telas distantes (serão recarregadas se revisitadas).
    fn trim(&mut self) {
        let keep_from = self.pos.saturating_sub(KEEP_LOADED_BEHIND);
        for s in &mut self.stack[..keep_from] {
            s.suspend();
            s.content = None;
            s.error = None;
        }
    }

    /// Telas com conteúdo em memória (para métricas/testes).
    pub fn loaded_count(&self) -> usize {
        self.stack.iter().filter(|s| s.content.is_some()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Page, PageKind};

    fn loaded(nav: &mut Nav) {
        nav.current_mut().content = Some(Content::Page(Box::new(Page::empty(PageKind::Feed))));
    }

    #[test]
    fn back_forward_and_truncate() {
        let mut nav = Nav::new(Route::Home);
        nav.push(Route::Explore);
        nav.push(Route::Library(LibraryTab::Albums));
        assert!(nav.back());
        assert_eq!(nav.current().route, Route::Explore);
        assert!(nav.forward());
        assert!(nav.back());
        nav.push(Route::Home);
        assert!(!nav.can_forward(), "navegar a partir do meio descarta o 'avançar'");
        nav.push(Route::Home);
        assert_eq!(nav.stack.len(), 3, "mesma rota não empilha");
    }

    #[test]
    fn memory_is_bounded() {
        let mut nav = Nav::new(Route::Home);
        for i in 0..100 {
            loaded(&mut nav);
            nav.push(Route::Browse(BrowseTarget::new(format!("VL{i}"))));
        }
        assert!(nav.stack.len() <= MAX_STACK);
        assert!(nav.loaded_count() <= KEEP_LOADED_BEHIND + 1, "carregadas: {}", nav.loaded_count());
    }
}
