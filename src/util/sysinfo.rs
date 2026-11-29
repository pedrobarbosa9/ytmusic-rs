//! Métricas de memória do próprio processo (usadas pelo modo `--soak`).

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
