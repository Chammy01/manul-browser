//! M5 password manager.
//! CONTRACT: PasswordsState, PasswordsAction and Browser's existing password
//! handlers keep their frozen entry points. Filling requires a user action,
//! persistence refuses private writes, and management secrets require Hello.

mod audit;
mod export;
mod generator;
mod import;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use manul_engine::{
    SecretString, SignupConstraints, SignupFillStatus, TabEvent, TabView, internal_url,
};
use manul_storage::{Credential, NewCredential, SaveOutcome};
use manul_ui::{AccountRow, AppWindow, PasswordFillPopup, PasswordSavePrompt};
use serde_json::{Value, json};
use slint::{
    CloseRequestResponse, ComponentHandle, ModelRc, PhysicalPosition, SharedString, VecModel,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};

use zeroize::Zeroizing;

use super::{
    Action, AppResult, Browser,
    pages::PageData,
    site::{own_popup, popup_geometry},
    unix_now, window_hwnd,
};
use crate::vault::{HELLO_UNAVAILABLE, Unlock, VaultError, VaultStatus, migrate_to_v2};

const WAITING_FOR_HELLO: &str = "Waiting for Windows Hello…";
/// The typed confirmation the passwords page sends with "Reset vault".
const RESET_CONFIRMATION: &str = "RESET";
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
const SET_UP_HELLO: &str = "Set up Windows Hello in Windows Settings to reveal passwords";

#[derive(Default)]
pub(super) struct PasswordsState {
    forms: RefCell<HashMap<i32, FormDocument>>,
    signup_forms: RefCell<HashMap<i32, SignupForm>>,
    pending_suggestions: RefCell<HashMap<i32, PendingSuggestion>>,
    last_prompt: RefCell<HashMap<i32, Instant>>,
    popup: Option<Popup>,
    next_popup: u64,
    access: RefCell<Access>,
    /// Latest audit flags (ids and booleans only, never plaintext). Cleared
    /// whenever the vault locks or the saved list changes.
    audit: RefCell<Option<audit::AuditReport>>,
}

struct FormDocument {
    generation: u64,
    epoch: u64,
    url: String,
}

/// A signup/change-password form seen on a tab, recorded exactly like a
/// login [`FormDocument`] so navigation/document changes invalidate it.
#[derive(Clone)]
struct SignupForm {
    generation: u64,
    epoch: u64,
    url: String,
    origin: String,
    constraints: SignupConstraints,
}

/// A suggestion awaiting the page's `SignupFillResult`. `attempts` is 0 for
/// the first (symbol) suggestion and 1 after the alphanumeric retry.
#[derive(Clone)]
struct PendingSuggestion {
    origin: String,
    constraints: SignupConstraints,
    generation: u64,
    epoch: u64,
    attempts: u8,
}

/// Pure retry decision for a `SignupFillResult` against a pending suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignupDecision {
    /// Generate the alphanumeric variant and fill once more.
    Retry,
    /// Filled: forget the pending suggestion, nothing else to show.
    Done,
    /// Rejected again: forget it and tell the user.
    ToastRules,
    /// No empty field was fillable: forget it and tell the user.
    ToastNoField,
    /// Nothing pending / wrong origin: never act on the page message.
    Ignore,
}

fn signup_decision(
    pending: Option<&PendingSuggestion>,
    origin_matches: bool,
    status: SignupFillStatus,
) -> SignupDecision {
    let Some(pending) = pending.filter(|_| origin_matches) else {
        return SignupDecision::Ignore;
    };
    match status {
        SignupFillStatus::Filled => SignupDecision::Done,
        SignupFillStatus::NoField => SignupDecision::ToastNoField,
        SignupFillStatus::Invalid if pending.attempts == 0 => SignupDecision::Retry,
        SignupFillStatus::Invalid => SignupDecision::ToastRules,
    }
}

/// A recorded signup form is still current when the tab's view generation,
/// password-document epoch and URL all match what was recorded.
fn signup_form_still_current(
    form: &SignupForm,
    generation: Option<u64>,
    epoch: Option<u64>,
    url: Option<&str>,
) -> bool {
    generation == Some(form.generation)
        && epoch == Some(form.epoch)
        && url == Some(form.url.as_str())
}

/// Stale-click guard for the popup's suggestion row: every dimension of the
/// click (tab, active tab, generation, epoch, origin) must still match.
#[allow(clippy::too_many_arguments)]
fn suggest_click_valid(
    recorded_tab: i32,
    active_tab: i32,
    recorded_generation: u64,
    current_generation: Option<u64>,
    recorded_epoch: u64,
    current_epoch: Option<u64>,
    recorded_origin: &str,
    current_origin: Option<&str>,
) -> bool {
    recorded_tab == active_tab
        && current_generation == Some(recorded_generation)
        && current_epoch == Some(recorded_epoch)
        && current_origin == Some(recorded_origin)
}

enum Popup {
    Fill {
        serial: u64,
        window: PasswordFillPopup,
        tab: i32,
        generation: u64,
        epoch: u64,
        origin: String,
        can_suggest: bool,
        accounts: Vec<i64>,
    },
    Save {
        serial: u64,
        window: PasswordSavePrompt,
        origin: String,
        password: SecretString,
    },
}

impl Popup {
    fn serial(&self) -> u64 {
        match self {
            Self::Fill { serial, .. } | Self::Save { serial, .. } => *serial,
        }
    }

    fn hide(&self) -> AppResult {
        match self {
            Self::Fill { window, .. } => window.hide()?,
            Self::Save { window, .. } => window.hide()?,
        }
        Ok(())
    }
}

/// The vault key is shared by the whole process (`Vault`, v0.1.9 H2); this is
/// only the page request waiting on the Windows Hello prompt, if any.
#[derive(Default)]
struct Access {
    verifying: Option<(Document, String)>,
}

#[derive(Clone, PartialEq, Eq)]
struct Document {
    tab: i32,
    generation: u64,
    epoch: u64,
    nonce: String,
}

pub(super) struct Management {
    document: Document,
    request: String,
    operation: Operation,
}

enum Operation {
    Unlock,
    Reveal(i64),
    Copy(i64),
    Edit(i64, SecretString),
    Import(bool),
    Audit,
}

/// Work that waits for the one Windows Hello prompt (spec 4.3).
pub(super) enum Pending {
    Manage(Management),
    /// CSV export: always a fresh Hello prompt (the vault is locked first),
    /// never the cached 5-minute unlock. See `begin_password_export`.
    Export(ExportWork),
    Fill {
        tab: i32,
        generation: u64,
        origin: String,
        id: i64,
    },
    Save {
        origin: String,
        username: String,
        password: SecretString,
    },
}

