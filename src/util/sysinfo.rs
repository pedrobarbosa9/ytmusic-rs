//! Métricas de memória do próprio processo (usadas pelo modo `--soak`).
//!
//! [`CountingAlloc`] mede o heap vivo do Rust (2 atômicos por alocação):
//! separa vazamento nas estruturas do app de fragmentação/memória nativa
//! (driver de vídeo, WASAPI, WebView), que só aparecem nos bytes privados.

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Alocador real por baixo do contador: o heap do sistema (padrão) ou mimalloc
/// (recurso `mimalloc`, opcional). No `--soak` da fase 4 o mimalloc elevou o
/// privado estável de ~120 MB para ~200 MB, então ficou fora do padrão.
#[cfg(feature = "mimalloc")]
const INNER: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(not(feature = "mimalloc"))]
const INNER: std::alloc::System = std::alloc::System;

/// Nome do alocador em uso (vai no relatório do soak).
pub const ALLOCATOR: &str = if cfg!(feature = "mimalloc") { "mimalloc" } else { "sistema (HeapAlloc)" };

pub struct CountingAlloc;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delega tudo ao alocador interno; só contabiliza tamanhos.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { INNER.alloc(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { INNER.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { INNER.alloc_zeroed(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { INNER.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
            LIVE_BYTES.fetch_add(new_size, Ordering::Relaxed);
        }
        p
    }
}

/// Bytes alocados pelo Rust e ainda não liberados.
pub fn rust_heap_bytes() -> usize {
    LIVE_BYTES.load(Ordering::Relaxed)
}

/// Heap padrão do processo (onde o `System` do Rust aloca): (alocado, comprometido).
/// Comprometido ≫ alocado e crescendo com o heap vivo estável = fragmentação.
#[cfg(windows)]
pub fn process_heap() -> (usize, usize) {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapSummary, HEAP_SUMMARY};
    // SAFETY: estrutura zerada com `cb` correto; heap padrão do próprio processo.
    unsafe {
        let mut s: HEAP_SUMMARY = std::mem::zeroed();
        s.cb = std::mem::size_of::<HEAP_SUMMARY>() as u32;
        if HeapSummary(GetProcessHeap(), 0, &mut s) == 0 {
            return (0, 0);
        }
        (s.cbAllocated, s.cbCommitted)
    }
}

#[cfg(not(windows))]
pub fn process_heap() -> (usize, usize) {
    (0, 0)
}

/// Junta os blocos livres do heap padrão e devolve ao sistema as páginas livres
/// grandes (`HeapCompact`). Chamado em momentos ociosos (troca de faixa, bandeja):
/// o heap do Windows mantém comprometidas as páginas liberadas por alocações
/// grandes e transitórias (JSON da InnerTube, capas, blocos de áudio).
pub fn compact_heap() {
    #[cfg(windows)]
    // SAFETY: heap padrão do próprio processo; flags 0 (serializado).
    unsafe {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        HeapCompact(GetProcessHeap(), 0);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemory {
    /// Working set (o que o Gerenciador de Tarefas mostra por padrão).
    pub working_set: u64,
    /// Bytes privados comprometidos (cresce com vazamentos de heap).
    pub private: u64,
}

#[cfg(windows)]
pub fn process_memory() -> ProcessMemory {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: estrutura inicializada com zeros e tamanho correto; pseudo-handle do próprio processo.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) == 0 {
            return ProcessMemory::default();
        }
        ProcessMemory { working_set: c.WorkingSetSize as u64, private: c.PagefileUsage as u64 }
    }
}

#[cfg(not(windows))]
pub fn process_memory() -> ProcessMemory {
    ProcessMemory::default()
}

/// Tempo de CPU (usuário + kernel) consumido pelo processo até agora.
#[cfg(windows)]
pub fn process_cpu_time() -> std::time::Duration {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    // SAFETY: quatro FILETIME de saída válidos; pseudo-handle do próprio processo.
    unsafe {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) == 0 {
            return std::time::Duration::ZERO;
        }
        // Unidades de 100 ns.
        std::time::Duration::from_nanos((ft(k) + ft(u)) * 100)
    }
}

#[cfg(not(windows))]
pub fn process_cpu_time() -> std::time::Duration {
    std::time::Duration::ZERO
}
