//! Alt+Shift+Z with chrome (toolbar) focus must reach `zapper-key`, whatever
//! case the platform reports for the letter. Runs headless on Slint's software
//! renderer, so it needs no window on screen.

use std::{cell::Cell, rc::Rc};

use manul_ui::slint::{
    self, ComponentHandle,
    platform::{
        Key, Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn press(window: &slint::Window, keys: &[slint::SharedString]) {
    for key in keys {
        window.dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
    }
    for key in keys.iter().rev() {
        window.dispatch_event(WindowEvent::KeyReleased { text: key.clone() });
    }
}

// One test: the Slint platform can be set once per process and is
// bound to the thread that created the window.
#[test]
fn alt_shift_z_fires_zapper_key_for_upper_and_lower_case_only() {
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(surface))).expect("platform set once");
    let app = manul_ui::create_window().expect("window");
    app.show().expect("show");
    let fired = Rc::new(Cell::new(0));
    app.on_zapper_key({
        let fired = fired.clone();
        move || fired.set(fired.get() + 1)
    });
    let window = app.window();
    let (alt, shift, control) = (
        slint::SharedString::from(Key::Alt),
        slint::SharedString::from(Key::Shift),
        slint::SharedString::from(Key::Control),
    );

    for letter in ["Z", "z"] {
        fired.set(0);
        press(window, &[alt.clone(), shift.clone(), letter.into()]);
        assert_eq!(fired.get(), 1, "Alt+Shift+{letter}");
    }
    for (keys, name) in [
        (
            vec![control.clone(), alt.clone(), shift.clone(), "Z".into()],
            "Ctrl+Alt+Shift+Z",
        ),
        (vec![alt.clone(), "z".into()], "Alt+Z"),
        (
            vec![control.clone(), shift.clone(), "Z".into()],
            "Ctrl+Shift+Z",
        ),
    ] {
        fired.set(0);
        press(window, &keys);
        assert_eq!(fired.get(), 0, "{name} must not open the Zapper");
    }
}