/// How a `passwords.*` page request is routed. Pure classification so the
/// routing (generate needs no Hello, export always forces a fresh prompt,
/// audit follows the managed Hello flow) is unit-testable without a window.
/// The page-document guard itself lives in `pages.rs` (`page_message` only
/// dispatches `passwords.*` from the Passwords page) and is re-checked via
/// `password_document` when a Hello prompt completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasswordRoute {
    List,
    Lock,
    ResetVault,
    Delete,
    RemoveNever,
    Generate,
    CopyGenerated,
    Export,
    Audit,
    Unlock,
    Reveal,
    Copy,
    Edit,
    Import,
    Unknown,
}

fn route_password_request(kind: &str) -> PasswordRoute {
    match kind {
        "passwords.list" => PasswordRoute::List,
        "passwords.lock" => PasswordRoute::Lock,
        "passwords.resetVault" => PasswordRoute::ResetVault,
        "passwords.delete" => PasswordRoute::Delete,
        "passwords.removeNever" => PasswordRoute::RemoveNever,
        "passwords.generate" => PasswordRoute::Generate,
        "passwords.copyGenerated" => PasswordRoute::CopyGenerated,
        "passwords.export" => PasswordRoute::Export,
        "passwords.audit" => PasswordRoute::Audit,
        "passwords.unlock" => PasswordRoute::Unlock,
        "passwords.reveal" => PasswordRoute::Reveal,
        "passwords.copy" => PasswordRoute::Copy,
        "passwords.edit" => PasswordRoute::Edit,
        "passwords.import" => PasswordRoute::Import,
        _ => PasswordRoute::Unknown,
    }
}

fn payload_id(payload: &Value) -> Result<i64, String> {
    payload["id"]
        .as_i64()
        .ok_or_else(|| "Choose a saved password.".to_string())
}

/// Export is refused in private windows, like import.
fn export_allowed(is_private: bool) -> bool {
    !is_private
}

/// An export request waiting on its forced fresh Windows Hello prompt.
pub(super) struct ExportWork {
    document: Document,
    request: String,
}

pub(super) enum PasswordsAction {
    KeyClicked(f32),
    Fill,
    Choose(u64, i32),
    Suggest(u64),
    Manage(u64),
    Dismiss(u64),
    Save(u64, SharedString),
    Never(u64),
    Unlocked(Box<Pending>, Result<(), VaultError>),
}

impl Browser {
    pub(super) fn connect_passwords(&self, window: &AppWindow) {
        let dispatcher = self.dispatch.clone();
        window.on_key_clicked(move |x| {
            dispatcher.send(Action::Passwords(PasswordsAction::KeyClicked(x)));
        });
        let dispatcher = self.dispatch.clone();
        window.on_fill_password(move || {
            dispatcher.send(Action::Passwords(PasswordsAction::Fill));
        });
    }

    pub(super) fn passwords_action(
        &mut self,
        window: &AppWindow,
        action: PasswordsAction,
    ) -> AppResult {
        use PasswordsAction as Pw;
        match action {
            Pw::KeyClicked(x) => return self.show_fill(window, x),
            Pw::Fill => return self.show_fill(window, default_anchor(window)),
            Pw::Unlocked(pending, result) => {
                self.hello_waiting(window, false);
                let result = result.map_err(|error| self.unlock_message(&error));
                match *pending {
                    Pending::Manage(pending) => {
                        let mut access = self.passwords.access.borrow_mut();
                        if !access
                            .verifying
                            .as_ref()
                            .is_some_and(|(_, request)| request == &pending.request)
                        {
                            return Ok(());
                        }
                        access.verifying = None;
                        drop(access);
                        if !self.password_document(&pending.document) {
                            return Ok(());
                        }
                        let result = match result {
                            Ok(()) => self.execute_password_operation(window, &pending),
                            Err(message) => Err(message.into()),
                        };
                        if let Some(response) = result.transpose() {
                            self.page_reply(
                                pending.document.tab,
                                pending.document.generation,
                                &pending.request,
                                response,
                            )?;
                        }
                    }
                    Pending::Export(work) => {
                        let document = work.document;
                        let request = work.request;
                        let mut access = self.passwords.access.borrow_mut();
                        if !access
                            .verifying
                            .as_ref()
                            .is_some_and(|(_, pending_request)| pending_request == &request)
                        {
                            return Ok(());
                        }
                        access.verifying = None;
                        drop(access);
                        if !self.password_document(&document) {
                            return Ok(());
                        }
                        if export_allowed(self.persist.is_private()) {
                            let result = match result {
                                Ok(()) => self.execute_password_export(window),
                                Err(message) => Err(message.into()),
                            };
                            if let Some(response) = result.transpose() {
                                self.page_reply(
                                    document.tab,
                                    document.generation,
                                    &request,
                                    response,
                                )?;
                            }
                        }
                    }
                    Pending::Fill {
                        tab,
                        generation,
                        origin,
                        id,
                    } => match result {
                        Ok(()) => self.fill_login(window, tab, generation, &origin, id)?,
                        Err(message) => self.tab_toast(window, message),
                    },
                    Pending::Save {
                        origin,
                        username,
                        password,
                    } => match result {
                        Ok(()) => {
                            self.store_login(&origin, &username, &password)?;
                            self.notify_pages(window, PageData::Passwords)?;
                        }
                        Err(message) => self.tab_toast(window, message),
                    },
                }
                self.publish_passwords(window);
                return Ok(());
            }
            _ => {}
        }

        let serial = match action {
            Pw::Choose(serial, _)
            | Pw::Suggest(serial)
            | Pw::Manage(serial)
            | Pw::Dismiss(serial)
            | Pw::Save(serial, _)
            | Pw::Never(serial) => serial,
            _ => return Ok(()),
        };
        if self
            .passwords
            .popup
            .as_ref()
            .is_none_or(|popup| popup.serial() != serial)
        {
            return Ok(());
        }
        let Some(popup) = self.passwords.popup.take() else {
            return Ok(());
        };
        popup.hide()?;
        match (action, popup) {
            (
                Pw::Choose(_, index),
                Popup::Fill {
                    tab,
                    generation,
                    origin,
                    accounts,
                    ..
                },
            ) => {
                if let Some(id) = usize::try_from(index)
                    .ok()
                    .and_then(|index| accounts.get(index))
                {
                    if self.vault.status() == VaultStatus::V2Locked {
                        let pending = Pending::Fill {
                            tab,
                            generation,
                            origin,
                            id: *id,
                        };
                        self.begin_unlock(window, pending)?;
                    } else {
                        self.fill_login(window, tab, generation, &origin, *id)?;
                    }
                }
            }
            (
                Pw::Suggest(_),
                Popup::Fill {
                    tab,
                    generation,
                    epoch,
                    origin,
                    can_suggest,
                    ..
                },
            ) => {
                if can_suggest {
                    self.suggest_password(window, tab, generation, epoch, &origin);
                }
            }
            (Pw::Manage(_), Popup::Fill { .. }) => {
                self.open_tab(
                    window,
                    super::new_record(internal_url("passwords")),
                    self.tabs.active().id,
                )?;
            }
            (
                Pw::Save(_, username),
                Popup::Save {
                    origin, password, ..
                },
            ) => {
                if !self.persist.is_private() && !self.store.is_never_save(&origin)? {
                    if self.vault.status() == VaultStatus::V2Locked {
                        // D2: one Hello prompt on the Save click, then cached.
                        let pending = Pending::Save {
                            origin,
                            username: username.to_string(),
                            password,
                        };
                        self.begin_unlock(window, pending)?;
                    } else {
                        self.store_login(&origin, &username, &password)?;
                        self.notify_pages(window, PageData::Passwords)?;
                    }
                }
            }
            (Pw::Never(_), Popup::Save { origin, .. }) => {
                self.persist.add_never_save(&origin, unix_now())?;
                self.notify_pages(window, PageData::Passwords)?;
            }
            _ => {}
        }
        self.publish_passwords(window);
        Ok(())
    }

