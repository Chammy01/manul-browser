//! Sanitized site favicons for native chrome and internal pages.

use std::{
    collections::HashMap,
    io::Read,
    net::IpAddr,
    sync::mpsc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ureq::{
    Agent, Error,
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};

use manul_ui::AppWindow;
use png::{BitDepth, ColorType, Decoder, Encoder, Limits, Transformations};
use serde_json::Value;
use slint::{Image, SharedPixelBuffer};

use super::{AppResult, Browser, pages::PageData, unix_now, web_host};

const MAX_BYTES: usize = 256 * 1024;
const MAX_SIDE: usize = 64;

struct Favicon {
    png: Vec<u8>,
    image: Image,
}

#[derive(Default)]
pub(super) struct FaviconState {
    cache: HashMap<String, Favicon>,
    tile_jobs: Vec<TileJob>,
    tile_timer: slint::Timer,
}

impl FaviconState {
    pub(super) fn image_for(&self, url: &str) -> Option<Image> {
        let host = web_host(url)?;
        Some(self.cache.get(host.as_ref())?.image.clone())
    }
}

impl Browser {
    pub(super) fn discover_tile_icon(&mut self, id: i32) -> AppResult {
        if self.persist.is_private() {
            return Ok(());
        }
        let Some(view) = self.views.get(&id) else {
            return Ok(());
        };
        let Some(page) = self
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| &tab.record.url)
        else {
            return Ok(());
        };
        let Some(host) = web_host(page).map(|host| host.into_owned()) else {
            return Ok(());
        };
        let Some(site) = psl::domain_str(&host).map(str::to_owned) else {
            return Ok(());
        };
        let claim = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        if !self.store.claim_tile_icon(&site, claim)? {
            return Ok(());
        }
        let (sender, result) = mpsc::channel();
        let fetch_site = site.clone();
        view.view.discover_tile_icon(page, move |url| {
            if let Some(url) = url {
                let _ = std::thread::Builder::new()
                    .name("manul-tile-icon".into())
                    .spawn(move || {
                        if let Some(png) = fetch_tile_icon(&fetch_site, &url) {
                            let _ = sender.send(png);
                        }
                    });
            }
        })?;
        self.favicons.tile_jobs.push(TileJob {
            host,
            site,
            claim,
            result,
        });
        if !self.favicons.tile_timer.running() {
            let dispatch = std::rc::Rc::downgrade(&self.dispatch);
            self.favicons.tile_timer.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(100),
                move || {
                    if let Some(dispatch) = dispatch.upgrade() {
                        dispatch.send(super::Action::TileIconsReady);
                    }
                },
            );
        }
        Ok(())
    }

    pub(super) fn install_tile_icons(&mut self) -> AppResult {
        let mut ready = Vec::new();
        self.favicons
            .tile_jobs
            .retain(|job| match job.result.try_recv() {
                Ok(png) => {
                    ready.push((job.host.clone(), job.site.clone(), job.claim, png));
                    false
                }
                Err(mpsc::TryRecvError::Empty) => true,
                Err(mpsc::TryRecvError::Disconnected) => false,
            });
        if self.favicons.tile_jobs.is_empty() {
            self.favicons.tile_timer.stop();
        }
        for (host, site, claim, bytes) in ready {
            if let Some(icon) = sanitize(&bytes)
                && self.store.referenced_favicon_hosts()?.contains(&host)
                && self.store.set_tile_icon(&host, &site, &icon.png, claim)?
            {
                self.broadcast_pages(PageData::NewTab);
            }
        }
        Ok(())
    }

    pub(super) fn tile_icon(&self, host: &str) -> AppResult<Option<String>> {
        for candidate in with_www_fallback(host) {
            if let Some(png) = self.store.tile_icon(&candidate)? {
                return Ok(Some(format!("data:image/png;base64,{}", base64(&png))));
            }
        }
        Ok(None)
    }

    pub(super) fn favicon_event(&mut self, window: &AppWindow, id: i32, png: Vec<u8>) -> AppResult {
        let Some(host) = self
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .and_then(|tab| web_host(&tab.record.url))
            .map(|host| host.into_owned())
        else {
            return Ok(());
        };
        let Some(icon) = sanitize(&png) else {
            return Ok(());
        };
        if self
            .favicons
            .cache
            .get(&host)
            .is_some_and(|old| old.png == icon.png)
        {
            return Ok(());
        }

        if let Err(error) = self.persist.set_favicon(&host, &icon.png, unix_now()) {
            eprintln!("Manul: saving favicon: {error}");
        }
        self.favicons.cache.insert(host.clone(), icon);
        self.publish_tab(id);
        for tab in &self.tabs.tabs {
            if tab.id != id && web_host(&tab.record.url).as_deref() == Some(&host) {
                self.publish_tab(tab.id);
            }
        }
        self.refresh_palette_favicons();
        for page in [PageData::NewTab, PageData::Bookmarks, PageData::History] {
            if self.persist.is_private() {
                self.notify_pages(window, page)?;
            } else {
                self.broadcast_pages(page);
            }
        }
        Ok(())
    }

    pub(super) fn stored_favicon_image(&self, url: &str) -> Option<Image> {
        let host = web_host(url)?;
        let png = with_www_fallback(&host)
            .into_iter()
            .find_map(|host| self.store.favicon(&host).ok().flatten())?;
        let (pixels, width, height) = decode_rgba(&png)?;
        Some(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
            &pixels,
            width as u32,
            height as u32,
        )))
    }

    pub(super) fn favicons_request(&mut self, request: Value) -> AppResult<Value> {
        let Some(hosts) = request["payload"]["hosts"].as_array() else {
            return Err("favicons.get requires a hosts array".into());
        };
        let mut icons = serde_json::Map::new();
        for host in hosts.iter().take(200).filter_map(Value::as_str) {
            let key = host.trim_end_matches('.').to_ascii_lowercase();
            let mut found = None;
            for candidate in with_www_fallback(&key) {
                found = match self.favicons.cache.get(&candidate) {
                    Some(icon) => Some(icon.png.clone()),
                    None => self.store.favicon(&candidate)?,
                };
                if found.is_some() {
                    break;
                }
            }
            let Some(png) = found else { continue };
            icons.insert(
                host.to_owned(),
                format!("data:image/png;base64,{}", base64(&png)).into(),
            );
        }
        Ok(Value::Object(icons))
    }

    pub(super) fn favicons_history_cleared(&mut self, since: Option<i64>) -> AppResult {
        if since.is_none() {
            self.store.clear_favicons()?;
            self.favicons.cache.clear();
        } else {
            self.store.prune_favicons()?;
            let retained = self.store.referenced_favicon_hosts()?;
            self.favicons
                .cache
                .retain(|host, _| retained.contains(host));
        }
        for tab in &self.tabs.tabs {
            self.publish_tab(tab.id);
        }
        self.refresh_palette_favicons();
        for page in [PageData::NewTab, PageData::Bookmarks, PageData::History] {
            self.broadcast_pages(page);
        }
        self.broadcast(|| super::Action::FaviconsCleared);
        Ok(())
    }

    /// Load stored favicons for the restored tabs so lazy (not yet loaded)
    /// tabs show their icon instead of the letter after a restart.
    pub(super) fn warm_favicons(&mut self) {
        for tab in &self.tabs.tabs {
            let Some(host) = web_host(&tab.record.url).map(|host| host.to_string()) else {
                continue;
            };
            if self.favicons.cache.contains_key(&host) {
                continue;
            }
            let Some(png) = with_www_fallback(&host)
                .into_iter()
                .find_map(|candidate| self.store.favicon(&candidate).ok().flatten())
            else {
                continue;
            };
            if let Some((pixels, width, height)) = decode_rgba(&png) {
                let image = Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
                    &pixels,
                    width as u32,
                    height as u32,
                ));
                self.favicons.cache.insert(host, Favicon { png, image });
            }
        }
    }

    /// Another window cleared history: keep only cached favicons the store
    /// still has. Private windows keep theirs (they were never stored).
    pub(super) fn favicons_store_changed(&mut self) {
        if self.persist.is_private() {
            return;
        }
        let store = &self.store;
        let before = self.favicons.cache.len();
        self.favicons
            .cache
            .retain(|host, _| store.favicon(host).ok().flatten().is_some());
        if self.favicons.cache.len() != before {
            for tab in &self.tabs.tabs {
                self.publish_tab(tab.id);
            }
            self.refresh_palette_favicons();
        }
    }
}

