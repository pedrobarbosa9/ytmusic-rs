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

/// Bloco de memória privada comprometida (agrupado pela base da alocação do
/// `VirtualAlloc`), usado pelo `--soak` para achar o que cresce entre ciclos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateBlock {
    pub base: usize,
    /// Bytes comprometidos dentro da alocação.
    pub committed: usize,
    /// Tamanho total reservado (comprometido + reservado).
    pub reserved: usize,
    /// Tem página de guarda: pilha de thread.
    pub stack: bool,
    /// A base é a de um heap do processo (`GetProcessHeaps`).
    pub heap: bool,
}

/// Decomposição da memória privada (v1.5, investigação do crescimento nativo):
/// heaps do Windows (o padrão, onde Rust, SQLite e o CRT alocam, e os criados por
/// drivers/COM), regiões `VirtualAlloc` fora de heaps (driver de vídeo, WASAPI,
/// pilhas de threads) e páginas privadas de imagens/mapeamentos (cópia na escrita).
#[derive(Debug, Clone, Default)]
pub struct MemoryBreakdown {
    /// Σ comprometido de todos os heaps do processo e quantos são.
    pub heaps_committed: usize,
    pub heap_count: usize,
    /// Σ das regiões `MEM_PRIVATE` comprometidas (inclui os segmentos dos heaps).
    pub private_regions: usize,
    /// Σ das pilhas de threads (regiões com página de guarda).
    pub stacks: usize,
    /// Páginas privadas de DLLs/mapeamentos (`MEM_IMAGE`/`MEM_MAPPED` graváveis).
    pub image_private: usize,
    pub threads: u32,
    pub handles: u32,
    /// Bytes em uso pelo alocador do SQLite (`sqlite3_memory_used`).
    pub sqlite: i64,
    pub blocks: Vec<PrivateBlock>,
}

impl MemoryBreakdown {
    /// Regiões privadas fora dos heaps e das pilhas (driver de vídeo/áudio, COM).
    pub fn outside_heaps(&self) -> usize {
        self.private_regions.saturating_sub(self.heaps_committed).saturating_sub(self.stacks)
    }
}