    fn store_login(
        &self,
        origin: &str,
        username: &str,
        password: &SecretString,
    ) -> AppResult<Option<SaveOutcome>> {
        if self.persist.is_private() {
            return Ok(None);
        }
        let (password, vault_version) =
            self.vault
                .seal(origin, username, password.expose().as_bytes())?;
        Ok(self.persist.save_credential(&NewCredential {
            origin,
            username,
            password: &password,
            created_at: unix_now(),
            vault_version,
        })?)
    }

    /// Fill `id` into its tab if that tab still shows the same login page.
    fn fill_login(
        &mut self,
        _window: &AppWindow,
        tab: i32,
        generation: u64,
        origin: &str,
        id: i64,
    ) -> AppResult {
        let Some(view) = self
            .views
            .get(&tab)
            .filter(|view| view.generation == generation)
        else {
            return Ok(());
        };
        if self.tabs.active().id != tab
            || TabView::login_origin(&self.tabs.active().record.url).as_deref() != Some(origin)
        {
            return Ok(());
        }
        if let Some(credential) = self.store.credential(id)?
            && credential.origin == origin
        {
            let bytes = self.vault.open(
                &credential.origin,
                &credential.username,
                &credential.password,
                credential.vault_version,
            )?;
            let password = SecretString::new(std::str::from_utf8(&bytes)?.to_owned());
            view.view
                .fill_login(origin, &credential.username, &password)?;
            self.persist.touch_credential(credential.id, unix_now())?;
        }
        Ok(())
    }

    /// "Suggest a strong password" click. Re-validates the popup's tab,
    /// generation, epoch and origin against the recorded signup form and
    /// the still-active tab before generating anything; a stale click is
    /// dropped silently. Works in private windows (nothing is saved).
    fn suggest_password(
        &mut self,
        window: &AppWindow,
        tab: i32,
        generation: u64,
        epoch: u64,
        origin: &str,
    ) {
        let Some(form) = self.passwords.signup_forms.borrow().get(&tab).cloned() else {
            return;
        };
        if generation != form.generation || epoch != form.epoch || origin != form.origin {
            return;
        }
        let active = self.tabs.active();
        let current_generation = self.views.get(&tab).map(|view| view.generation);
        let current_epoch = self
            .views
            .get(&tab)
            .map(|view| view.view.password_document_epoch());
        let current_origin = (active.id == tab)
            .then(|| TabView::login_origin(&active.record.url))
            .flatten();
        if !suggest_click_valid(
            tab,
            active.id,
            form.generation,
            current_generation,
            form.epoch,
            current_epoch,
            &form.origin,
            current_origin.as_deref(),
        ) {
            return;
        }
        self.try_suggestion_fill(
            window,
            tab,
            &PendingSuggestion {
                origin: form.origin.clone(),
                constraints: form.constraints,
                generation: form.generation,
                epoch: form.epoch,
                attempts: 0,
            },
        );
    }

    /// Generate a suggestion (symbol variant first, alphanumeric on the
    /// retry) and ask the engine to fill it. The generated value is never
    /// logged, shown, or copied to the clipboard. Synchronous fill errors
    /// (including the not-yet-implemented stub) become a brief toast.
    fn try_suggestion_fill(&mut self, window: &AppWindow, tab: i32, pending: &PendingSuggestion) {
        let options = if pending.attempts == 0 {
            generator::options_for_constraints(&pending.constraints)
        } else {
            generator::alphanumeric_options_for_constraints(&pending.constraints)
        };
        let generated = match generator::generate_for_signup(&options) {
            Ok(generated) => generated,
            Err(_) => {
                self.passwords.pending_suggestions.borrow_mut().remove(&tab);
                self.tab_toast(window, "Couldn't create a password.".into());
                return;
            }
        };
        let password = SecretString::new((*generated).clone());
        self.passwords
            .pending_suggestions
            .borrow_mut()
            .insert(tab, pending.clone());
        let filled = self
            .views
            .get(&tab)
            .filter(|view| view.generation == pending.generation)
            .is_some_and(|view| {
                view.view
                    .fill_new_password(&pending.origin, &password)
                    .is_ok()
            });
        if !filled {
            self.passwords.pending_suggestions.borrow_mut().remove(&tab);
            self.tab_toast(window, "Couldn't fill the new password.".into());
        }
    }

    /// Show or clear the in-app "Waiting for Windows Hello…" state. Only used
    /// for actions the user just started.
    fn hello_waiting(&self, window: &AppWindow, waiting: bool) {
        self.hold_toast(window, if waiting { WAITING_FOR_HELLO } else { "" });
    }

    fn unlock_message(&self, error: &VaultError) -> String {
        match error {
            VaultError::HelloUnavailable if self.vault.status() == VaultStatus::V1Dpapi => {
                SET_UP_HELLO.into()
            }
            VaultError::HelloUnavailable => HELLO_UNAVAILABLE.into(),
            other => other.to_string(),
        }
    }

    /// One Windows Hello prompt for `pending`. A v1 vault is upgraded to v2
    /// inside the prompt's completion (same turn, before anything else can
    /// seal), and a failed migration reverts to v1 with every row untouched.
    fn begin_unlock(&mut self, window: &AppWindow, pending: Pending) -> AppResult {
        let Some(owner) = window_hwnd(window.window()) else {
            return Err("The Manul window is unavailable.".into());
        };
        self.hello_waiting(window, true);
        let dispatch = Rc::downgrade(&self.dispatch);
        let vault = self.vault.clone();
        let store = self.store.clone();
        self.vault.unlock(
            owner,
            Box::new(move |result| {
                let result = match result {
                    Ok(Unlock::Unlocked) => Ok(()),
                    Ok(Unlock::Enrolled(meta)) => {
                        migrate_to_v2(&store, &*vault, &meta).inspect_err(|_| {
                            // Nothing was persisted: back to a plain v1 vault.
                            vault.load_meta(None);
                        })
                    }
                    Err(error) => Err(error),
                };
                if let Some(dispatch) = dispatch.upgrade() {
                    dispatch.send(Action::Passwords(PasswordsAction::Unlocked(
                        Box::new(pending),
                        result,
                    )));
                }
            }),
        );
        Ok(())
    }

