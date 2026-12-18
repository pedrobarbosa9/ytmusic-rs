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
    /// v1.6: abre/fecha a tela Tocando agora (capa grande + letra).
    NowPlaying(bool),
    /// v1.6: liga/desliga o visualizador (só nesta execução, não salvo).
    Visualizer(bool),
    /// v1.6: velocidade de reprodução (o passo do reamostrador muda).
    Speed(f32),
    /// v1.6: abre (com uma busca) e fecha a paleta de comandos.
    Palette(bool),
    /// v2.1.0: estilo da letra e romanização (só nesta execução, não salvos).
    Lyrics(crate::models::LyricsStyle, bool),
    /// v2.1.0 (`--soak N video`): toca um clipe oficial com o vídeo na tela Tocando agora
    /// por [`VIDEO_WATCH`], com um seek no meio; `false` desliga o recurso.
    Video(bool),
}

/// Quanto o passo `Video(true)` assiste, contado do 1º quadro.
pub const VIDEO_WATCH: Duration = Duration::from_secs(45);
/// Aquecimento antes da 1ª medição de memória do vídeo.
pub const VIDEO_WARMUP: Duration = Duration::from_secs(10);
/// Clipes oficiais usados (16:9, com 1080p). v2.1.1: o `HgzGwKwLmgM` foi bloqueado no YouTube.
pub const VIDEO_IDS: [&str; 3] = ["fJ9rUzIMcZQ", "9bZkp7q19f0", "f4Mc-NYPHaQ"];

