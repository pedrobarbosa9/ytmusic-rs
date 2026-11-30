//! Modo `--soak N`: navega sozinho por N ciclos (Início, Explorar, paradas,
//! gêneros, busca + filtros, artista, álbum, playlist, voltar...) e, desde a
//! fase 3, toca uma faixa (volume 0) para exercitar fila/rádio, chips e as abas
//! A seguir/Letras/Relacionados, além de Downloads e Configurações. Registra a
//! memória do processo a cada ciclo para provar ausência de vazamentos.
//! O relatório vai para `%LOCALAPPDATA%\ytmusic-rs\soak-report.txt`.

use std::time::{Duration, Instant};

use crate::util::sysinfo::{process_memory, ProcessMemory};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Home,
    Scroll(f32),
    Explore,
    Charts,
    Moods,
    FirstCategory,
    Search,
    FilterSongs,
    FilterAlbums,
    SearchAll,
    TopResult,
    FirstAlbum,
    FirstPlaylist,
    Back,
    /// Toca a primeira música da busca (rádio da faixa, volume 0).
    PlaySong,
    Panel(SoakTab),
    /// Segundo chip de refinamento da fila.
    QueueChip,
    Downloads,
    /// v1.3: Biblioteca › Estatísticas (consultas no SQLite local).
    Stats,
    OpenSettings,
    CloseDialog,
    /// Para a reprodução no fim do ciclo.
    Stop,
    /// Esconde na bandeja com a música tocando e mede frames/CPU (fase 4).
    Tray,
    /// Liga e desliga o mini-player.
    Mini(bool),
    /// v1.1.1: pedidos sintéticos do Nightbot (4 faixas da fila com "Pedido por @soak").
    NightbotRequests,
    /// v1.1.1: 6× "Próxima" sem pausa no meio dos pedidos (skip rápido).
    RapidSkip,
    /// v1.1.1: grava 3 faixas no pool comunitário e abre o diálogo do pool.
    NightbotPool,
    /// v1.1.1: tira os pedidos pendentes e esvazia o pool.
    NightbotClear,
    /// v1.1.1: aplica o preset `i` (0 = padrão, 1 = OLED, 2 = Meia-Noite, 3 = Alto Contraste).
    Theme(usize),
    /// v1.1.1: 12 trocas de tema no mesmo frame e volta ao tema salvo.
    ThemeBurst,
}

/// Tempo oculto na bandeja em cada ciclo.
pub const TRAY_HIDDEN: Duration = Duration::from_secs(15);

/// Medição de um período oculto na bandeja.
#[derive(Debug, Clone, Copy, Default)]
pub struct TrayStats {
    pub hidden_secs: f32,
    /// Frames desenhados enquanto oculta (esperado: 0).
    pub frames: u64,
    /// CPU do processo (% de um núcleo) enquanto oculta.
    pub cpu_pct: f32,
    /// Quanto a música andou (prova que continuou tocando).
    pub played_secs: f32,
    pub ws_hidden: u64,
    pub private_hidden: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SoakTab {
    Queue,
    Lyrics,
    Related,
}

const CYCLE: &[Step] = &[
    Step::Home,
    Step::Scroll(1500.0),
    Step::Scroll(3500.0),
    Step::Explore,
    Step::Scroll(1800.0),
    Step::Charts,
    Step::Moods,
    Step::FirstCategory,
    Step::Scroll(2000.0),
    Step::Search,
    Step::FilterSongs,
    Step::PlaySong,
    Step::Panel(SoakTab::Queue),
    Step::QueueChip,
    Step::NightbotRequests,
    Step::RapidSkip,
    Step::NightbotPool,
    Step::CloseDialog,
    Step::NightbotClear,
    Step::Theme(1),
    Step::Theme(2),
    Step::Theme(3),
    Step::ThemeBurst,
    Step::Panel(SoakTab::Lyrics),
    Step::Panel(SoakTab::Related),
    Step::Tray,
    Step::Mini(true),
    Step::Mini(false),
    Step::Scroll(2500.0),
    Step::FilterAlbums,
    Step::SearchAll,
    Step::TopResult,
    Step::Scroll(1500.0),
    Step::FirstAlbum,
    Step::Back,
    Step::FirstPlaylist,
    Step::Scroll(3000.0),
    Step::Back,
    Step::Back,
    Step::Back,
    Step::Downloads,
    Step::Stats,
    Step::OpenSettings,
    Step::CloseDialog,
    Step::Panel(SoakTab::Queue),
    Step::Stop,
];

/// Tempo para miniaturas visíveis carregarem antes do próximo passo.
const SETTLE: Duration = Duration::from_millis(1500);
const STEP_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub mem: ProcessMemory,
    /// Heap vivo do Rust (alocador contador).
    pub rust_heap: usize,
    /// Heap padrão do processo: (alocado, comprometido).
    pub process_heap: (usize, usize),
    /// Comprometido logo depois de um `HeapCompact`.
    pub compacted: usize,
    pub textures: usize,
    pub pending_thumbs: usize,
    pub loaded_pages: usize,
    pub covers_disk_kb: u64,
    /// Lado do atlas de fontes do egui (largura x altura em px).
    pub font_atlas: [usize; 2],
    /// Evidências das telas da fase 3 neste ciclo.
    pub seen: Seen,
}