    fn new_popup(&mut self) -> AppResult<u64> {
        if let Some(previous) = self.passwords.popup.take() {
            previous.hide()?;
        }
        self.passwords.next_popup = self.passwords.next_popup.wrapping_add(1);
        Ok(self.passwords.next_popup)
    }

    fn popup_dismiss(&self, popup: &slint::Window, serial: u64) -> impl Fn() + use<> {
        let dispatch = Rc::downgrade(&self.dispatch);
        let dismiss = move || {
            if let Some(dispatch) = dispatch.upgrade() {
                dispatch.send(Action::Passwords(PasswordsAction::Dismiss(serial)));
            }
        };
        let on_close = dismiss.clone();
        popup.on_close_requested(move || {
            on_close();
            CloseRequestResponse::KeepWindowShown
        });
        let on_blur = dismiss.clone();
        popup.on_winit_window_event(move |_, event| {
            if matches!(event, WindowEvent::Focused(false)) {
                on_blur();
            }
            EventResult::Propagate
        });
        dismiss
    }

    fn show_fill(&mut self, window: &AppWindow, anchor: f32) -> AppResult {
        let tab = self.tabs.active();
        let id = tab.id;
        let Some(origin) = TabView::login_origin(&tab.record.url) else {
            return Ok(());
        };
        let Some(generation) = self.views.get(&id).map(|view| view.generation) else {
            return Ok(());
        };
        let epoch = self
            .views
            .get(&id)
            .map(|view| view.view.password_document_epoch())
            .unwrap_or(0);
        // The suggestion row shows only for a signup form that is still the
        // tab's current document at this origin.
        let can_suggest = self
            .passwords
            .signup_forms
            .borrow()
            .get(&id)
            .is_some_and(|form| {
                form.origin == origin
                    && signup_form_still_current(
                        form,
                        Some(generation),
                        Some(epoch),
                        Some(tab.record.url.as_str()),
                    )
            });
        let accounts = self.store.credentials_for(&origin)?;
        let serial = self.new_popup()?;
        let popup = PasswordFillPopup::new()?;
        manul_ui::themed(&popup);
        // 50px = the 44px suggestion row plus its 6px layout spacing.
        let height = 112 + 46 * accounts.len().min(5) as u32 + u32::from(can_suggest) * 50;
        popup.set_can_suggest(can_suggest);
        // With saved accounts the first account stays the keyboard default;
        // the suggestion row is selected only when it is the sole row, so
        // Enter then suggests instead of opening password management.
        popup.set_selected(if can_suggest && accounts.is_empty() {
            -1
        } else {
            0
        });
        popup
            .window()
            .set_size(slint::LogicalSize::new(320.0, height as f32));
        popup.set_site(origin.clone().into());
        let rows: Vec<_> = accounts
            .iter()
            .map(|account| AccountRow {
                username: if account.username.is_empty() {
                    "(No username)".into()
                } else {
                    account.username.clone().into()
                },
                last_used: last_used(account.last_used_at).into(),
            })
            .collect();
        popup.set_accounts(ModelRc::new(VecModel::from(rows)));
        let dispatch = self.dispatch.clone();
        popup.on_choose(move |index| {
            dispatch.send(Action::Passwords(PasswordsAction::Choose(serial, index)))
        });
        let dispatch = self.dispatch.clone();
        popup.on_manage(move || dispatch.send(Action::Passwords(PasswordsAction::Manage(serial))));
        let dispatch = self.dispatch.clone();
        popup
            .on_suggest(move || dispatch.send(Action::Passwords(PasswordsAction::Suggest(serial))));
        popup.on_dismiss(self.popup_dismiss(popup.window(), serial));
        show_owned(window, popup.window(), anchor, 320.0)?;
        popup.invoke_focus_list();
        self.passwords.popup = Some(Popup::Fill {
            serial,
            window: popup,
            tab: id,
            generation,
            epoch,
            origin,
            can_suggest,
            accounts: accounts.iter().map(|account| account.id).collect(),
        });
        Ok(())
    }

