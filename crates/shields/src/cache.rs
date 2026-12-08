use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{Engine, ListRuleCount, ListStatus, ShieldsConfig, build_engine, count_rules};

/// Legacy pre-rebrand file magic; kept so existing filter caches stay valid.
const MAGIC: &[u8; 8] = b"VELINSH1";
const HEADER_LEN: usize = 36;
const MAX_CACHE_SIZE: u64 = 128 * 1024 * 1024;
// An optional comment prefix in the raw fallback keeps older caches readable.
const LIST_PREFIX: &str = "! Manul list count: ";
const MAX_LIST_METADATA: u64 = 4096;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct Header {
    downloaded_at: SystemTime,
    rule_count: usize,
    engine_len: usize,
}

fn path(config: &ShieldsConfig) -> PathBuf {
    config.data_dir.join("filters.cache")
}

fn invalid_cache() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid filter cache")
}

fn read_header(file: &mut File) -> io::Result<Header> {
    let size = file.metadata()?.len();
    let mut bytes = [0; HEADER_LEN];
    file.read_exact(&mut bytes)?;
    let seconds = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let nanos = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let count = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
    let engine_len = u64::from_le_bytes(bytes[28..36].try_into().unwrap());
    if &bytes[..8] != MAGIC
        || nanos >= 1_000_000_000
        || size > MAX_CACHE_SIZE
        || engine_len >= size.saturating_sub(HEADER_LEN as u64)
    {
        return Err(invalid_cache());
    }
    Ok(Header {
        downloaded_at: UNIX_EPOCH
            .checked_add(Duration::new(seconds, nanos))
            .ok_or_else(invalid_cache)?,
        rule_count: usize::try_from(count).map_err(|_| invalid_cache())?,
        engine_len: engine_len as usize,
    })
}

pub(super) fn last_updated(config: &ShieldsConfig) -> Option<SystemTime> {
    let mut file = File::open(path(config)).ok()?;
    Some(read_header(&mut file).ok()?.downloaded_at)
}

pub(super) fn load(config: &ShieldsConfig) -> io::Result<Option<(Engine, ListStatus)>> {
    let mut file = match File::open(path(config)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let header = read_header(&mut file)?;
    let mut serialized = vec![0; header.engine_len];
    file.read_exact(&mut serialized)?;
    let raw_start = file.stream_position()?;
    let mut prefix = Vec::new();
    (&mut file)
        .take(MAX_LIST_METADATA)
        .read_to_end(&mut prefix)?;
    let per_list = String::from_utf8_lossy(&prefix)
        .split_inclusive('\n')
        .map_while(|line| {
            let (rules, name) = line
                .strip_suffix('\n')?
                .strip_prefix(LIST_PREFIX)?
                .split_once('\t')?;
            Some(ListRuleCount {
                name: name.to_owned(),
                rules: rules.parse().ok()?,
            })
        })
        .collect();
    let mut engine = Engine::default();
    let rule_count = match engine.deserialize(&serialized) {
        Ok(()) => header.rule_count,
        Err(error) => {
            eprintln!("Manul Shields could not reload the serialized engine: {error}");
            drop(serialized);
            file.seek(SeekFrom::Start(raw_start))?;
            let mut raw = String::new();
            file.take(MAX_CACHE_SIZE).read_to_string(&mut raw)?;
            let count = count_rules(&raw);
            if count == 0 {
                return Err(invalid_cache());
            }
            engine = build_engine(&raw);
            count
        }
    };
    Ok(Some((
        engine,
        ListStatus {
            rule_count,
            per_list,
            last_updated: Some(header.downloaded_at),
        },
    )))
}

pub(super) fn save(
    config: &ShieldsConfig,
    serialized: &[u8],
    status: &ListStatus,
    downloaded_at: SystemTime,
    text: &str,
) -> io::Result<()> {
    let timestamp = downloaded_at
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let mut metadata = Vec::new();
    for list in &status.per_list {
        writeln!(metadata, "{LIST_PREFIX}{}\t{}", list.rules, list.name)?;
    }
    if HEADER_LEN + serialized.len() + metadata.len() + text.len() > MAX_CACHE_SIZE as usize {
        return Err(invalid_cache());
    }
    fs::create_dir_all(&config.data_dir)?;
    let (temp, mut file) = create_temp(&config.data_dir)?;
    // Store the metadata, serialized engine and raw fallback in one atomic snapshot.
    let result = (|| {
        file.write_all(MAGIC)?;
        file.write_all(&timestamp.as_secs().to_le_bytes())?;
        file.write_all(&timestamp.subsec_nanos().to_le_bytes())?;
        file.write_all(&(status.rule_count as u64).to_le_bytes())?;
        file.write_all(&(serialized.len() as u64).to_le_bytes())?;
        file.write_all(serialized)?;
        file.write_all(&metadata)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    })();
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, path(config)));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn create_temp(dir: &Path) -> io::Result<(PathBuf, File)> {
    loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("filters-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}
