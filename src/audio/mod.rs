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

pub mod controller;
pub mod decoder;
pub mod engine;
pub mod eq;
pub mod output;
pub mod queue;
pub mod resample;
pub mod resolver;
pub mod stream;

pub use engine::PlaybackState;