    pub(super) fn passwords_event(
        &mut self,
        window: &AppWindow,
        id: i32,
        event: TabEvent,
    ) -> AppResult {
        match event {
            TabEvent::LoginFormSeen { origin } => {
                if let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id)
                    && let Some(view) = self.views.get(&id)
                    && TabView::login_origin(&tab.record.url).as_deref() == Some(&origin)
                {
                    self.passwords.forms.borrow_mut().insert(
                        id,
                        FormDocument {
                            generation: view.generation,
                            epoch: view.view.password_document_epoch(),
                            url: tab.record.url.clone(),
                        },
                    );
                }
                self.publish_passwords(window);
            }
            TabEvent::SignupFormSeen {
                origin,
                constraints,
            } => {
                if let Some(tab) = self.tabs.tabs.iter().find(|tab| tab.id == id)
                    && let Some(view) = self.views.get(&id)
                    && TabView::login_origin(&tab.record.url).as_deref() == Some(&origin)
                {
                    self.passwords.signup_forms.borrow_mut().insert(
                        id,
                        SignupForm {
                            generation: view.generation,
                            epoch: view.view.password_document_epoch(),
                            url: tab.record.url.clone(),
                            origin,
                            constraints,
                        },
                    );
                }
                self.publish_passwords(window);
            }
            TabEvent::SignupFillResult { origin, status } => {
                let pending = self
                    .passwords
                    .pending_suggestions
                    .borrow()
                    .get(&id)
                    .cloned();
                let origin_matches = pending
                    .as_ref()
                    .is_some_and(|pending| pending.origin == origin);
                let generation = self.views.get(&id).map(|view| view.generation);
                let epoch = self
                    .views
                    .get(&id)
                    .map(|view| view.view.password_document_epoch());
                let url = self
                    .tabs
                    .tabs
                    .iter()
                    .find(|tab| tab.id == id)
                    .map(|tab| tab.record.url.as_str());
                let document_ok = pending.as_ref().is_some_and(|pending| {
                    generation == Some(pending.generation)
                        && epoch == Some(pending.epoch)
                        && self
                            .passwords
                            .signup_forms
                            .borrow()
                            .get(&id)
                            .is_some_and(|form| {
                                form.origin == pending.origin
                                    && signup_form_still_current(form, generation, epoch, url)
                            })
                });
                match signup_decision(pending.as_ref(), origin_matches && document_ok, status) {
                    SignupDecision::Ignore => {
                        // A result for a document that has since changed is
                        // stale: forget the pending suggestion. A merely
                        // unexpected (wrong-origin) result is ignored
                        // without disturbing the pending one.
                        if pending.is_some() && !document_ok {
                            self.passwords.pending_suggestions.borrow_mut().remove(&id);
                        }
                    }
                    SignupDecision::Done => {
                        self.passwords.pending_suggestions.borrow_mut().remove(&id);
                    }
                    SignupDecision::Retry => {
                        if let Some(pending) = &pending {
                            let mut retry = pending.clone();
                            retry.attempts = 1;
                            self.try_suggestion_fill(window, id, &retry);
                        }
                    }
                    SignupDecision::ToastRules => {
                        self.passwords.pending_suggestions.borrow_mut().remove(&id);
                        self.tab_toast(window, "Couldn't match this site's password rules".into());
                    }
                    SignupDecision::ToastNoField => {
                        self.passwords.pending_suggestions.borrow_mut().remove(&id);
                        self.tab_toast(window, "No empty password field to fill".into());
                    }
                }
            }
            TabEvent::LoginSubmitted {
                origin,
                username,
                password,
            } => {
                if self.persist.is_private()
                    || self.tabs.active().id != id
                    || self.store.is_never_save(&origin)?
                {
                    return Ok(());
                }
                if self
                    .passwords
                    .last_prompt
                    .borrow()
                    .get(&id)
                    .is_some_and(|last| last.elapsed() < SAVE_INTERVAL)
                {
                    return Ok(());
                }
                let existing = self
                    .store
                    .credentials_for(&origin)?
                    .into_iter()
                    .find(|row| row.username == username);
                if let Some(row) = &existing
                    && self.same_password(row, &password)
                {
                    return Ok(());
                }
                let serial = self.new_popup()?;
                let popup = PasswordSavePrompt::new()?;
                manul_ui::themed(&popup);
                popup.set_site(origin.clone().into());
                popup.set_update(existing.is_some());
                popup.set_username(username.into());
                let dispatch = self.dispatch.clone();
                popup.on_save(move |username, _| {
                    dispatch.send(Action::Passwords(PasswordsAction::Save(serial, username)))
                });
                let dispatch = self.dispatch.clone();
                popup.on_never(move || {
                    dispatch.send(Action::Passwords(PasswordsAction::Never(serial)))
                });
                popup.on_not_now(self.popup_dismiss(popup.window(), serial));
                let dispatch = self.dispatch.clone();
                popup.on_dismiss(move || {
                    dispatch.send(Action::Passwords(PasswordsAction::Dismiss(serial)))
                });
                show_owned(window, popup.window(), default_anchor(window), 348.0)?;
                self.passwords
                    .last_prompt
                    .borrow_mut()
                    .insert(id, Instant::now());
                self.passwords.popup = Some(Popup::Save {
                    serial,
                    window: popup,
                    origin,
                    password,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn same_password(&self, row: &Credential, password: &SecretString) -> bool {
        // A locked vault cannot compare: treat the password as changed (no
        // silent decrypt, spec 4.3).
        self.vault
            .open(&row.origin, &row.username, &row.password, row.vault_version)
            .is_ok_and(|bytes| bytes.as_slice() == password.expose().as_bytes())
    }

    pub(super) fn publish_passwords(&self, window: &AppWindow) {
        self.passwords.forms.borrow_mut().retain(|id, document| {
            self.views.get(id).is_some_and(|view| {
                view.generation == document.generation
                    && view.view.password_document_epoch() == document.epoch
            }) && self
                .tabs
                .tabs
                .iter()
                .any(|tab| tab.id == *id && tab.record.url == document.url)
        });
        // Signup forms are invalidated on navigation/document change
        // exactly like login forms; a pending suggestion only survives
        // while its signup form does.
        self.passwords.signup_forms.borrow_mut().retain(|id, form| {
            self.views.get(id).is_some_and(|view| {
                view.generation == form.generation
                    && view.view.password_document_epoch() == form.epoch
            }) && self
                .tabs
                .tabs
                .iter()
                .any(|tab| tab.id == *id && tab.record.url == form.url)
        });
        self.passwords
            .pending_suggestions
            .borrow_mut()
            .retain(|id, pending| {
                self.passwords
                    .signup_forms
                    .borrow()
                    .get(id)
                    .is_some_and(|form| {
                        form.origin == pending.origin
                            && form.generation == pending.generation
                            && form.epoch == pending.epoch
                    })
            });
        self.passwords
            .last_prompt
            .borrow_mut()
            .retain(|_, last| last.elapsed() < SAVE_INTERVAL);
        let mut access = self.passwords.access.borrow_mut();
        if access
            .verifying
            .as_ref()
            .is_some_and(|(document, _)| !self.password_document(document))
        {
            access.verifying = None;
        }
        let tab = self.tabs.active();
        let saved = TabView::login_origin(&tab.record.url)
            .and_then(|origin| self.store.credentials_for(&origin).ok())
            .is_some_and(|accounts| !accounts.is_empty());
        window.set_key_visible(
            saved
                || self.passwords.forms.borrow().contains_key(&tab.id)
                || self.passwords.signup_forms.borrow().contains_key(&tab.id),
        );
        window.set_key_lit(saved);
    }

    fn password_document(&self, document: &Document) -> bool {
        self.views.get(&document.tab).is_some_and(|view| {
            view.generation == document.generation
                && view.view.password_document_epoch() == document.epoch
        }) && self.tabs.tabs.iter().any(|tab| {
            tab.id == document.tab
                && tab.record.url.split(['?', '#']).next()
                    == Some(internal_url("passwords").as_str())
        })
    }

    pub(super) fn passwords_request(
        &mut self,
        window: &AppWindow,
        tab: i32,
        generation: u64,
        request_id: &str,
        request: Value,
    ) -> AppResult<Option<Value>> {
        let (nonce, sequence) = request_id
            .rsplit_once('-')
            .ok_or("Invalid password page request.")?;
        if nonce.len() != 36
            || !nonce
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || sequence.parse::<u64>().is_err()
        {
            return Err("Invalid password page request.".into());
        }
        let epoch = self
            .views
            .get(&tab)
            .filter(|view| view.generation == generation)
            .map(|view| view.view.password_document_epoch())
            .ok_or("The passwords page closed.")?;
        let document = Document {
            tab,
            generation,
            epoch,
            nonce: nonce.to_owned(),
        };
        let payload = &request["payload"];
        let id =
            || payload_id(payload).map_err(|error| -> Box<dyn std::error::Error> { error.into() });
        let route = route_password_request(request["type"].as_str().unwrap_or_default());
        let operation = match route {
            PasswordRoute::List => {
                let credentials = self.store.credentials()?;
                let cached_audit = self.cached_audit(&credentials);
                let rows: Vec<_> = credentials
                    .iter()
                    .map(|row| {
                        let (weak, reused_count) = cached_audit
                            .as_ref()
                            .and_then(|report| report.flag(row.id))
                            .unwrap_or((false, 0));
                        json!({
                            "id": row.id, "origin": row.origin, "username": row.username, "lastUsed": row.last_used_at,
                            "weak": weak, "reusedCount": reused_count,
                        })
                    })
                    .collect();
                return Ok(Some(json!({
                    "rows": rows,
                    "audit": cached_audit.as_ref().map(|report| json!({
                        "weak": report.weak_count,
                        "reused": report.reused_count,
                        "total": report.entries.len(),
                    })),
                    "never": self.store.never_save()?,
                    "private": self.persist.is_private(),
                    "remaining": self.vault.remaining().as_millis() as u64,
                    "vault": match self.vault.status() {
                        VaultStatus::V1Dpapi => "v1",
                        VaultStatus::V2Locked => "locked",
                        VaultStatus::V2Unlocked => "unlocked",
                    },
                    "hello": self.vault.status() != VaultStatus::V1Dpapi || self.vault.hello_available(),
                })));
            }
            PasswordRoute::Lock => {
                self.vault.lock();
                self.passwords.access.borrow_mut().verifying = None;
                *self.passwords.audit.borrow_mut() = None;
                return Ok(Some(Value::Null));
            }
            PasswordRoute::Generate => {
                // No Hello unlock: a generated password is not a saved one.
                // The Rust copy is zeroized when `generated` drops, right
                // after the reply value is built; it is never logged.
                let options = generator::GeneratorOptions::from_json(payload)?;
                let generated = generator::generate(&options)?;
                return Ok(Some(json!({ "password": &*generated })));
            }
            PasswordRoute::CopyGenerated => {
                // The generator panel's Copy button: hand the displayed
                // value back through Rust so it gets exactly the same
                // private clipboard formats and 30-second auto-clear (only
                // while the clipboard sequence is unchanged) as Copy on a
                // saved password.
                let password = payload["password"]
                    .as_str()
                    .filter(|text| !text.is_empty() && text.len() <= 16 * 1024)
                    .ok_or("There is no generated password to copy.")?;
                let password = SecretString::new(password.to_owned());
                let owner =
                    window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
                crate::vault::copy_password(owner, password.expose())?;
                return Ok(Some(Value::Null));
            }
            PasswordRoute::Export => {
                return self.begin_password_export(window, &document, request_id);
            }
            PasswordRoute::ResetVault => {
                if self.persist.is_private() {
                    return Err("Manage saved passwords in a regular window.".into());
                }
                if payload["confirm"].as_str() != Some(RESET_CONFIRMATION) {
                    return Err("Type RESET to confirm.".into());
                }
                if self.vault.status() == VaultStatus::V1Dpapi {
                    return Err("There is no Windows Hello vault to reset.".into());
                }
                self.store.reset_vault()?;
                self.vault.reset();
                *self.passwords.audit.borrow_mut() = None;
                self.publish_passwords(window);
                self.notify_pages(window, PageData::Passwords)?;
                return Ok(Some(Value::Null));
            }
            PasswordRoute::Delete | PasswordRoute::RemoveNever => {
                if self.persist.is_private() {
                    return Err("Manage saved passwords in a regular window.".into());
                }
                if route == PasswordRoute::Delete {
                    self.store.delete_credential(id()?)?;
                    *self.passwords.audit.borrow_mut() = None;
                } else {
                    self.store
                        .remove_never_save(payload["origin"].as_str().ok_or("Choose a site.")?)?;
                }
                self.publish_passwords(window);
                self.notify_pages(window, PageData::Passwords)?;
                return Ok(Some(Value::Null));
            }
            PasswordRoute::Unlock => Operation::Unlock,
            PasswordRoute::Reveal => Operation::Reveal(id()?),
            PasswordRoute::Copy => Operation::Copy(id()?),
            PasswordRoute::Audit => Operation::Audit,
            PasswordRoute::Edit => {
                let id = id()?;
                let password = self
                    .views
                    .get(&tab)
                    .filter(|view| view.generation == generation)
                    .and_then(|view| view.view.take_password_edit(request_id))
                    .ok_or("Enter a password.")?;
                if password.expose().is_empty() || password.expose().len() > 16 * 1024 {
                    return Err("Enter a password between 1 and 16,384 bytes.".into());
                }
                Operation::Edit(id, password)
            }
            PasswordRoute::Import => {
                Operation::Import(payload["overwrite"].as_bool().unwrap_or(false))
            }
            PasswordRoute::Unknown => return Err("Unknown password action.".into()),
        };

        if self.persist.is_private()
            && matches!(operation, Operation::Edit(..) | Operation::Import(_))
        {
            return Err("Manage saved passwords in a regular window.".into());
        }
        let pending = Management {
            document,
            request: request_id.to_owned(),
            operation,
        };
        if self.vault.status() == VaultStatus::V2Unlocked {
            return self.execute_password_operation(window, &pending);
        }
        if self.passwords.access.borrow().verifying.is_some() {
            return Err("Finish the Windows Hello prompt first.".into());
        }
        if self.vault.status() == VaultStatus::V1Dpapi && !self.vault.hello_available() {
            return Err(SET_UP_HELLO.into());
        }
        self.passwords.access.borrow_mut().verifying =
            Some((pending.document.clone(), request_id.to_owned()));
        self.begin_unlock(window, Pending::Manage(pending))?;
        Ok(None)
    }

    /// Cached audit flags for `passwords.list`, or `None`. The cache is
    /// dropped when the vault is not unlocked (locked or idle-expired) or
    /// when the saved list no longer matches it exactly; edits, imports,
    /// deletes, resets and explicit locks clear it at the source too.
    fn cached_audit(&self, credentials: &[Credential]) -> Option<audit::AuditReport> {
        let mut cache = self.passwords.audit.borrow_mut();
        let stale = cache.as_ref().is_some_and(|report| {
            self.vault.status() != VaultStatus::V2Unlocked
                || report.entries.len() != credentials.len()
                || credentials.iter().any(|row| report.flag(row.id).is_none())
        });
        if stale {
            *cache = None;
        }
        cache.clone()
    }

    /// Start an export: refuse private windows, then FORCE a fresh Windows
    /// Hello prompt by locking the vault first, so the cached 5-minute key
    /// is never reused for this. A v1 vault enrols/migrates inside
    /// `begin_unlock` exactly like the other managed actions. Afterwards the
    /// vault is in whatever state the normal unlock leaves it in (unlocked
    /// on success, locked on failure) with the usual idle timer.
    fn begin_password_export(
        &mut self,
        window: &AppWindow,
        document: &Document,
        request_id: &str,
    ) -> AppResult<Option<Value>> {
        if !export_allowed(self.persist.is_private()) {
            return Err("Export passwords in a regular window.".into());
        }
        if self.passwords.access.borrow().verifying.is_some() {
            return Err("Finish the Windows Hello prompt first.".into());
        }
        if self.vault.status() == VaultStatus::V1Dpapi && !self.vault.hello_available() {
            return Err(SET_UP_HELLO.into());
        }
        self.passwords.access.borrow_mut().verifying =
            Some((document.clone(), request_id.to_owned()));
        *self.passwords.audit.borrow_mut() = None;
        self.vault.lock();
        self.begin_unlock(
            window,
            Pending::Export(ExportWork {
                document: document.clone(),
                request: request_id.to_owned(),
            }),
        )?;
        Ok(None)
    }

    /// Runs only after the forced Hello unlock succeeded and the requesting
    /// document was re-checked. Opens the save dialog first (cancelling
    /// writes nothing and decrypts nothing), then decrypts row by row into
    /// the zeroizing CSV buffer, writes it, and zeroizes the buffer.
    fn execute_password_export(&mut self, window: &AppWindow) -> AppResult<Option<Value>> {
        let owner = window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
        let Some(path) =
            export::pick_save_path(owner).map_err(|_| "Couldn't open the save dialog.")?
        else {
            return Ok(Some(json!({ "cancelled": true, "count": 0 })));
        };
        let rows = self.store.credentials()?;
        let mut writer = export::CsvWriter::new();
        for row in &rows {
            let bytes =
                self.vault
                    .open(&row.origin, &row.username, &row.password, row.vault_version)?;
            let password =
                std::str::from_utf8(&bytes).map_err(|_| "A saved password could not be read.")?;
            writer.push_row(
                &export::site_name(&row.origin),
                &row.origin,
                &row.username,
                password,
            );
            // `bytes` (and its plaintext) is zeroized at the end of this
            // iteration, before the next row is decrypted.
        }
        let buffer = writer.into_bytes();
        export::write_export_file(&path, &buffer)?;
        drop(buffer);
        Ok(Some(json!({ "cancelled": false, "count": rows.len() })))
    }

    fn execute_password_operation(
        &mut self,
        window: &AppWindow,
        pending: &Management,
    ) -> AppResult<Option<Value>> {
        let result = match &pending.operation {
            Operation::Unlock => Value::Null,
            Operation::Reveal(id) => {
                let row = self
                    .store
                    .credential(*id)?
                    .ok_or("That password no longer exists.")?;
                let bytes = self.vault.open(
                    &row.origin,
                    &row.username,
                    &row.password,
                    row.vault_version,
                )?;
                let view = self
                    .views
                    .get(&pending.document.tab)
                    .ok_or("The passwords page closed.")?;
                view.view.reveal_password(
                    &pending.request,
                    &pending.document.nonce,
                    std::str::from_utf8(&bytes)?,
                )?;
                return Ok(None);
            }
            Operation::Copy(id) => {
                let row = self
                    .store
                    .credential(*id)?
                    .ok_or("That password no longer exists.")?;
                let bytes = self.vault.open(
                    &row.origin,
                    &row.username,
                    &row.password,
                    row.vault_version,
                )?;
                let owner =
                    window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
                crate::vault::copy_password(owner, std::str::from_utf8(&bytes)?)?;
                Value::Null
            }
            Operation::Edit(id, password) => {
                let row = self
                    .store
                    .credential(*id)?
                    .ok_or("That password no longer exists.")?;
                self.store_login(&row.origin, &row.username, password)?;
                *self.passwords.audit.borrow_mut() = None;
                self.notify_pages(window, PageData::Passwords)?;
                Value::Null
            }
            Operation::Audit => {
                // Decrypt every row into zeroizing buffers, audit under a
                // random per-run HMAC key, then drop (zeroize) all of them.
                // Only flags and summary counts reach the page or the cache.
                let rows = self.store.credentials()?;
                let mut plains: Vec<(i64, String, String, Zeroizing<String>)> =
                    Vec::with_capacity(rows.len());
                for row in &rows {
                    let bytes = self.vault.open(
                        &row.origin,
                        &row.username,
                        &row.password,
                        row.vault_version,
                    )?;
                    let password = Zeroizing::new(
                        String::from_utf8(bytes.to_vec())
                            .map_err(|_| "A saved password could not be read.")?,
                    );
                    plains.push((row.id, row.origin.clone(), row.username.clone(), password));
                }
                let entries: Vec<audit::Entry<'_>> = plains
                    .iter()
                    .map(|(id, origin, username, password)| audit::Entry {
                        id: *id,
                        origin,
                        username,
                        password: password.as_str(),
                    })
                    .collect();
                let report = audit::run_audit(&entries)?;
                drop(plains);
                let reply = json!({
                    "entries": report.entries.iter().map(|entry| json!({
                        "id": entry.id,
                        "weak": entry.weak,
                        "reusedCount": entry.reused_count,
                    })).collect::<Vec<_>>(),
                    "weak": report.weak_count,
                    "reused": report.reused_count,
                    "total": report.entries.len(),
                });
                *self.passwords.audit.borrow_mut() = Some(report);
                reply
            }
            Operation::Import(overwrite) => {
                let owner =
                    window_hwnd(window.window()).ok_or("The Manul window is unavailable.")?;
                let Some((rows, mut skipped, csv_path)) = import::read(owner)? else {
                    return Ok(Some(Value::Null));
                };
                let mut added = 0;
                let mut updated = 0;
                for row in rows {
                    let existing = self
                        .store
                        .credentials_for(&row.origin)?
                        .into_iter()
                        .find(|stored| stored.username == row.username);
                    if existing.as_ref().is_some_and(|existing| {
                        !overwrite || self.same_password(existing, &row.password)
                    }) {
                        skipped += 1;
                        continue;
                    }
                    match self.store_login(&row.origin, &row.username, &row.password)? {
                        Some(SaveOutcome::Added(_)) => added += 1,
                        Some(SaveOutcome::Updated(_)) => updated += 1,
                        None => skipped += 1,
                    }
                }
                *self.passwords.audit.borrow_mut() = None;
                self.publish_passwords(window);
                self.notify_pages(window, PageData::Passwords)?;
                // Spec 5.5 (L3): offer to delete the plaintext CSV. A failed
                // delete is reported in the reply, never fatal to the import.
                let csv_delete_error = import::offer_delete_csv(owner, &csv_path);
                let mut reply = json!({ "added": added, "updated": updated, "skipped": skipped });
                if let Some(error) = csv_delete_error {
                    eprintln!("Manul: {error}");
                    reply["csv_delete_error"] = json!(error);
                }
                reply
            }
        };
        Ok(Some(result))
    }
}

fn last_used(time: Option<i64>) -> String {
    let Some(time) = time else {
        return "Never used".into();
    };
    let days = unix_now().saturating_sub(time).max(0) / 86_400;
    match days {
        0 => "Used today".into(),
        1 => "Used yesterday".into(),
        _ => format!("Used {days} days ago"),
    }
}

fn show_owned(owner: &AppWindow, popup: &slint::Window, anchor: f32, width: f32) -> AppResult {
    if let Some((origin, available, scale)) = popup_geometry(owner) {
        let px = |length: f32| (f64::from(length) * scale).round() as i32;
        let left = (px(anchor - width + 28.0)).clamp(0, (available as i32 - px(width)).max(0));
        popup.set_position(PhysicalPosition::new(
            origin.x + left,
            origin.y + px(owner.get_chrome_height() + 8.0),
        ));
    }
    popup.show()?;
    own_popup(owner, popup);
    Ok(())
}

fn default_anchor(window: &AppWindow) -> f32 {
    popup_geometry(window).map_or(window.get_address_x(), |(_, width, scale)| {
        (f64::from(width) / scale) as f32 - 110.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_confirmation_is_the_exact_word() {
        assert_eq!(RESET_CONFIRMATION, "RESET");
        assert!(HELLO_UNAVAILABLE.contains("Reset the vault"));
    }

    #[test]
    fn request_routing_classifies_every_passwords_kind() {
        // Generate/copyGenerated are immediate (no Hello); export is its own
        // forced-reauth route; audit goes through the managed Hello flow.
        for (kind, route) in [
            ("passwords.list", PasswordRoute::List),
            ("passwords.lock", PasswordRoute::Lock),
            ("passwords.resetVault", PasswordRoute::ResetVault),
            ("passwords.delete", PasswordRoute::Delete),
            ("passwords.removeNever", PasswordRoute::RemoveNever),
            ("passwords.generate", PasswordRoute::Generate),
            ("passwords.copyGenerated", PasswordRoute::CopyGenerated),
            ("passwords.export", PasswordRoute::Export),
            ("passwords.audit", PasswordRoute::Audit),
            ("passwords.unlock", PasswordRoute::Unlock),
            ("passwords.reveal", PasswordRoute::Reveal),
            ("passwords.copy", PasswordRoute::Copy),
            ("passwords.edit", PasswordRoute::Edit),
            ("passwords.import", PasswordRoute::Import),
            ("passwords.nope", PasswordRoute::Unknown),
            ("bookmarks.export", PasswordRoute::Unknown),
            ("", PasswordRoute::Unknown),
        ] {
            assert_eq!(route_password_request(kind), route, "{kind}");
        }
    }

    #[test]
    fn payload_id_parsing_and_the_export_private_gate() {
        assert_eq!(payload_id(&json!({ "id": 42 })).unwrap(), 42);
        assert!(payload_id(&json!({})).is_err());
        assert!(payload_id(&json!({ "id": "42" })).is_err());
        assert!(export_allowed(false));
        assert!(
            !export_allowed(true),
            "export is refused in private windows"
        );
    }

    fn pending(attempts: u8) -> PendingSuggestion {
        PendingSuggestion {
            origin: "https://example.com".into(),
            constraints: SignupConstraints {
                fields: 1,
                min_length: None,
                max_length: None,
            },
            generation: 3,
            epoch: 5,
            attempts,
        }
    }

    #[test]
    fn signup_decision_covers_every_status_and_attempt_count() {
        use SignupFillStatus::{Filled, Invalid, NoField};
        for attempts in [0u8, 1, 2] {
            let pending = pending(attempts);
            assert_eq!(
                signup_decision(Some(&pending), true, Filled),
                SignupDecision::Done,
                "filled attempts={attempts}"
            );
            assert_eq!(
                signup_decision(Some(&pending), true, NoField),
                SignupDecision::ToastNoField,
                "no-field attempts={attempts}"
            );
            let expected = if attempts == 0 {
                SignupDecision::Retry
            } else {
                SignupDecision::ToastRules
            };
            assert_eq!(
                signup_decision(Some(&pending), true, Invalid),
                expected,
                "invalid attempts={attempts}"
            );
        }
        // Nothing pending, or a different origin: always ignore.
        for status in [Filled, Invalid, NoField] {
            assert_eq!(signup_decision(None, true, status), SignupDecision::Ignore);
            assert_eq!(
                signup_decision(Some(&pending(0)), false, status),
                SignupDecision::Ignore
            );
        }
    }

    #[test]
    fn signup_click_is_rejected_on_any_stale_dimension() {
        // tab=7 active, generation 3, epoch 5, origin example.com.
        let valid = suggest_click_valid(
            7,
            7,
            3,
            Some(3),
            5,
            Some(5),
            "https://example.com",
            Some("https://example.com"),
        );
        assert!(valid);
        // Wrong recorded/active tab.
        assert!(!suggest_click_valid(
            8,
            7,
            3,
            Some(3),
            5,
            Some(5),
            "https://example.com",
            Some("https://example.com"),
        ));
        // Tab no longer active.
        assert!(!suggest_click_valid(
            7,
            9,
            3,
            Some(3),
            5,
            Some(5),
            "https://example.com",
            Some("https://example.com"),
        ));
        // Generation moved on (navigation / engine restart).
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            Some(4),
            5,
            Some(5),
            "https://example.com",
            Some("https://example.com"),
        ));
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            None,
            5,
            Some(5),
            "https://example.com",
            Some("https://example.com"),
        ));
        // Document epoch moved on (reload / document replaced).
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            Some(3),
            5,
            Some(6),
            "https://example.com",
            Some("https://example.com"),
        ));
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            Some(3),
            5,
            None,
            "https://example.com",
            Some("https://example.com"),
        ));
        // Origin no longer matches the recorded signup origin.
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            Some(3),
            5,
            Some(5),
            "https://example.com",
            Some("https://other.example"),
        ));
        assert!(!suggest_click_valid(
            7,
            7,
            3,
            Some(3),
            5,
            Some(5),
            "https://example.com",
            None,
        ));
    }

    #[test]
    fn signup_form_is_invalidated_by_navigation_or_document_change() {
        let form = SignupForm {
            generation: 3,
            epoch: 5,
            url: "https://example.com/signup".into(),
            origin: "https://example.com".into(),
            constraints: SignupConstraints::default(),
        };
        assert!(signup_form_still_current(
            &form,
            Some(3),
            Some(5),
            Some("https://example.com/signup"),
        ));
        // Navigation to another URL on the same origin.
        assert!(!signup_form_still_current(
            &form,
            Some(3),
            Some(5),
            Some("https://example.com/other"),
        ));
        // Document replaced (epoch bump) at the same URL.
        assert!(!signup_form_still_current(
            &form,
            Some(3),
            Some(6),
            Some("https://example.com/signup"),
        ));
        // View recreated (generation bump).
        assert!(!signup_form_still_current(
            &form,
            Some(4),
            Some(5),
            Some("https://example.com/signup"),
        ));
        // View/tab gone.
        assert!(!signup_form_still_current(&form, None, None, None));
    }

    #[test]
    fn generate_request_parsing_rejects_bad_options() {
        use super::generator::GeneratorOptions;
        assert!(GeneratorOptions::from_json(&json!({ "length": 20 })).is_ok());
        assert!(GeneratorOptions::from_json(&json!({ "length": 7 })).is_err());
        assert!(GeneratorOptions::from_json(&json!({ "length": 65 })).is_err());
        assert!(
            GeneratorOptions::from_json(&json!({
                "lower": false, "upper": false, "digits": false, "symbols": false
            }))
            .is_err()
        );
    }
}
