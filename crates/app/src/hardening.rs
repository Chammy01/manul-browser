//! Process hardening applied before anything else runs (v0.1.9 L6).

use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

/// Limit the DLL search path of this process to System32 and the application
/// directory, so a DLL planted in the current directory or on `PATH` is never
/// picked up by a bare-name `LoadLibrary`. The application directory stays
/// because the portable zip ships `manul.exe` beside its own files.
pub fn restrict_dll_search() -> windows::core::Result<()> {
    // SAFETY: plain Win32 call with documented flag values.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_APPLICATION_DIR)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn restricting_the_dll_search_path_succeeds_and_is_repeatable() {
        super::restrict_dll_search().unwrap();
        super::restrict_dll_search().unwrap();
    }
}