/// O que as etapas da fase 3 de fato alcançaram durante o ciclo.
#[derive(Debug, Clone, Copy, Default)]
pub struct Seen {
    pub played: bool,
    pub queue_len: usize,
    pub chips: usize,
    pub chip_applied: bool,
    pub lyrics: bool,
    pub lyrics_synced: bool,
    pub related_sections: usize,
    pub downloads: bool,
    /// v1.3: faixas no histórico local da aba Estatísticas.
    pub stats_history: usize,
    pub settings: bool,
    pub mini: bool,
    pub tray: Option<TrayStats>,
    /// Máximo de pedidos do Nightbot na fila ao mesmo tempo.
    pub nb_requests: usize,
    /// "Próxima" disparados no skip rápido.
    pub nb_skips: u32,
    /// Músicas vistas no pool antes da limpeza / pool vazio depois.
    pub pool_seen: usize,
    pub pool_cleared: bool,
    /// Trocas de tema.
    pub themes: u32,
}

pub struct Soak {
    cycles: u32,
    cycle: u32,
    step: usize,
    issued_at: Option<Instant>,
    ready_since: Option<Instant>,
    samples: Vec<Sample>,
    lines: Vec<String>,
    pub finished: bool,
}

impl Soak {
    pub fn new(cycles: u32) -> Self {
        Self {
            cycles: cycles.max(2),
            cycle: 0,
            step: 0,
            issued_at: None,
            ready_since: None,
            samples: Vec::new(),
            lines: vec![format!(
                "soak: {} ciclos de {} passos | alocador {}",
                cycles.max(2),
                CYCLE.len(),
                crate::util::sysinfo::ALLOCATOR
            )],
            finished: false,
        }
    }

    /// Chamado a cada frame. `page_ready` = tela atual terminou de carregar.
    /// Retorna o próximo passo quando for a hora de executá-lo.
    pub fn tick(&mut self, page_ready: bool, sample: impl FnOnce() -> Sample) -> Option<Step> {
        if self.finished {
            return None;
        }
        let now = Instant::now();
        if let Some(t) = self.issued_at {
            let timed_out = now.duration_since(t) > STEP_TIMEOUT;
            if !page_ready && !timed_out {
                self.ready_since = None;
                return None;
            }
            let since = *self.ready_since.get_or_insert(now);
            if now.duration_since(since) < SETTLE && !timed_out {
                return None;
            }
            if timed_out {
                self.lines.push(format!("  passo {:?} excedeu {:?}", CYCLE[self.step.saturating_sub(1)], STEP_TIMEOUT));
            }
        }
        if self.step == CYCLE.len() {
            self.end_cycle(sample());
            if self.finished {
                return None;
            }
        }
        let s = CYCLE[self.step];
        self.step += 1;
        self.issued_at = Some(now);
        self.ready_since = None;
        Some(s)
    }

