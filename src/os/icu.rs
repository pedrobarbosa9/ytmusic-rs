//! Transliterador ICU que o Windows 10/11 traz em `System32\icu.dll` (v2.1.0): pinyin do
//! chinês e romanização do hindi e parentes. Nada empacotado nem baixado; a DLL só é carregada no primeiro uso e, se faltar
//! (Windows 10 antigo), a função devolve `None`.

/// `Any-Latin` de cada linha (pinyin com tons para chinês). `None` = ICU indisponível.
#[cfg(not(windows))]
pub fn to_latin(_lines: &[&str]) -> Option<Vec<String>> {
    None
}

/// `Any-Latin` de cada linha (pinyin com tons para chinês). `None` = ICU indisponível.
#[cfg(windows)]
pub fn to_latin(lines: &[&str]) -> Option<Vec<String>> {
    let icu = imp::Icu::load()?;
    let t = icu.open("Any-Latin; NFC")?;
    lines.iter().map(|l| t.run(l)).collect()
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

    type Open = unsafe extern "C" fn(*const u16, i32, i32, *const u16, i32, *mut c_void, *mut i32) -> *mut c_void;
    type Trans = unsafe extern "C" fn(*const c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut i32);
    type Close = unsafe extern "C" fn(*mut c_void);

    pub struct Icu {
        dll: HMODULE,
        open: Open,
        trans: Trans,
        close: Close,
    }

    impl Icu {
        pub fn load() -> Option<Self> {
            let name: Vec<u16> = "icu.dll\0".encode_utf16().collect();
            // SAFETY: nome terminado em zero; só o System32 é procurado. As assinaturas
            // são as de `utrans.h` (API C estável do ICU que o Windows exporta sem sufixo).
            unsafe {
                let dll = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if dll.is_null() {
                    return None;
                }
                let open = GetProcAddress(dll, c"utrans_openU".as_ptr().cast());
                let trans = GetProcAddress(dll, c"utrans_transUChars".as_ptr().cast());
                let close = GetProcAddress(dll, c"utrans_close".as_ptr().cast());
                let (Some(open), Some(trans), Some(close)) = (open, trans, close) else {
                    FreeLibrary(dll);
                    return None;
                };
                Some(Self {
                    dll,
                    open: std::mem::transmute::<unsafe extern "system" fn() -> isize, Open>(open),
                    trans: std::mem::transmute::<unsafe extern "system" fn() -> isize, Trans>(trans),
                    close: std::mem::transmute::<unsafe extern "system" fn() -> isize, Close>(close),
                })
            }
        }

        pub fn open(&self, id: &str) -> Option<Transliterator<'_>> {
            let id: Vec<u16> = id.encode_utf16().collect();
            let mut err = 0;
            // SAFETY: id com o comprimento informado; sem regras nem `UParseError`.
            let h = unsafe { (self.open)(id.as_ptr(), id.len() as i32, 0, std::ptr::null(), 0, std::ptr::null_mut(), &mut err) };
            (err <= 0 && !h.is_null()).then_some(Transliterator { icu: self, h })
        }
    }

    impl Drop for Icu {
        fn drop(&mut self) {
            // SAFETY: carregada em `load`; nenhum `Transliterator` sobrevive (empresta `self`).
            unsafe { FreeLibrary(self.dll) };
        }
    }

    pub struct Transliterator<'a> {
        icu: &'a Icu,
        h: *mut c_void,
    }

    impl Transliterator<'_> {
        /// Uma linha (até 2000 unidades UTF-16); o resultado cabe em 8× a entrada.
        pub fn run(&self, text: &str) -> Option<String> {
            let mut buf: Vec<u16> = text.encode_utf16().take(2000).collect();
            let mut len = buf.len() as i32;
            let mut limit = len;
            buf.resize(buf.len() * 8 + 64, 0);
            let cap = buf.len() as i32;
            let mut err = 0;
            // SAFETY: `buf` tem `cap` unidades e `len` delas são o texto; o ICU nunca
            // escreve além de `cap` (devolve erro de estouro).
            unsafe { (self.icu.trans)(self.h, buf.as_mut_ptr(), &mut len, cap, 0, &mut limit, &mut err) };
            let out = buf.get(..usize::try_from(len).ok()?)?;
            (err <= 0).then(|| String::from_utf16_lossy(out))
        }
    }

    impl Drop for Transliterator<'_> {
        fn drop(&mut self) {
            // SAFETY: aberto em `Icu::open`, fechado uma vez.
            unsafe { (self.icu.close)(self.h) };
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// Chinês vira pinyin e o latino passa intacto (o Windows desta máquina tem o ICU).
    #[test]
    fn v210_windows_icu_pinyin() {
        let Some(got) = super::to_latin(&["今天的天气很好", "Oh baby", ""]) else {
            eprintln!("sem icu.dll: plano B indisponível");
            return;
        };
        assert_eq!(got[0].replace(' ', ""), "jīntiāndetiānqìhěnhǎo");
        assert_eq!((got[1].as_str(), got[2].as_str()), ("Oh baby", ""));
        assert!(super::to_latin(&[&"月".repeat(5000)]).is_some(), "linha enorme é cortada, não estoura");
    }
}
