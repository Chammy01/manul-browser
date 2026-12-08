//! M5 password storage and Windows Hello.
//! CONTRACT: the Vault trait and windows_vault() are frozen.

use std::{cell::Cell, future::IntoFuture, rc::Rc, time::Duration};

use windows::{
    Security::Credentials::UI::{
        UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
    },
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HLOCAL, HWND, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            WinRT::IUserConsentVerifierInterop,
        },
    },
    core::{HSTRING, Interface, PCWSTR, factory, w},
};
use zeroize::{Zeroize, Zeroizing};

pub type VaultResult<T> = Result<T, Box<dyn std::error::Error>>;

pub trait Vault {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>>;
    fn unprotect(&self, blob: &[u8]) -> VaultResult<Zeroizing<Vec<u8>>>;
    fn hello_available(&self) -> bool;
    /// The verification callback runs on the UI thread.
    fn verify(&self, owner: HWND, reason: &str, done: Box<dyn FnOnce(bool)>);
}

/// Legacy pre-rebrand value: DPAPI blobs are bound to this exact entropy, so it
/// must never change or every saved password becomes undecryptable.
const ENTROPY: &[u8] = b"Velin password vault v1";

fn blob(bytes: &[u8]) -> VaultResult<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

#[derive(Default)]
struct LocalBlob(CRYPT_INTEGER_BLOB);

impl LocalBlob {
    fn bytes(&mut self) -> &mut [u8] {
        if self.0.pbData.is_null() {
            return &mut [];
        }
        // DPAPI supplies the length and owns this allocation until LocalFree.
        unsafe { std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
    }
}

impl Drop for LocalBlob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            self.bytes().zeroize();
            unsafe { LocalFree(Some(HLOCAL(self.0.pbData.cast()))) };
        }
    }
}

struct WindowsVault;

impl Vault for WindowsVault {
    fn protect(&self, plain: &[u8]) -> VaultResult<Vec<u8>> {
        let mut output = LocalBlob::default();
        unsafe {
            CryptProtectData(
                &blob(plain)?,
                PCWSTR::null(),
                Some(&blob(ENTROPY)?),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )?;
        }
        Ok(output.bytes().to_vec())
    }

    fn unprotect(&self, encrypted: &[u8]) -> VaultResult<Zeroizing<Vec<u8>>> {
        let mut output = LocalBlob::default();
        unsafe {
            CryptUnprotectData(
                &blob(encrypted)?,
                None,
                Some(&blob(ENTROPY)?),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )?;
        }
        Ok(Zeroizing::new(output.bytes().to_vec()))
    }

    fn hello_available(&self) -> bool {
        UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|operation| operation.join())
            .is_ok_and(|availability| availability == UserConsentVerifierAvailability::Available)
    }

    fn verify(&self, owner: HWND, reason: &str, done: Box<dyn FnOnce(bool)>) {
        // Infer the WinRT async operation type without opening the unowned
        // RequestVerificationAsync route.
        fn owned_operation<T: Interface>(
            owner: HWND,
            message: &HSTRING,
            _signature: fn(&HSTRING) -> windows::core::Result<T>,
        ) -> windows::core::Result<T> {
            let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            unsafe { interop.RequestVerificationForWindowAsync(owner, message) }
        }
        let operation = owned_operation(
            owner,
            &HSTRING::from(reason),
            UserConsentVerifier::RequestVerificationAsync,
        );
        let Ok(operation) = operation else {
            done(false);
            return;
        };
        let done = Rc::new(Cell::new(Some(done)));
        let callback = done.clone();
        let future = operation.into_future();
        if slint::spawn_local(async move {
            let verified = future
                .await
                .is_ok_and(|value| value == UserConsentVerificationResult::Verified);
            if let Some(done) = callback.take() {
                done(verified);
            }
        })
        .is_err()
            && let Some(done) = done.take()
        {
            done(false);
        }
    }
}

pub fn windows_vault() -> Rc<dyn Vault> {
    Rc::new(WindowsVault)
}