/// Lê a decomposição da memória do próprio processo (percorre o espaço de
/// endereços com `VirtualQuery`: ~1 ms; só no relatório do soak).
#[cfg(windows)]
pub fn memory_breakdown() -> MemoryBreakdown {
    use std::collections::HashMap;
    use windows_sys::Win32::System::Memory::{
        GetProcessHeaps, HeapSummary, VirtualQuery, HEAP_SUMMARY, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_MAPPED,
        MEM_PRIVATE, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READWRITE, PAGE_WRITECOPY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

    let mut out = MemoryBreakdown::default();
    // SAFETY: buffers de saída do tamanho informado; handles de heap só lidos por HeapSummary.
    let heaps: Vec<usize> = unsafe {
        let n = GetProcessHeaps(0, std::ptr::null_mut()) as usize;
        let mut v = vec![std::ptr::null_mut(); n + 8];
        let got = GetProcessHeaps(v.len() as u32, v.as_mut_ptr()) as usize;
        v.truncate(got.min(v.len()));
        for &h in &v {
            let mut s: HEAP_SUMMARY = std::mem::zeroed();
            s.cb = std::mem::size_of::<HEAP_SUMMARY>() as u32;
            if HeapSummary(h, 0, &mut s) != 0 {
                out.heaps_committed += s.cbCommitted;
            }
        }
        v.into_iter().map(|h| h as usize).collect()
    };
    out.heap_count = heaps.len();

    let mut blocks: HashMap<usize, PrivateBlock> = HashMap::new();
    let mut addr: usize = 0;
    loop {
        // SAFETY: consulta de leitura do próprio espaço de endereços; estrutura de saída do tamanho certo.
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe { VirtualQuery(addr as *const _, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        if n == 0 {
            break;
        }
        let base = mbi.AllocationBase as usize;
        let size = mbi.RegionSize;
        if mbi.Type == MEM_PRIVATE && base != 0 {
            let b = blocks.entry(base).or_insert(PrivateBlock { base, committed: 0, reserved: 0, stack: false, heap: heaps.contains(&base) });
            b.reserved += size;
            if mbi.State == MEM_COMMIT {
                b.committed += size;
                out.private_regions += size;
                if mbi.Protect & PAGE_GUARD != 0 {
                    b.stack = true;
                }
            }
        } else if mbi.State == MEM_COMMIT && (mbi.Type == MEM_IMAGE || mbi.Type == MEM_MAPPED) {
            // Páginas graváveis de imagens/mapeamentos já copiadas contam como privadas.
            let writable = mbi.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0;
            let cow = mbi.Protect & (PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY) != 0;
            if writable && !cow && mbi.Type == MEM_IMAGE {
                out.image_private += size;
            }
        }
        match (mbi.BaseAddress as usize).checked_add(size) {
            Some(next) if next > addr => addr = next,
            _ => break,
        }
    }
    out.stacks = blocks.values().filter(|b| b.stack).map(|b| b.committed).sum();
    let mut list: Vec<PrivateBlock> = blocks.into_values().collect();
    list.sort_by_key(|b| b.base);
    out.blocks = list;

    // SAFETY: pseudo-handle do próprio processo; saída é um u32 local.
    unsafe {
        let mut h = 0u32;
        if GetProcessHandleCount(GetCurrentProcess(), &mut h) != 0 {
            out.handles = h;
        }
    }
    out.threads = thread_count();
    // SAFETY: função sem argumentos do SQLite embutido (contadores internos atômicos).
    out.sqlite = unsafe { rusqlite::ffi::sqlite3_memory_used() };
    out
}

#[cfg(not(windows))]
pub fn memory_breakdown() -> MemoryBreakdown {
    MemoryBreakdown::default()
}

/// Threads vivas do processo (snapshot do Toolhelp).
#[cfg(windows)]
fn thread_count() -> u32 {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
    let pid = std::process::id();
    // SAFETY: snapshot fechado no fim; estrutura com `dwSize` correto.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut n = 0;
        let mut ok = Thread32First(snap, &mut e) != 0;
        while ok {
            if e.th32OwnerProcessID == pid {
                n += 1;
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        n
    }
}

/// Reservas grandes (≥ 64 MB) que já existiam no início do processo, antes da
/// janela e do OpenGL (`mark_startup`, só no `--soak`).
static STARTUP_BIG: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
pub const BIG_RESERVATION: usize = 64 * 1024 * 1024;

/// Anota as reservas grandes do início (chamar antes de criar a janela).
pub fn mark_startup() {
    let big = memory_breakdown().blocks.iter().filter(|b| b.reserved >= BIG_RESERVATION).map(|b| b.base).collect();
    let _ = STARTUP_BIG.set(big);
}

/// A reserva já existia antes da janela? (`None` = início não anotado).
pub fn existed_at_startup(base: usize) -> Option<bool> {
    STARTUP_BIG.get().map(|v| v.contains(&base))
}

/// Driver OpenGL (ICD) carregado no processo, pelo nome da DLL.
pub fn gl_driver() -> Option<&'static str> {
    #[cfg(windows)]
    for name in ["nvoglv64.dll", "atio6axx.dll", "amdxc64.dll", "ig9icd64.dll", "ig75icd64.dll", "igxelpicd64.dll", "opengl32sw.dll"] {
        let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: nome terminado em NUL; só consulta módulos já carregados (sem carregar nada).
        if !unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(w.as_ptr()) }.is_null() {
            return Some(name);
        }
    }
    None
}

/// Blocos privados novos ou que cresceram de `before` para `after`, do maior
/// crescimento para o menor (até `top`): (bloco atual, crescimento em bytes).
pub fn grown_blocks(before: &[PrivateBlock], after: &[PrivateBlock], top: usize) -> Vec<(PrivateBlock, isize)> {
    let mut grown: Vec<(PrivateBlock, isize)> = after
        .iter()
        .filter_map(|b| {
            let old = before.binary_search_by_key(&b.base, |x| x.base).ok().map_or(0, |i| before[i].committed);
            let d = b.committed as isize - old as isize;
            (d > 0).then_some((*b, d))
        })
        .collect();
    grown.sort_by_key(|g| std::cmp::Reverse(g.1));
    grown.truncate(top);
    grown
}
