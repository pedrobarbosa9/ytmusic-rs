//! Motor de áudio nativo.
//!
//! Pipeline:
//! ```text
//! yt-dlp (URL) -> stream.rs (download contínuo por faixas de bytes p/ arquivo temporário)
//!   -> decoder.rs (symphonia, thread dedicada, seek, pré-carga gapless, crossfade opcional)
//!   -> canal limitado de blocos PCM (~3 s)
//!   -> output.rs (fonte rodio no dispositivo escolhido: reamostragem cúbica com estado,
//!      equalizador de 10 bandas, volume log, fade de pausa, limitador suave)
//! ```
//! A saída é desligada após alguns segundos pausado/parado (CPU ~0%).
//!
//! v1.6: velocidade 0,5×–2,0× no passo do reamostrador da saída (o tom
//! acompanha), arquivos do PC (`local.rs`) pelo mesmo pipeline e um anel
//! opcional de PCM pós-EQ para o visualizador (`visualizer.rs`).

pub mod controller;
pub mod decoder;
pub mod engine;
pub mod eq;
pub mod local;
pub mod output;
pub mod queue;
pub mod resample;
pub mod resolver;
pub mod stream;
pub mod visualizer;

pub use engine::PlaybackState;