const PRIVATE_CLIPBOARD_FORMATS: [(PCWSTR, u32); 3] = [
    (w!("ExcludeClipboardContentFromMonitorProcessing"), 0),
    (w!("CanIncludeInClipboardHistory"), 0),
    (w!("CanUploadToCloudClipboard"), 0),
];
const CLIPBOARD_CLEAR_DELAY: Duration = Duration::from_secs(30);

struct Clipboard;

impl Clipboard {
    fn open(owner: Option<HWND>) -> windows::core::Result<Self> {
        unsafe { OpenClipboard(owner)? };
        Ok(Self)
    }

    fn put(&self, format: u32, bytes: &[u8]) -> VaultResult<()> {
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? };
        let mut memory = ClipboardMemory(handle);
        let address = unsafe { GlobalLock(handle) };
        if address.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), address.cast(), bytes.len());
            let _ = GlobalUnlock(handle);
            if let Err(error) = SetClipboardData(format, Some(HANDLE(handle.0))) {
                let address = GlobalLock(handle);
                if !address.is_null() {
                    std::slice::from_raw_parts_mut(address.cast::<u8>(), bytes.len()).zeroize();
                    let _ = GlobalUnlock(handle);
                }
                return Err(error.into());
            }
        }
        memory.0 = HGLOBAL::default();
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

struct ClipboardMemory(HGLOBAL);

impl Drop for ClipboardMemory {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            let _ = unsafe { GlobalFree(Some(self.0)) };
        }
    }
}

pub(crate) fn copy_password(owner: HWND, password: &str) -> VaultResult<()> {
    if password.contains('\0') {
        return Err("This password contains a NUL character and cannot be copied.".into());
    }
    let bytes = Zeroizing::new(
        password
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let clipboard = Clipboard::open(Some(owner))?;
    let formats = PRIVATE_CLIPBOARD_FORMATS
        .map(|(name, value)| (unsafe { RegisterClipboardFormatW(name) }, value));
    if formats.iter().any(|&(format, _)| format == 0) {
        return Err("Could not set private clipboard formats.".into());
    }
    unsafe { EmptyClipboard()? };
    for (format, value) in formats {
        clipboard.put(format, &value.to_le_bytes())?;
    }
    clipboard.put(13, &bytes)?; // CF_UNICODETEXT
    let sequence = unsafe { GetClipboardSequenceNumber() };
    drop(clipboard);
    slint::Timer::single_shot(CLIPBOARD_CLEAR_DELAY, move || clear_clipboard(sequence, 10));
    Ok(())
}

fn clear_clipboard(sequence: u32, retries: u8) {
    if unsafe { GetClipboardSequenceNumber() } != sequence {
        return;
    }
    if let Ok(_clipboard) = Clipboard::open(None) {
        if unsafe { GetClipboardSequenceNumber() } == sequence {
            let _ = unsafe { EmptyClipboard() };
        }
    } else if retries > 0 {
        slint::Timer::single_shot(Duration::from_millis(100), move || {
            clear_clipboard(sequence, retries - 1)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_clipboard_formats_disable_monitoring_history_and_cloud_upload() {
        assert_eq!(
            PRIVATE_CLIPBOARD_FORMATS
                .map(|(name, value)| (unsafe { name.to_string().unwrap() }, value)),
            [
                ("ExcludeClipboardContentFromMonitorProcessing".to_owned(), 0),
                ("CanIncludeInClipboardHistory".to_owned(), 0),
                ("CanUploadToCloudClipboard".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn password_clipboard_clear_delay_is_thirty_seconds() {
        assert_eq!(CLIPBOARD_CLEAR_DELAY, Duration::from_secs(30));
    }

    #[test]
    fn dpapi_round_trip() {
        let plain = Zeroizing::new(b"test password".to_vec());
        let encrypted = WindowsVault.protect(&plain).unwrap();
        assert_ne!(&encrypted, &*plain);
        assert_eq!(*WindowsVault.unprotect(&encrypted).unwrap(), *plain);
        assert!(WindowsVault.unprotect(b"invalid").is_err());
    }
}