    fn end_cycle(&mut self, s: Sample) {
        self.cycle += 1;
        self.step = 0;
        self.lines.push(format!(
            "ciclo {:>2}: WS {:>6.1} MB | privado {:>6.1} MB | heap Rust {:>5.1} MB | heap proc. {:>5.1}/{:>5.1} MB (compactado {:>5.1}) | texturas {:>3} | downloads pendentes {:>2} | telas carregadas {:>2} | capas em disco {:>6} KB | atlas {}x{}",
            self.cycle,
            s.mem.working_set as f64 / 1048576.0,
            s.mem.private as f64 / 1048576.0,
            s.rust_heap as f64 / 1048576.0,
            s.process_heap.0 as f64 / 1048576.0,
            s.process_heap.1 as f64 / 1048576.0,
            s.compacted as f64 / 1048576.0,
            s.textures,
            s.pending_thumbs,
            s.loaded_pages,
            s.covers_disk_kb,
            s.font_atlas[0],
            s.font_atlas[1]
        ));
        let v = s.seen;
        self.lines.push(format!(
            "          tocou {} | fila {} | chips {} (aplicado {}) | letra {} (sincronizada {}) | relacionados {} seções | downloads {} | estatísticas {} faixas | configurações {}",
            v.played, v.queue_len, v.chips, v.chip_applied, v.lyrics, v.lyrics_synced, v.related_sections, v.downloads, v.stats_history, v.settings
        ));
        self.lines.push(format!(
            "          nightbot: pedidos na fila {} | skips rápidos {} | pool {} → limpo {} | trocas de tema {}",
            v.nb_requests, v.nb_skips, v.pool_seen, v.pool_cleared, v.themes
        ));
        if let Some(t) = v.tray {
            self.lines.push(format!(
                "          bandeja: {:.1} s oculta | frames {} | CPU {:.2}% | música andou {:.1} s | WS oculto {:.1} MB | privado {:.1} MB | mini-player {}",
                t.hidden_secs,
                t.frames,
                t.cpu_pct,
                t.played_secs,
                t.ws_hidden as f64 / 1048576.0,
                t.private_hidden as f64 / 1048576.0,
                v.mini
            ));
        }
        tracing::info!("{}", self.lines.last().expect("linha"));
        self.samples.push(s);
        if self.cycle >= self.cycles {
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.finished = true;
        // O 1º ciclo aquece caches (fontes, pools, atlas); a tendência vem dos seguintes.
        if let (Some(first), Some(last)) = (self.samples.get(1), self.samples.last()) {
            let n = (self.samples.len() - 2).max(1) as f64;
            let ws = (last.mem.working_set as f64 - first.mem.working_set as f64) / 1048576.0;
            let pv = (last.mem.private as f64 - first.mem.private as f64) / 1048576.0;
            let hp = (last.rust_heap as f64 - first.rust_heap as f64) / 1048576.0;
            self.lines.push(format!(
                "variação do ciclo 2 ao {}: WS {ws:+.1} MB ({:+.2} MB/ciclo), privado {pv:+.1} MB ({:+.2} MB/ciclo), heap Rust {hp:+.1} MB ({:+.2} MB/ciclo)",
                self.samples.len(),
                ws / n,
                pv / n,
                hp / n
            ));
        }
        let report = self.lines.join("\n");
        let path = crate::cache::paths::cache_dir().join("soak-report.txt");
        let _ = std::fs::write(&path, &report);
        tracing::info!("relatório de soak em {}", path.display());
    }
}

pub fn sample_now(
    textures: usize,
    pending: usize,
    loaded_pages: usize,
    covers_bytes: u64,
    font_atlas: [usize; 2],
    seen: Seen,
) -> Sample {
    let process_heap = crate::util::sysinfo::process_heap();
    crate::util::sysinfo::compact_heap();
    let compacted = crate::util::sysinfo::process_heap().1;
    Sample {
        seen,
        rust_heap: crate::util::sysinfo::rust_heap_bytes(),
        process_heap,
        compacted,
        font_atlas,
        mem: process_memory(),
        textures,
        pending_thumbs: pending,
        loaded_pages,
        covers_disk_kb: covers_bytes / 1024,
    }
}
