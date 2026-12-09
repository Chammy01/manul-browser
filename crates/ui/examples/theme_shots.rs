//! v0.1.7: headless screenshots of every Slint window type in every theme
//! (AGENTS.md Rule 11: no live GUI automation). Software renderer, no window
//! is ever shown on the desktop.
//!
//! cargo run -p manul-ui --example theme_shots -- <out-dir>
//! writes <out-dir>/<theme>/<Window>.png for all 6 themes x 11 windows.

use std::{cell::RefCell, path::Path, rc::Rc};

use manul_ui::slint::{
    Color, ComponentHandle, ModelRc, PhysicalSize, PlatformError, SharedString, VecModel,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType},
    },
};
use manul_ui::*;

thread_local! {
    static WINDOWS: RefCell<Vec<Rc<MinimalSoftwareWindow>>> = RefCell::default();
}

struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOWS.with(|list| list.borrow_mut().push(window.clone()));
        Ok(window)
    }
}

fn last_window() -> Rc<MinimalSoftwareWindow> {
    WINDOWS.with(|list| list.borrow().last().expect("a window was created").clone())
}

/// Show `component`, render it at `size` (or its preferred size) and save a PNG.
fn shoot<C: ComponentHandle>(dir: &Path, name: &str, component: &C, size: Option<(u32, u32)>) {
    component.show().expect("show");
    let window = last_window();
    if let Some((width, height)) = size {
        window.set_size(PhysicalSize::new(width, height));
    } else if window.size().width == 0 {
        window.set_size(PhysicalSize::new(420, 480));
    }
    let size = window.size();
    let mut pixels = vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    write_png(
        &dir.join(format!("{name}.png")),
        size.width,
        size.height,
        &pixels,
    );
    component.hide().expect("hide");
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items
            .iter()
            .map(|item| SharedString::from(*item))
            .collect::<Vec<_>>(),
    ))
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