struct TileJob {
    host: String,
    site: String,
    claim: i64,
    result: mpsc::Receiver<Vec<u8>>,
}

const MAX_REDIRECTS: usize = 3;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

fn tile_url(site: &str, value: &str) -> Option<Uri> {
    let value = value.split('#').next()?;
    if value.len() > 4096
        || value.contains('\\')
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return None;
    }
    let uri = value.parse::<Uri>().ok()?;
    let authority = uri.authority()?;
    let host = authority.host().trim_end_matches('.').to_ascii_lowercase();
    if uri.scheme_str() != Some("https")
        || authority.as_str().contains('@')
        || psl::domain_str(&host) != Some(site)
    {
        return None;
    }
    Some(uri)
}

fn tile_redirect(site: &str, base: &Uri, location: &str, followed: usize) -> Option<Uri> {
    if followed >= MAX_REDIRECTS {
        return None;
    }
    let target = location.split('#').next()?;
    if target.is_empty() {
        return None;
    }
    if target.starts_with("//") {
        return tile_url(site, &format!("https:{target}"));
    }
    // A colon in the first path segment denotes an absolute URI.
    if target.split(['/', '?']).next()?.contains(':') {
        return tile_url(site, target);
    }
    let path = if target.starts_with('/') {
        target.to_owned()
    } else if target.starts_with('?') {
        format!("{}{target}", base.path())
    } else {
        format!("{}/{target}", base.path().rsplit_once('/')?.0)
    };
    tile_url(site, &format!("https://{}{path}", base.authority()?))
}

