// Dev tool: dump the YouTube script generated from the real lists + library.
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let config = manul_shields::ShieldsConfig {
        data_dir: dir.into(),
    };
    let update = manul_shields::download_lists(
        &config,
        &[],
        &manul_shields::library::never_verify(),
    )
    .unwrap();
    let mut shields = manul_shields::Shields::new(config);
    shields.install_update(update).unwrap();
    let url = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "https://www.youtube.com/watch?v=x".into());
    println!(
        "{}",
        shields.page_cosmetics(&url).script.unwrap_or_default()
    );
}
