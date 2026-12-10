//! Native task dialogs for download and password-import prompts (v0.1.9
//! spec sections 5.2 and 5.5). Dialogs are shown synchronously and are
//! hand-tested by the lead; the decision logic around them lives in
//! `downloads` and `passwords::import` unit tests.

use windows::{
    Win32::{
        Foundation::HWND,
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TASKDIALOG_FLAGS,
                TASKDIALOGCONFIG, TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT,
                TaskDialogIndirect,
            },
            WindowsAndMessaging::IDCANCEL,
        },
    },
    core::PCWSTR,
};

/// Button id for the download dialog's safe default action.
const SHOW_IN_FOLDER_ID: i32 = 1001;
/// Button id for opening a download anyway.
const OPEN_ANYWAY_ID: i32 = 1002;
/// Button id for deleting the imported password CSV.
const DELETE_ID: i32 = 1003;

/// What the user chose in the download confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenDownloadChoice {
    ShowInFolder,
    OpenAnyway,
    Cancelled,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pcwstr(text: &[u16]) -> PCWSTR {
    PCWSTR(text.as_ptr())
}

/// Show a task dialog with custom buttons and return the pressed button id,
/// or `default_id` if the dialog could not be shown.
fn show(
    owner: HWND,
    title: &str,
    instruction: &str,
    content: &str,
    buttons: &[(i32, &str)],
    default_id: i32,
) -> i32 {
    let title_wide = wide(title);
    let instruction_wide = wide(instruction);
    let content_wide = wide(content);
    let button_texts: Vec<Vec<u16>> = buttons.iter().map(|(_, text)| wide(text)).collect();
    let task_buttons: Vec<TASKDIALOG_BUTTON> = buttons
        .iter()
        .zip(&button_texts)
        .map(|(&(id, _), text)| TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: pcwstr(text),
        })
        .collect();

    let config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TASKDIALOG_FLAGS(0) | TDF_SIZE_TO_CONTENT | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TASKDIALOG_COMMON_BUTTON_FLAGS(0),
        pszWindowTitle: pcwstr(&title_wide),
        pszMainInstruction: pcwstr(&instruction_wide),
        pszContent: pcwstr(&content_wide),
        cButtons: task_buttons.len() as u32,
        pButtons: task_buttons.as_ptr(),
        nDefaultButton: default_id,
        ..Default::default()
    };

    let mut pressed = default_id;
    let result = unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) };
    match result {
        Ok(()) => pressed,
        Err(error) => {
            eprintln!("Manul: task dialog failed: {error}");
            default_id
        }
    }
}

/// Confirm opening a download that the guard flagged. "Show in folder" is
/// the default button; "Open anyway" is secondary.
pub(super) fn confirm_open_download(
    owner: HWND,
    file_name: &str,
    reason: &str,
) -> OpenDownloadChoice {
    let content = format!("{file_name}\n\n{reason}");
    let pressed = show(
        owner,
        "Open downloaded file?",
        "This file needs a check before it opens.",
        &content,
        &[
            (SHOW_IN_FOLDER_ID, "Show in folder"),
            (OPEN_ANYWAY_ID, "Open anyway"),
            (IDCANCEL.0, "Cancel"),
        ],
        SHOW_IN_FOLDER_ID,
    );
    match pressed {
        SHOW_IN_FOLDER_ID => OpenDownloadChoice::ShowInFolder,
        OPEN_ANYWAY_ID => OpenDownloadChoice::OpenAnyway,
        _ => OpenDownloadChoice::Cancelled,
    }
}

/// Ask whether the just-imported plaintext password CSV should be deleted
/// now. Delete is the default button and is a permanent delete.
pub(super) fn confirm_delete_csv(owner: HWND, file_name: &str) -> bool {
    let content = format!(
        "Delete the CSV file now? It contains your passwords in plain text.\n\n{file_name}\n\n\
         Deleting removes the file permanently; it is not moved to the Recycle Bin."
    );
    let pressed = show(
        owner,
        "Delete password CSV?",
        "Delete the CSV file now?",
        &content,
        &[(DELETE_ID, "Delete"), (IDCANCEL.0, "Keep file")],
        DELETE_ID,
    );
    pressed == DELETE_ID
}

/// Show a simple message with a single OK button.
pub(super) fn show_message(owner: HWND, title: &str, instruction: &str, content: &str) {
    show(owner, title, instruction, content, &[(1, "OK")], 1);
}