fn public_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!((a, b), (0x2001, 0 | 0xdb8) | (0x2002 | 0x3fff, _))
        }
    }
}

#[derive(Debug, Default)]
struct PublicResolver(DefaultResolver);

impl Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        let addresses = self.0.resolve(uri, config, timeout)?;
        // Give the transport these same checked addresses, with no second DNS lookup.
        if addresses.iter().all(|address| public_ip(address.ip())) {
            Ok(addresses)
        } else {
            Err(Error::HostNotFound)
        }
    }
}

fn fetch_tile_icon(site: &str, url: &str) -> Option<Vec<u8>> {
    let mut uri = tile_url(site, url)?;
    let deadline = Instant::now() + FETCH_TIMEOUT;
    for followed in 0..=MAX_REDIRECTS {
        let timeout = deadline.checked_duration_since(Instant::now())?;
        let config = Config::builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build();
        // A fresh agent per hop shares neither connections nor cookies.
        let agent = Agent::with_parts(
            config,
            DefaultConnector::default(),
            PublicResolver::default(),
        );
        let response = agent.get(uri.clone()).call().ok()?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response.headers().get("location")?.to_str().ok()?;
            uri = tile_redirect(site, &uri, location, followed)?;
            continue;
        }
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        return (bytes.len() <= MAX_BYTES).then_some(bytes);
    }
    None
}

/// `host`, then the same host with "www." added or removed: a bookmark for
/// www.example.com should find the icon stored after a redirect to example.com.
fn with_www_fallback(host: &str) -> [String; 2] {
    let other = match host.strip_prefix("www.") {
        Some(bare) => bare.to_owned(),
        None => format!("www.{host}"),
    };
    [host.to_owned(), other]
}

