//! Native WebView2 find with Manul-owned chrome.

use std::{cell::Cell, rc::Rc};

use webview2_com::{
    FindActiveMatchIndexChangedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2_2, ICoreWebView2_28, ICoreWebView2Environment15,
        ICoreWebView2Find,
    },
};
use windows::core::{HSTRING, Interface};

use crate::{EngineError, Result, TabEvent, TabView, engine_error};

#[derive(Default)]
pub(crate) struct TabFind(Option<Finder>, pub(crate) Rc<Cell<bool>>);

struct Finder {
    native: ICoreWebView2Find,
    environment: ICoreWebView2Environment15,
    searching: Rc<Cell<bool>>,
    request: Rc<Cell<u64>>,
    emit: Rc<dyn Fn(TabEvent)>,
}

fn report_matches(
    native: &ICoreWebView2Find,
    emit: &dyn Fn(TabEvent),
) -> windows::core::Result<()> {
    let (mut active, mut count) = (0, 0);
    unsafe {
        native.ActiveMatchIndex(&mut active)?;
        native.MatchCount(&mut count)?;
    }
    // WebView2 reports a one-based ordinal, or zero for no active match.
    emit(TabEvent::FindResult {
        active: active.max(0) - 1,
        count,
    });
    Ok(())
}

pub(crate) fn register(
    core: &ICoreWebView2,
    emit: Rc<dyn Fn(TabEvent)>,
) -> windows::core::Result<TabFind> {
    // Older runtimes can still browse; opening Find reports the missing API.
    let Ok(core28) = core.cast::<ICoreWebView2_28>() else {
        return Ok(TabFind::default());
    };
    let environment = unsafe { core.cast::<ICoreWebView2_2>()?.Environment()? };
    let Ok(environment) = environment.cast::<ICoreWebView2Environment15>() else {
        return Ok(TabFind::default());
    };
    let native = unsafe { core28.Find()? };
    let searching = Rc::new(Cell::new(false));
    let report = {
        let searching = searching.clone();
        let emit = emit.clone();
        move |sender: Option<ICoreWebView2Find>, _| {
            if let Some(sender) = sender.filter(|_| searching.get()) {
                report_matches(&sender, &*emit)?;
            }
            Ok(())
        }
    };
    unsafe {
        native.add_MatchCountChanged(
            &FindMatchCountChangedEventHandler::create(Box::new(report.clone())),
            &mut 0,
        )?;
        native.add_ActiveMatchIndexChanged(
            &FindActiveMatchIndexChangedEventHandler::create(Box::new(report)),
            &mut 0,
        )?;
    }
    Ok(TabFind(
        Some(Finder {
            native,
            environment,
            searching,
            request: Rc::default(),
            emit,
        }),
        Rc::default(),
    ))
}

impl TabView {
    pub fn set_find_escape_enabled(&self, enabled: bool) {
        self.find.1.set(enabled);
    }

    pub fn find_start(&self, text: &str, match_case: bool) -> Result<()> {
        if text.is_empty() {
            return self.find_stop();
        }
        let finder = self
            .find
            .0
            .as_ref()
            .ok_or_else(|| EngineError("Find requires a newer WebView2 runtime".into()))?;
        unsafe {
            let options = finder
                .environment
                .CreateFindOptions()
                .map_err(engine_error)?;
            options
                .SetFindTerm(&HSTRING::from(text))
                .map_err(engine_error)?;
            options
                .SetIsCaseSensitive(match_case)
                .map_err(engine_error)?;
            options
                .SetSuppressDefaultFindDialog(true)
                .map_err(engine_error)?;
            options
                .SetShouldHighlightAllMatches(true)
                .map_err(engine_error)?;
            let request = finder.request.clone();
            let expected = request.get().wrapping_add(1);
            request.set(expected);
            let searching = finder.searching.clone();
            let native = finder.native.clone();
            let emit = finder.emit.clone();
            finder.searching.set(true);
            let started = finder.native.Start(
                &options,
                &FindStartCompletedHandler::create(Box::new(move |result| {
                    if request.get() == expected && searching.get() {
                        match result {
                            Ok(()) => report_matches(&native, &*emit)?,
                            Err(error) => eprintln!("Manul find: {error}"),
                        }
                    }
                    Ok(())
                })),
            );
            if let Err(error) = started {
                finder.searching.set(false);
                return Err(engine_error(error));
            }
        }
        Ok(())
    }

    pub fn find_next(&self) -> Result<()> {
        if let Some(finder) = self.find.0.as_ref().filter(|finder| finder.searching.get()) {
            unsafe { finder.native.FindNext() }.map_err(engine_error)?;
        }
        Ok(())
    }

    pub fn find_previous(&self) -> Result<()> {
        if let Some(finder) = self.find.0.as_ref().filter(|finder| finder.searching.get()) {
            unsafe { finder.native.FindPrevious() }.map_err(engine_error)?;
        }
        Ok(())
    }

    pub fn find_stop(&self) -> Result<()> {
        if let Some(finder) = self
            .find
            .0
            .as_ref()
            .filter(|finder| finder.searching.replace(false))
        {
            unsafe { finder.native.Stop() }.map_err(engine_error)?;
        }
        Ok(())
    }
}
