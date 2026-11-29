//! Motor de áudio nativo.
//!
//! Pipeline:
//! ```text
//! yt-dlp (URL) -> stream.rs (download HTTP por faixas de bytes p/ arquivo temporário)
//!   -> decoder.rs (symphonia AAC/M4A, thread dedicada, seek, pré-carga gapless)
//!   -> canal limitado de blocos PCM (~3 s)
//!   -> output.rs (fonte rodio: reamostragem com estado, volume log, fade de pausa)
//! ```
//! A saída é desligada após alguns segundos pausado/parado (CPU ~0%).

pub mod controller;
pub mod decoder;
pub mod engine;
pub mod output;
pub mod queue;
pub mod resolver;
pub mod stream;

pub use engine::PlaybackState;