fn decode_rgba(input: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    if input.len() > MAX_BYTES {
        return None;
    }
    let mut decoder = Decoder::new_with_limits(
        std::io::Cursor::new(input),
        Limits {
            bytes: 2 * 1024 * 1024,
        },
    );
    decoder.set_transformations(Transformations::normalize_to_color8());
    let info = decoder.read_header_info().ok()?;
    if info.width == 0 || info.height == 0 || info.width > 256 || info.height > 256 {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    let mut bytes = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut bytes).ok()?;
    reader.finish().ok()?;
    let mut rgba = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
    for pixel in bytes[..frame.buffer_size()].chunks_exact(frame.color_type.samples()) {
        rgba.extend_from_slice(&match pixel {
            [gray] => [*gray, *gray, *gray, 255],
            [gray, alpha] => [*gray, *gray, *gray, *alpha],
            [r, g, b] => [*r, *g, *b, 255],
            [r, g, b, a] => [*r, *g, *b, *a],
            _ => return None,
        });
    }
    Some((rgba, frame.width as usize, frame.height as usize))
}

fn sanitize(input: &[u8]) -> Option<Favicon> {
    let (rgba, width, height) = decode_rgba(input)?;
    let longest = width.max(height);
    let (pixels, width, height) = if longest > MAX_SIDE {
        let fit = |side: usize| ((side * MAX_SIDE + longest / 2) / longest).max(1);
        let (out_width, out_height) = (fit(width), fit(height));
        (
            downscale_rgba(&rgba, width, height, out_width, out_height),
            out_width,
            out_height,
        )
    } else {
        (rgba, width, height)
    };
    Some(Favicon {
        png: encode(&pixels, width as u32, height as u32)?,
        image: Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
            &pixels,
            width as u32,
            height as u32,
        )),
    })
}

fn downscale_rgba(
    rgba: &[u8],
    width: usize,
    height: usize,
    out_width: usize,
    out_height: usize,
) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(out_width * out_height * 4);
    let area = (width * height) as u32;
    for y in 0..out_height {
        for x in 0..out_width {
            let (left, right) = (x * width, (x + 1) * width);
            let (top, bottom) = (y * height, (y + 1) * height);
            let mut alpha = 0_u32;
            let mut rgb = [0_u32; 3];
            // Weight by each source pixel's overlap with this output box.
            // Weight colors by alpha too, so transparent edges stay clean.
            for sy in top / out_height..bottom.div_ceil(out_height) {
                let dy = bottom.min((sy + 1) * out_height) - top.max(sy * out_height);
                for sx in left / out_width..right.div_ceil(out_width) {
                    let dx = right.min((sx + 1) * out_width) - left.max(sx * out_width);
                    let index = (sy * width + sx) * 4;
                    let weight = (dx * dy) as u32 * u32::from(rgba[index + 3]);
                    alpha += weight;
                    for (channel, sum) in rgb.iter_mut().enumerate() {
                        *sum += u32::from(rgba[index + channel]) * weight;
                    }
                }
            }
            pixels.extend(rgb.map(|sum| ((sum + alpha / 2) / alpha.max(1)) as u8));
            pixels.push(((alpha + area / 2) / area) as u8);
        }
    }
    pixels
}

