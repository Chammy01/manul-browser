//! M5 password manager.
//! CONTRACT: PasswordsState, PasswordsAction and Browser's existing password
//! handlers keep their frozen entry points. Filling requires a user action,
//! persistence refuses private writes, and management secrets require Hello.

mod import;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use manul_engine::{SecretString, TabEvent, TabView, internal_url};
use manul_storage::{Credential, NewCredential, SaveOutcome};
use manul_ui::{AccountRow, AppWindow, PasswordFillPopup, PasswordSavePrompt};
use serde_json::{Value, json};
use slint::{
    CloseRequestResponse, ComponentHandle, ModelRc, PhysicalPosition, SharedString, VecModel,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};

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
    last_prompt: RefCell<HashMap<i32, Instant>>,
    popup: Option<Popup>,
    next_popup: u64,
    access: RefCell<Access>,
}

struct FormDocument {
    generation: u64,
    epoch: u64,
    url: String,
}

enum Popup {
    Fill {
        serial: u64,
        window: PasswordFillPopup,
        tab: i32,
        generation: u64,
        origin: String,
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
}

/// Work that waits for the one Windows Hello prompt (spec 4.3).
pub(super) enum Pending {
    Manage(Management),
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

pub(super) enum PasswordsAction {
    KeyClicked(f32),
    Fill,
    Choose(u64, i32),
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
        let accounts = self.store.credentials_for(&origin)?;
        let serial = self.new_popup()?;
        let popup = PasswordFillPopup::new()?;
        manul_ui::themed(&popup);
        let height = 112 + 46 * accounts.len().min(5) as u32;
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
        popup.on_dismiss(self.popup_dismiss(popup.window(), serial));
        show_owned(window, popup.window(), anchor, 320.0)?;
        popup.invoke_focus_list();
        self.passwords.popup = Some(Popup::Fill {
            serial,
            window: popup,
            tab: id,
            generation,
            origin,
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
        window.set_key_visible(saved || self.passwords.forms.borrow().contains_key(&tab.id));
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
        let id = || payload["id"].as_i64().ok_or("Choose a saved password.");
        let kind = request["type"].as_str().unwrap_or_default();
        let operation = match kind {
            "passwords.list" => {
                let rows: Vec<_> = self.store.credentials()?.into_iter().map(|row| json!({
                    "id": row.id, "origin": row.origin, "username": row.username, "lastUsed": row.last_used_at,
                })).collect();
                return Ok(Some(json!({
                    "rows": rows,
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
            "passwords.lock" => {
                self.vault.lock();
                self.passwords.access.borrow_mut().verifying = None;
                return Ok(Some(Value::Null));
            }
            "passwords.resetVault" => {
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
                self.publish_passwords(window);
                self.notify_pages(window, PageData::Passwords)?;
                return Ok(Some(Value::Null));
            }
            "passwords.delete" | "passwords.removeNever" => {
                if self.persist.is_private() {
                    return Err("Manage saved passwords in a regular window.".into());
                }
                if kind == "passwords.delete" {
                    self.store.delete_credential(id()?)?;
                } else {
                    self.store
                        .remove_never_save(payload["origin"].as_str().ok_or("Choose a site.")?)?;
                }
                self.publish_passwords(window);
                self.notify_pages(window, PageData::Passwords)?;
                return Ok(Some(Value::Null));
            }
            "passwords.unlock" => Operation::Unlock,
            "passwords.reveal" => Operation::Reveal(id()?),
            "passwords.copy" => Operation::Copy(id()?),
            "passwords.edit" => {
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
            "passwords.import" => {
                Operation::Import(payload["overwrite"].as_bool().unwrap_or(false))
            }
            _ => return Err("Unknown password action.".into()),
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
                self.notify_pages(window, PageData::Passwords)?;
                Value::Null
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
}