/// v2.1.0: o que o modo vídeo fez no ciclo.
#[derive(Debug, Clone, Copy, Default)]
pub struct VideoSeen {
    /// Contadores da thread ([`crate::video::Stats`]) no fim da observação.
    pub stats: crate::video::Stats,
    /// Texturas `video` criadas enquanto assistia (esperado: 1) e o máximo ao mesmo tempo.
    pub textures: u32,
    pub at_once: u32,
    /// Privado do processo depois do aquecimento e no fim; heap vivo do Rust idem.
    pub private: [u64; 2],
    pub rust_heap: [usize; 2],
    /// CPU do processo entre as duas medições (% de um núcleo) e quadros da janela/s.
    pub cpu_pct: f32,
    pub window_fps: f32,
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
    /// `IsWindowVisible` com a janela oculta (cloak = verdadeiro; `SW_HIDE` = falso).
    pub visible_hidden: bool,
    /// Posição normal (`GetWindowPlacement`) igual antes de ocultar e depois de reabrir.
    pub rect_kept: bool,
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
    Step::Theme(4),
    Step::ThemeBurst,
    Step::Panel(SoakTab::Lyrics),
    Step::NowPlaying(true),
    Step::Lyrics(crate::models::LyricsStyle::AppleMusic, true),
    Step::Lyrics(crate::models::LyricsStyle::LyricGlow, true),
    Step::Lyrics(crate::models::LyricsStyle::Burn, true),
    Step::Lyrics(crate::models::LyricsStyle::Spotlight, true),
    Step::Lyrics(crate::models::LyricsStyle::Classic, false),
    Step::Visualizer(true),
    Step::Speed(1.5),
    Step::Palette(true),
    Step::Palette(false),
    Step::Speed(1.0),
    Step::Visualizer(false),
    Step::NowPlaying(false),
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

#[derive(Debug, Clone)]
pub struct Sample {
    pub mem: ProcessMemory,
    /// v1.5: heaps × regiões fora dos heaps × pilhas × SQLite (origem do privado).
    pub detail: crate::util::sysinfo::MemoryBreakdown,
    /// Heap vivo do Rust (alocador contador).
    pub rust_heap: usize,
    /// Heap padrão do processo: (alocado, comprometido).
    pub process_heap: (usize, usize),
    /// Comprometido logo depois de um `HeapCompact`.
    pub compacted: usize,
    pub textures: usize,
    pub pending_thumbs: usize,
    /// v2.1.2: pré-busca de capas e tempo até a capa aparecer, desde o início.
    pub covers: crate::ui::thumbs::ThumbStats,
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
    /// v1.6: tela Tocando agora aberta, paleta aberta, visualizador com barras.
    pub now_playing: bool,
    pub palette: bool,
    pub visualizer: bool,
    /// v1.6: máximo de texturas de capa residentes no fim de um frame (depois do
    /// despejo do LRU) no ciclo — teto 80, salvo se mais que isso estiver visível.
    pub max_textures: usize,
    /// v2.1.0: threads de vídeo criadas até agora (0 com o recurso desligado).
    pub video_threads: u64,
    pub video: Option<VideoSeen>,
}

pub struct Soak {
    /// Passos de um ciclo (o vídeo entra só em `--soak N video`).
    steps: Vec<Step>,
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
    pub fn new(cycles: u32, video: bool) -> Self {
        let mut steps = CYCLE.to_vec();
        if video {
            // O vídeo começa na tela Tocando agora e continua ligado na bandeja.
            let close = steps.iter().position(|s| *s == Step::NowPlaying(false)).expect("passo");
            steps.splice(close..close + 1, [Step::Video(true), Step::Tray, Step::Video(false), Step::NowPlaying(false)]);
            let tray = steps.iter().rposition(|s| *s == Step::Tray).expect("passo");
            steps.remove(tray);
        }
        Self {
            cycles: cycles.max(2),
            cycle: 0,
            step: 0,
            issued_at: None,
            ready_since: None,
            samples: Vec::new(),
            lines: vec![format!(
                "soak: {} ciclos de {} passos | alocador {} | vídeo {}",
                cycles.max(2),
                steps.len(),
                crate::util::sysinfo::ALLOCATOR,
                if video { "ligado" } else { "desligado" }
            )],
            steps,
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
            let current = self.steps[self.step.saturating_sub(1)];
            let limit = if current == Step::Video(true) { VIDEO_WATCH * 3 } else { STEP_TIMEOUT };
            let timed_out = now.duration_since(t) > limit;
            if !page_ready && !timed_out {
                self.ready_since = None;
                return None;
            }
            let since = *self.ready_since.get_or_insert(now);
            if now.duration_since(since) < SETTLE && !timed_out {
                return None;
            }
            if timed_out {
                self.lines.push(format!("  passo {current:?} excedeu {limit:?}"));
            }
        }
        if self.step == self.steps.len() {
            self.end_cycle(sample());
            if self.finished {
                return None;
            }
        }
        let s = self.steps[self.step];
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
        let sizes = crate::ui::theme::sizes_used();
        self.lines.push(format!(
            "          v1.6: tocando agora {} | paleta {} | visualizador {} | tamanhos de fonte usados {sizes}/9{} | texturas máx. {}/{}{}",
            v.now_playing,
            v.palette,
            v.visualizer,
            if sizes <= 9 { "" } else { " ACIMA DO TETO" },
            v.max_textures,
            crate::ui::thumbs::MAX_TEXTURES,
            if v.max_textures <= crate::ui::thumbs::MAX_TEXTURES { "" } else { " ACIMA DO TETO" }
        ));
        let mib = |b: u64| b as f64 / 1048576.0;
        let c = s.covers;
        self.lines.push(format!(
            "          v2.1.2: capas prontas ao aparecer {} | esperaram {} (média {:.0} ms, pior {:.0} ms) | decodificadas na RAM {:.1} MB (teto {:.0})",
            c.instant,
            c.waited,
            c.wait.as_secs_f64() * 1000.0 / c.waited.max(1) as f64,
            c.worst.as_secs_f64() * 1000.0,
            mib(c.decoded as u64),
            mib(crate::ui::thumbs::MAX_DECODED as u64),
        ));
        self.lines.push(match v.video {
            None => format!("          v2.1.0: vídeo desligado | threads de vídeo criadas {}{}", v.video_threads, if v.video_threads == 0 { "" } else { " (ESPERADO 0)" }),
            Some(w) => format!(
                "          v2.1.0: vídeo {} | quadros {} (descartados {}) | segmentos {} ({:.1} MB) | seeks {} | texturas criadas {} (máx. ao mesmo tempo {}) | privado {:.1} → {:.1} MB | heap Rust {:.1} → {:.1} MB | CPU {:.1}% de um núcleo | janela {:.1} qps",
                if w.stats.hardware { "pela GPU" } else { "em software" },
                w.stats.shown,
                w.stats.skipped,
                w.stats.segments,
                mib(w.stats.bytes),
                w.stats.seeks,
                w.textures,
                w.at_once,
                mib(w.private[0]),
                mib(w.private[1]),
                mib(w.rust_heap[0] as u64),
                mib(w.rust_heap[1] as u64),
                w.cpu_pct,
                w.window_fps
            ),
        });
        if let Some(t) = v.tray {
            self.lines.push(format!(
                "          bandeja: {:.1} s oculta | frames {} | CPU {:.2}% | música andou {:.1} s | WS oculto {:.1} MB | privado {:.1} MB | visível p/ o SO {} | posição mantida {} | mini-player {}",
                t.hidden_secs,
                t.frames,
                t.cpu_pct,
                t.played_secs,
                t.ws_hidden as f64 / 1048576.0,
                t.private_hidden as f64 / 1048576.0,
                t.visible_hidden,
                t.rect_kept,
                v.mini
            ));
        }
        let mb = |b: usize| b as f64 / 1048576.0;
        let d = &s.detail;
        self.lines.push(format!(
            "          memória: heaps {} = {:.1} MB | fora dos heaps {:.1} MB | pilhas {:.1} MB ({} threads) | DLLs graváveis {:.1} MB | SQLite {:.1} MB | handles {}",
            d.heap_count,
            mb(d.heaps_committed),
            mb(d.outside_heaps()),
            mb(d.stacks),
            d.threads,
            mb(d.image_private),
            d.sqlite as f64 / 1048576.0,
            d.handles
        ));
        if self.samples.is_empty() {
            // Reservas grandes: quem existia antes da janela × quem veio com ela (driver).
            let big: Vec<String> = d
                .blocks
                .iter()
                .filter(|b| b.reserved >= crate::util::sysinfo::BIG_RESERVATION)
                .map(|b| {
                    let when = match crate::util::sysinfo::existed_at_startup(b.base) {
                        Some(true) => "antes da janela",
                        Some(false) => "criada depois da janela/OpenGL",
                        None => "origem não anotada",
                    };
                    format!("{} MB reservados ({} MB comprometidos), {when}", b.reserved >> 20, b.committed >> 20)
                })
                .collect();
            self.lines.push(format!(
                "          reservas grandes: {} | driver OpenGL carregado: {}",
                if big.is_empty() { "nenhuma".to_owned() } else { big.join("; ") },
                crate::util::sysinfo::gl_driver().unwrap_or("não identificado")
            ));
        }
        if let Some(prev) = self.samples.last() {
            let grown = crate::util::sysinfo::grown_blocks(&prev.detail.blocks, &d.blocks, 6);
            let list: Vec<String> = grown
                .iter()
                .map(|(b, g)| {
                    let kind = if b.heap { "heap" } else if b.stack { "pilha" } else { "virtual" };
                    format!("+{} KB {kind} (comprometido {} KB de {} KB)", g / 1024, b.committed / 1024, b.reserved / 1024)
                })
                .collect();
            self.lines.push(format!("          cresceu desde o ciclo anterior: {}", if list.is_empty() { "nada".to_owned() } else { list.join(" | ") }));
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
            let mb = |a: usize, b: usize| (b as f64 - a as f64) / 1048576.0 / n;
            let (a, b) = (&first.detail, &last.detail);
            self.lines.push(format!(
                "por ciclo (MB): heaps {:+.2} | fora dos heaps {:+.2} | pilhas {:+.2} | DLLs graváveis {:+.2} | SQLite {:+.2} | threads {:+} | handles {:+}",
                mb(a.heaps_committed, b.heaps_committed),
                mb(a.outside_heaps(), b.outside_heaps()),
                mb(a.stacks, b.stacks),
                mb(a.image_private, b.image_private),
                (b.sqlite - a.sqlite) as f64 / 1048576.0 / n,
                b.threads as i64 - a.threads as i64,
                b.handles as i64 - a.handles as i64
            ));
        }
        let report = self.lines.join("\n");
        let path = crate::cache::paths::cache_dir().join("soak-report.txt");
        let _ = std::fs::write(&path, &report);
        tracing::info!("relatório de soak em {}", path.display());
    }
}

pub fn sample_now(
    covers: crate::ui::thumbs::ThumbStats,
    loaded_pages: usize,
    covers_bytes: u64,
    font_atlas: [usize; 2],
    seen: Seen,
) -> Sample {
    let process_heap = crate::util::sysinfo::process_heap();
    crate::util::sysinfo::compact_heap();
    let compacted = crate::util::sysinfo::process_heap().1;
    Sample {
        detail: crate::util::sysinfo::memory_breakdown(),
        seen,
        rust_heap: crate::util::sysinfo::rust_heap_bytes(),
        process_heap,
        compacted,
        font_atlas,
        mem: process_memory(),
        textures: covers.textures,
        pending_thumbs: covers.pending,
        covers,
        loaded_pages,
        covers_disk_kb: covers_bytes / 1024,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O modo `video` troca a ordem (a bandeja é medida com o vídeo ligado) sem perder passo
    /// nenhum do ciclo normal, e o normal nunca liga o vídeo.
    #[test]
    fn v210_soak_video_cycle() {
        let plain = Soak::new(5, false);
        assert_eq!(plain.steps, CYCLE);
        assert!(!plain.steps.iter().any(|s| matches!(s, Step::Video(_))));
        let video = Soak::new(5, true);
        assert_eq!(video.steps.len(), CYCLE.len() + 2);
        let at = |s: Step| video.steps.iter().position(|x| *x == s).unwrap();
        assert!(at(Step::NowPlaying(true)) < at(Step::Video(true)) && at(Step::Video(true)) < at(Step::Tray));
        assert!(at(Step::Tray) < at(Step::Video(false)) && at(Step::Video(false)) < at(Step::NowPlaying(false)));
        assert_eq!(video.steps.iter().filter(|s| **s == Step::Tray).count(), 1);
        for s in CYCLE {
            assert!(video.steps.contains(s), "{s:?}");
        }
        assert!(VIDEO_IDS.iter().all(|id| crate::util::validate::is_video_id(id)));
    }
}