fn encode(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    let mut encoder = Encoder::new(&mut png, width, height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(png)
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or_default();
        let c = chunk.get(2).copied().unwrap_or_default();
        encoded.push(ALPHABET[(a >> 2) as usize] as char);
        encoded.push(ALPHABET[((a & 3) << 4 | b >> 4) as usize] as char);
        encoded.push(if chunk.len() >= 2 {
            ALPHABET[((b & 15) << 2 | c >> 6) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() == 3 {
            ALPHABET[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_urls_require_credential_free_same_site_https() {
        let site = "example.co.uk";
        assert!(tile_url(site, "https://static.example.co.uk/icon.png").is_some());
        for url in [
            "http://example.co.uk/icon.png",
            "https://example.co.uk.evil.net/icon.png",
            "https://a:secret@example.co.uk/icon.png",
            "https://example.co.uk@evil.net/icon.png",
            "https://127.0.0.1/icon.png",
            "https://[::1]/icon.png",
            "https://example.co.uk\\@evil.net/icon.png",
        ] {
            assert_eq!(tile_url(site, url), None, "{url}");
        }
    }

    #[test]
    fn every_tile_redirect_is_rechecked() {
        let site = "example.com";
        let base = tile_url(site, "https://www.example.com/assets/icon.png").unwrap();
        assert_eq!(
            tile_redirect(site, &base, "large.png", 2).unwrap().path(),
            "/assets/large.png"
        );
        assert!(tile_redirect(site, &base, "//cdn.example.com/large.png", 0).is_some());
        for target in [
            "//other.test/icon.png",
            "http://example.com/icon.png",
            "//[::1]/icon.png",
            "//u:p@example.com/icon.png",
        ] {
            assert_eq!(tile_redirect(site, &base, target, 0), None, "{target}");
        }
        assert_eq!(tile_redirect(site, &base, "/large.png", 3), None);
    }

    #[test]
    fn tile_resolution_only_allows_public_addresses() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "172.31.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "2002:7f00:1::",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        for address in ["8.8.8.8", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(public_ip(address.parse().unwrap()), "{address}");
        }
    }

    #[test]
    fn rejects_oversize_and_corrupt_pngs() {
        assert!(sanitize(&vec![0; MAX_BYTES + 1]).is_none());
        assert!(sanitize(&encode(&[0; 257 * 4], 257, 1).unwrap()).is_none());
        assert!(sanitize(&encode(&[0; 257 * 4], 1, 257).unwrap()).is_none());
        assert!(sanitize(b"invalid PNG").is_none());
        let mut png = encode(&[255; 16], 2, 2).unwrap();
        png.truncate(png.len() - 5);
        assert!(sanitize(&png).is_none());
    }

    #[test]
    fn preserves_native_pixels_at_or_below_limit() {
        for (width, height) in [(16, 16), (32, 32), (64, 64), (16, 32)] {
            let pixels = [200, 90, 10, 128].repeat(width * height);
            let png = encode(&pixels, width as u32, height as u32).unwrap();
            let icon = sanitize(&png).unwrap();
            assert_eq!(decode_rgba(&icon.png).unwrap(), (pixels, width, height));
        }
    }

    #[test]
    fn fits_larger_images_without_stretching() {
        for ((width, height), (out_width, out_height)) in [
            ((128, 128), (64, 64)),
            ((256, 256), (64, 64)),
            ((128, 48), (64, 24)),
            ((48, 128), (24, 64)),
            ((1, 256), (1, 64)),
        ] {
            let color = [255, 255, 255, 255];
            let png = encode(&color.repeat(width * height), width as u32, height as u32).unwrap();
            let icon = sanitize(&png).unwrap();
            assert_eq!(
                decode_rgba(&icon.png).unwrap(),
                (color.repeat(out_width * out_height), out_width, out_height)
            );
        }
    }

    #[test]
    fn downscaling_preserves_color_at_transparent_edges() {
        let pixels = [200, 90, 10, 128, 0, 0, 0, 0].repeat(64);
        let png = encode(&pixels, 128, 1).unwrap();
        let icon = sanitize(&png).unwrap();
        let (pixels, width, height) = decode_rgba(&icon.png).unwrap();
        assert_eq!((width, height), (64, 1));
        assert_eq!(pixels, [200, 90, 10, 64].repeat(64));
    }

    #[test]
    fn www_fallback_toggles_the_prefix() {
        assert_eq!(
            with_www_fallback("www.rust-lang.org"),
            ["www.rust-lang.org", "rust-lang.org"]
        );
        assert_eq!(
            with_www_fallback("rust-lang.org"),
            ["rust-lang.org", "www.rust-lang.org"]
        );
    }

    #[test]
    fn encodes_base64_with_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xfb, 0xff, 0xff]), "+///");
    }
}
