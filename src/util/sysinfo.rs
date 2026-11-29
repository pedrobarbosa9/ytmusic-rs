//! Métricas de memória do próprio processo (usadas pelo modo `--soak`).
//!
//! [`CountingAlloc`] mede o heap vivo do Rust (2 atômicos por alocação):
//! separa vazamento nas estruturas do app de fragmentação/memória nativa
//! (driver de vídeo, WASAPI, WebView), que só aparecem nos bytes privados.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct CountingAlloc;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delega tudo ao alocador do sistema; só contabiliza tamanhos.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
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