fn app_window(private: bool) -> AppWindow {
    let window = create_window().expect("app window");
    let tabs = VecModel::from(vec![
        tab(
            1,
            1,
            "The Quiet Web: Independent Tech Journal",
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
        TabData {
            pinned: false,
            audio: 1,
            ..tab(3, -1, "Lo-fi radio", "https://radio.example/live")
        },
        TabData {
            sleeping: true,
            ..tab(4, -1, "Weekend reading", "https://example.org/reading")
        },
        tab(
            5,
            -1,
            "The Rust Programming Language",
            "https://www.rust-lang.org/",
        ),
    ]);
    let groups = VecModel::from(vec![GroupData {
        id: 1,
        name: "Research".into(),
        color: Color::from_rgb_u8(0x34, 0xc7, 0xb6),
        collapsed: false,
    }]);
    window.set_tabs(ModelRc::new(tabs));
    window.set_groups(ModelRc::new(groups));
    window.set_address_text("https://quietweb.org/articles/fast-private-browsing".into());
    window.set_can_go_back(true);
    window.set_is_secure(true);
    window.set_shields_blocked_count(14);
    window.set_private_window(private);
    window
}

fn shoot_all(dir: &Path) {
    std::fs::create_dir_all(dir).expect("output dir");

    shoot(dir, "AppWindow", &app_window(false), Some((1100, 220)));
    shoot(
        dir,
        "AppWindow-private",
        &app_window(true),
        Some((1100, 220)),
    );

    let panel = ShieldsPanel::new().expect("shields");
    themed(&panel);
    panel.set_host("quietweb.org".into());
    panel.set_has_site(true);
    panel.set_blocked_count(14);
    panel.set_upgrade_count(3);
    panel.set_stripped_count(2);
    panel.set_list_age("Filter lists updated just now".into());
    panel.set_rule_count("123456 rules".into());
    panel.set_permissions(ModelRc::new(VecModel::from(vec![
        PermissionRow {
            key: "camera".into(),
            label: "Camera".into(),
            allow: true,
        },
        PermissionRow {
            key: "geo".into(),
            label: "Location".into(),
            allow: false,
        },
    ])));
    shoot(dir, "ShieldsPanel", &panel, None);

    let palette = CommandPalette::new().expect("palette");
    themed(&palette);
    palette.set_query("rust".into());
    let rows = [
        "The Rust Programming Language",
        "Rust by Example",
        "crates.io: Rust Package Registry",
    ]
    .iter()
    .enumerate()
    .map(|(index, title)| PaletteRow {
        title: (*title).into(),
        detail: "rust-lang.org".into(),
        icon: "globe".into(),
        hint: if index == 0 {
            "Switch to tab".into()
        } else {
            SharedString::new()
        },
        badge: if index == 1 {
            "Bookmark".into()
        } else {
            SharedString::new()
        },
        badge_color: Color::from_rgb_u8(0x7c, 0xb7, 0xff),
        index: index as i32,
        top: index as f32 * 52.0,
        ..PaletteRow::default()
    })
    .collect::<Vec<_>>();
    palette.set_result_count(rows.len() as i32);
    palette.set_content_height(rows.len() as f32 * 52.0);
    palette.set_rows(ModelRc::new(VecModel::from(rows)));
    shoot(dir, "CommandPalette", &palette, None);

    let prompt = PermissionPrompt::new().expect("prompt");
    themed(&prompt);
    prompt.set_message("quietweb.org wants to use your camera".into());
    shoot(dir, "PermissionPrompt", &prompt, None);

    let menu = NewTabMenu::new().expect("new tab menu");
    themed(&menu);
    menu.set_containers(ModelRc::new(VecModel::from(vec![
        ContainerMenuRow {
            name: "Work".into(),
            color: Color::from_rgb_u8(0x34, 0xc7, 0xb6),
        },
        ContainerMenuRow {
            name: "Shopping".into(),
            color: Color::from_rgb_u8(0xbd, 0xa0, 0xff),
        },
    ])));
    shoot(dir, "NewTabMenu", &menu, None);

    let fill = PasswordFillPopup::new().expect("fill");
    themed(&fill);
    fill.set_site("quietweb.org".into());
    fill.set_accounts(ModelRc::new(VecModel::from(vec![
        AccountRow {
            username: "sam@quietweb.org".into(),
            last_used: "Used today".into(),
        },
        AccountRow {
            username: "reader".into(),
            last_used: "Used 3 weeks ago".into(),
        },
    ])));
    shoot(dir, "PasswordFillPopup", &fill, None);

    let save = PasswordSavePrompt::new().expect("save");
    themed(&save);
    save.set_site("quietweb.org".into());
    save.set_username("sam@quietweb.org".into());
    save.set_password("correct horse".into());
    shoot(dir, "PasswordSavePrompt", &save, None);

    let main_menu = MainMenu::new().expect("main menu");
    themed(&main_menu);
    main_menu.set_zoom_percent(100);
    shoot(dir, "MainMenu", &main_menu, None);

    let tab_menu = TabMenu::new().expect("tab menu");
    themed(&tab_menu);
    tab_menu.set_open(true);
    tab_menu.set_can_sleep(true);
    shoot(dir, "TabMenu", &tab_menu, None);

    let card = TabHoverCard::new().expect("hover card");
    themed(&card);
    card.set_open(true);
    card.set_tab_title("The Quiet Web: Independent Tech Journal".into());
    card.set_site("quietweb.org".into());
    card.set_container("Work".into());
    card.set_memory("84 MB".into());
    card.set_state("Active".into());
    card.set_can_sleep(true);
    shoot(dir, "TabHoverCard", &card, None);

    let downloads = DownloadsPopover::new().expect("downloads");
    themed(&downloads);
    downloads.set_open(true);
    downloads.set_names(strings(&[
        "manul-v0.1.7-setup.exe",
        "report.pdf",
        "photos.zip",
    ]));
    downloads.set_statuses(strings(&[
        "12.4 MB of 18 MB",
        "2.1 MB, done",
        "Failed: network error",
    ]));
    downloads.set_actions(strings(&["Pause", "SHA-256", "Retry"]));
    downloads.set_progress(ModelRc::new(VecModel::from(vec![0.68_f32, 1.0, 0.3])));
    shoot(dir, "DownloadsPopover", &downloads, None);
}

fn main() {
    manul_ui::slint::platform::set_platform(Box::new(Headless)).expect("platform");
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "theme-shots".into());
    for id in ThemeId::ALL {
        set_theme(id);
        shoot_all(&Path::new(&out).join(id.key()));
        println!("{}: 12 shots", id.key());
    }
}

// ---- minimal PNG writer (stored deflate; no extra dependencies) ----

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc32(&out[start..]);
    out.extend(crc.to_be_bytes());
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[PremultipliedRgbaColor]) {
    let mut raw = Vec::with_capacity((width * height * 3 + height) as usize);
    for row in pixels.chunks(width as usize) {
        raw.push(0);
        for pixel in row {
            // Opaque windows; transparent corners of popups composite on white.
            let a = u16::from(pixel.alpha);
            let mix = |c: u8| (u16::from(c) + (255 - a)) as u8;
            raw.extend([mix(pixel.red), mix(pixel.green), mix(pixel.blue)]);
        }
    }
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(block);
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    std::fs::write(path, png).expect("write png");
}
