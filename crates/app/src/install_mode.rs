//! Installed (per-user Inno Setup) vs portable copy. Only a per-user install
//! whose registered folder is the running exe's folder may self-update; every
//! other case, including all-users (HKLM) installs, keeps the release-page
//! link, so updating never needs UAC (`docs/v0.1.6-spec.md`, D2).

use std::path::Path;

/// Inno writes `{AppId}_is1`; the AppId is in `tools/installer/manul.iss`.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0B3C52-8D1E-4B7A-9C64-2E5A1D7F9B30}_is1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    Installed,
    Portable,
}

/// `registered` is the HKCU `InstallLocation` value, if any.
pub fn install_mode(registered: Option<&str>, exe_dir: &Path) -> InstallMode {
    match registered.map(normalize) {
        Some(location)
            if !location.is_empty() && location == normalize(&exe_dir.to_string_lossy()) =>
        {
            InstallMode::Installed
        }
        _ => InstallMode::Portable,
    }
}

/// Same-directory comparison: no `\\?\` prefix, backslashes, no trailing
/// separator, case-insensitive (NTFS default).
fn normalize(path: &str) -> String {
    let path = path.trim();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Detect the mode of this process (one registry read).
pub fn detect() -> InstallMode {
    let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return InstallMode::Portable;
    };
    install_mode(read_install_location().as_deref(), &exe_dir)
}

fn read_install_location() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::HSTRING;
    let key = HSTRING::from(UNINSTALL_KEY);
    let value = HSTRING::from("InstallLocation");
    let mut size = 0u32;
    // SAFETY: size query with no data buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &value,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` holds `size` bytes.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"C:\Users\me\AppData\Local\Programs\Manul";

    fn mode(registered: Option<&str>, exe_dir: &str) -> InstallMode {
        install_mode(registered, Path::new(exe_dir))
    }

    #[test]
    fn installed_only_when_the_registered_folder_is_the_exe_folder() {
        use InstallMode::*;
        // Inno writes a trailing backslash.
        assert_eq!(mode(Some(&format!(r"{DIR}\")), DIR), Installed);
        assert_eq!(mode(Some(DIR), DIR), Installed);
        assert_eq!(mode(Some(&DIR.to_uppercase()), DIR), Installed);
        assert_eq!(mode(Some(&format!(r"\\?\{DIR}")), DIR), Installed);
        assert_eq!(mode(Some(DIR), &format!(r"\\?\{DIR}\")), Installed);
        assert_eq!(mode(Some(&DIR.replace('\\', "/")), DIR), Installed);
    }

    #[test]
    fn everything_else_is_portable() {
        use InstallMode::*;
        assert_eq!(
            mode(None, DIR),
            Portable,
            "no HKCU key (portable or all-users)"
        );
        assert_eq!(mode(Some(""), DIR), Portable);
        assert_eq!(mode(Some(r"\"), r"C:\"), Portable, "empty after trimming");
        assert_eq!(mode(Some(DIR), r"D:\Tools\manul-v0.1.6-win-x64"), Portable);
        // Prefix relations never count.
        assert_eq!(
            mode(Some(DIR), r"C:\Users\me\AppData\Local\Programs"),
            Portable
        );
        assert_eq!(mode(Some(DIR), &format!(r"{DIR}\portable")), Portable);
        assert_eq!(mode(Some(DIR), &format!("{DIR}2")), Portable);
    }
}
