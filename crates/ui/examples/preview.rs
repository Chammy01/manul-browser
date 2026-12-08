use std::rc::Rc;

use manul_ui::slint::{Color, ComponentHandle, Model, VecModel};
use manul_ui::{GroupData, TabData};

fn main() -> Result<(), manul_ui::slint::PlatformError> {
    if std::env::args().nth(1).as_deref() == Some("shields") {
        let panel = manul_ui::ShieldsPanel::new()?;
        panel.set_host("quietweb.org".into());
        panel.set_has_site(true);
        panel.set_blocked_count(14);
        panel.set_upgrade_count(3);
        panel.set_stripped_count(2);
        panel.set_list_age("Filter lists updated just now".into());
        panel.set_rule_count("123456 rules".into());
        let weak = panel.as_weak();
        panel.on_dismiss(move || {
            if let Some(panel) = weak.upgrade() {
                let _ = panel.hide();
            }
        });
        return panel.run();
    }
    let window = manul_ui::create_window()?;
    let tabs = Rc::new(VecModel::from(vec![
        tab(
            1,
            1,
            "The Quiet Web — Independent Tech Journal",
            "https://quietweb.org/articles/fast-private-browsing",
        ),
        TabData {
            loading: true,
            ..tab(
                2,
                1,
                "Browser Speed Benchmarks",
                "https://quietweb.org/benchmarks",
            )
        },
        tab(3, 2, "Manul — New Tab", ""),
        TabData {
            sleeping: true,
            ..tab(4, 2, "Weekend reading", "https://example.org/reading")
        },
        tab(
            5,
            -1,
            "The Rust Programming Language",
            "https://www.rust-lang.org/",
        ),
        tab(6, -1, "Slint Documentation", "https://docs.slint.dev/"),
    ]));
    let groups = Rc::new(VecModel::from(vec![
        GroupData {
            id: 1,
            name: "Research".into(),
            color: Color::from_rgb_u8(0x34, 0xc7, 0xb6),
            collapsed: false,
        },
        GroupData {
            id: 2,
            name: "Personal".into(),
            color: Color::from_rgb_u8(0xbd, 0xa0, 0xff),
            collapsed: false,
        },
    ]));
    window.set_tabs(tabs.clone().into());
    window.set_groups(groups.clone().into());
    window.set_address_text(tabs.row_data(0).expect("first sample tab").url);
    window.set_can_go_back(true);
    window.set_is_secure(true);
    window.set_shields_blocked_count(14);

    window.on_toggle_group_collapsed(move |id| {
        if let Some((index, mut group)) =
            groups.iter().enumerate().find(|(_, group)| group.id == id)
        {
            group.collapsed = !group.collapsed;
            groups.set_row_data(index, group);
        }
    });

    let weak = window.as_weak();
    window.on_select_tab(move |id| {
        for (index, mut tab) in tabs.iter().enumerate() {
            let active = tab.id == id;
            if active && let Some(window) = weak.upgrade() {
                window.set_address_text(tab.url.clone());
                window.set_is_secure(tab.url.starts_with("https://"));
                window.set_is_loading(tab.loading);
            }
            if tab.active != active {
                tab.active = active;
                tabs.set_row_data(index, tab);
            }
        }
    });

    let weak = window.as_weak();
    window.on_minimize_window(move || {
        if let Some(window) = weak.upgrade() {
            window.window().set_minimized(true);
        }
    });
    let weak = window.as_weak();
    window.on_toggle_maximize_window(move || {
        if let Some(window) = weak.upgrade() {
            let maximized = !window.window().is_maximized();
            window.window().set_maximized(maximized);
            window.set_is_maximized(maximized);
        }
    });
    let weak = window.as_weak();
    window.on_close_window(move || {
        if let Some(window) = weak.upgrade() {
            window.hide().expect("close preview window");
        }
    });

    window.run()
}

fn tab(id: i32, group_id: i32, title: &str, url: &str) -> TabData {
    TabData {
        id,
        group_id,
        title: title.into(),
        url: url.into(),
        active: id == 1,
        ..TabData::default()
    }
}
