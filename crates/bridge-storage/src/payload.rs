use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::read::DecoderReader;
use md5::{Digest as _, Md5};
use sha2::Sha256;

use crate::{FaultInjector, FaultPoint, Result, StorageError};

const MODEL_FORMATS: [&str; 3] = ["obj", "fbx", "stl"];
const ALLOWED_FORMATS: [&str; 11] = [
    "obj", "fbx", "stl", "mtl", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp",
];

#[derive(Clone, Copy, Debug)]
pub struct IncomingFile<'a> {
    pub filename: Option<&'a str>,
    pub format: &'a str,
    pub content: &'a str,
    pub md5: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageLimits {
    pub max_files: usize,
    pub max_file_size: u64,
    pub max_total_size: u64,
}

impl Default for StorageLimits {
    fn default() -> Self {
        Self {
            max_files: 64,
            max_file_size: 256 * 1024 * 1024,
            max_total_size: 256 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StagedFile {
    pub name: String,
    pub format: String,
    pub mime: String,
    pub decoded_size: u64,
    pub sha256: String,
    pub is_model: bool,
}

#[derive(Debug)]
pub(crate) struct StagedAsset {
    path: Option<PathBuf>,
    pub files: Vec<StagedFile>,
    pub payload_sha256: String,
    pub primary_model: String,
}

impl StagedAsset {
    pub fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("staged path must exist before publish")
    }

    pub fn mark_renamed(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    pub fn mark_published(&mut self) {
        self.path = None;
    }
}

impl Drop for StagedAsset {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub(crate) fn stage_asset(
    staging_root: &Path,
    files: &[IncomingFile<'_>],
    limits: StorageLimits,
    faults: &mut dyn FaultInjector,
) -> Result<StagedAsset> {
    if files.is_empty() {
        return Err(StorageError::EmptyAsset);
    }
    if files.len() > limits.max_files {
        return Err(StorageError::TooManyFiles);
    }

    let staging = create_unique_directory(staging_root, ".staging")?;
    let mut asset = StagedAsset {
        path: Some(staging),
        files: Vec::with_capacity(files.len()),
        payload_sha256: String::new(),
        primary_model: String::new(),
    };
    let mut names = HashSet::with_capacity(files.len());
    let mut total_size = 0_u64;

    for (index, incoming) in files.iter().enumerate() {
        let format = normalize_format(incoming.format)?;
        let name = validate_filename(incoming.filename, &format, index)?;
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(StorageError::DuplicateFilename);
        }
        let (mime, body) = parse_data_url(incoming.content, &format)?;
        validate_md5(incoming.content, incoming.md5)?;

        let output_path = asset.path().join(&name);
        let mut output = File::create(output_path)?;
        let mut decoded_sha256 = Sha256::new();
        let mut decoder = DecoderReader::new(body.as_bytes(), &STANDARD);
        let mut buffer = [0_u8; 64 * 1024];
        let mut decoded_size = 0_u64;
        loop {
            let count = decoder
                .read(&mut buffer)
                .map_err(|_| StorageError::InvalidDataUrl)?;
            if count == 0 {
                break;
            }
            faults.check(FaultPoint::Decode)?;
            decoded_size = decoded_size
                .checked_add(count as u64)
                .ok_or(StorageError::FileTooLarge)?;
            if decoded_size > limits.max_file_size {
                return Err(StorageError::FileTooLarge);
            }
            total_size = total_size
                .checked_add(count as u64)
                .ok_or(StorageError::AssetTooLarge)?;
            if total_size > limits.max_total_size {
                return Err(StorageError::AssetTooLarge);
            }
            output.write_all(&buffer[..count])?;
            decoded_sha256.update(&buffer[..count]);
        }
        output.flush()?;
        faults.check(FaultPoint::FileSync)?;
        output.sync_all()?;

        let is_model = MODEL_FORMATS.contains(&format.as_str());
        asset.files.push(StagedFile {
            name: name.clone(),
            format,
            mime,
            decoded_size,
            sha256: lower_hex(&decoded_sha256.finalize()),
            is_model,
        });
    }

    asset.primary_model = MODEL_FORMATS
        .iter()
        .find_map(|preferred| {
            asset
                .files
                .iter()
                .find(|file| file.format == *preferred)
                .map(|file| file.name.clone())
        })
        .ok_or(StorageError::MissingImportableModel)?;

    let mut payload_sha256 = Sha256::new();
    for file in &asset.files {
        payload_sha256.update((file.name.len() as u64).to_le_bytes());
        payload_sha256.update(file.name.as_bytes());
        payload_sha256.update(file.decoded_size.to_le_bytes());
        payload_sha256.update(file.sha256.as_bytes());
    }
    asset.payload_sha256 = lower_hex(&payload_sha256.finalize());

    faults.check(FaultPoint::StagingDirectorySync)?;
    sync_directory(asset.path())?;
    Ok(asset)
}

pub(crate) fn create_unique_directory(parent: &Path, prefix: &str) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    for attempt in 0_u32..10_000 {
        let name = format!(
            "{prefix}-{}-{}-{attempt}",
            std::process::id(),
            monotonic_nonce()
        );
        let path = parent.join(name);
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(StorageError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate staging directory",
    )))
}

pub(crate) fn monotonic_nonce() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    time ^ u128::from(COUNTER.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;

        // Windows does not support FlushFileBuffers on a directory handle. A
        // synced sentinel provides a durable write in the same directory after
        // all file syncs and renames; Unix uses a real directory fsync below.
        let sentinel = path.join(".dir-sync");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(sentinel)?;
        file.sync_all()
    }
    #[cfg(not(windows))]
    {
        File::open(path)?.sync_all()
    }
}

pub(crate) fn normalize_format(value: &str) -> Result<String> {
    let format = value.trim().trim_start_matches('.').to_ascii_lowercase();
    if format.is_empty()
        || format.len() > 8
        || !format.bytes().all(|byte| byte.is_ascii_alphanumeric())
        || !ALLOWED_FORMATS.contains(&format.as_str())
    {
        return Err(StorageError::InvalidFormat);
    }
    Ok(format)
}

pub(crate) fn validate_filename(value: Option<&str>, format: &str, index: usize) -> Result<String> {
    let Some(value) = value else {
        return Ok(format!("rodin_file_{index}.{format}"));
    };
    if value.is_empty()
        || value.len() > 255
        || !value.is_ascii()
        || value == "."
        || value == ".."
        || value.ends_with(['.', ' '])
        || value.bytes().any(|byte| {
            byte.is_ascii_control()
                || matches!(
                    byte,
                    b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*'
                )
        })
    {
        return Err(StorageError::InvalidFilename);
    }
    let (stem, extension) = value
        .rsplit_once('.')
        .ok_or(StorageError::InvalidFilename)?;
    if stem.is_empty() || !extension.eq_ignore_ascii_case(format) || is_reserved_device(stem) {
        return Err(StorageError::InvalidFilename);
    }
    Ok(value.to_owned())
}

fn is_reserved_device(stem: &str) -> bool {
    let stem = stem.split('.').next().unwrap_or(stem).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9'))
}

fn parse_data_url<'a>(content: &'a str, format: &str) -> Result<(String, &'a str)> {
    let remainder = content
        .strip_prefix("data:")
        .ok_or(StorageError::InvalidDataUrl)?;
    let (header, body) = remainder
        .split_once(',')
        .ok_or(StorageError::InvalidDataUrl)?;
    if body.is_empty() || !body.is_ascii() || body.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return Err(StorageError::InvalidDataUrl);
    }
    let mut parts = header.split(';');
    let mime = parts
        .next()
        .filter(|value| value.contains('/'))
        .ok_or(StorageError::InvalidDataUrl)?
        .to_ascii_lowercase();
    let parameters: Vec<_> = parts.collect();
    let Some((encoding, attributes)) = parameters.split_last() else {
        return Err(StorageError::InvalidDataUrl);
    };
    if !encoding.eq_ignore_ascii_case("base64")
        || attributes.iter().any(|parameter| {
            !parameter.contains('=')
                || !parameter.is_ascii()
                || parameter
                    .bytes()
                    .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        })
    {
        return Err(StorageError::InvalidDataUrl);
    }
    if !mime_allowed(format, &mime) {
        return Err(StorageError::InvalidMime);
    }
    Ok((mime, body))
}

fn mime_allowed(format: &str, mime: &str) -> bool {
    match format {
        "obj" => matches!(
            mime,
            "model/obj" | "text/plain" | "application/octet-stream"
        ),
        "fbx" => matches!(
            mime,
            "model/fbx" | "application/vnd.autodesk.fbx" | "application/octet-stream"
        ),
        "stl" => matches!(
            mime,
            "model/stl"
                | "application/sla"
                | "application/vnd.ms-pki.stl"
                | "application/octet-stream"
        ),
        "mtl" => matches!(
            mime,
            "model/mtl" | "text/plain" | "application/octet-stream"
        ),
        "png" => mime == "image/png",
        "jpg" | "jpeg" => mime == "image/jpeg",
        "tif" | "tiff" => mime == "image/tiff",
        "bmp" => mime == "image/bmp",
        "webp" => mime == "image/webp",
        _ => false,
    }
}

fn validate_md5(content: &str, expected: Option<&str>) -> Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected.len() != 32 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(StorageError::ChecksumMismatch);
    }
    let actual = Md5::digest(content.as_bytes());
    if !lower_hex(&actual).eq_ignore_ascii_case(expected) {
        return Err(StorageError::ChecksumMismatch);
    }
    Ok(())
}

fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut result, "{byte:02x}").expect("writing to a String cannot fail");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoFaults;

    fn test_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("rodin-bridge-payload-{name}-{}", monotonic_nonce()));
        fs::create_dir_all(&root).expect("create test directory");
        root
    }

    #[test]
    fn rejects_path_semantics_reserved_names_and_format_mismatch() {
        for name in [
            "../model.obj",
            "folder/model.obj",
            "folder\\model.obj",
            "C:model.obj",
            "NUL.obj",
            "com1.obj",
            "model.fbx",
            "model.obj ",
        ] {
            assert!(validate_filename(Some(name), "obj", 0).is_err(), "{name}");
        }
        assert_eq!(
            validate_filename(Some("RodinResult.obj"), "obj", 0).expect("valid filename"),
            "RodinResult.obj"
        );
    }

    #[test]
    fn streaming_decode_records_real_size_and_hashes() {
        let root = test_root("decode");
        let content = "data:model/obj;base64,diAwIDAgMAo=";
        let file = IncomingFile {
            filename: Some("model.obj"),
            format: "OBJ",
            content,
            md5: Some("40db83995d962f259dc7c8e1559f5369"),
        };
        let asset = stage_asset(&root, &[file], StorageLimits::default(), &mut NoFaults)
            .expect("stage valid asset");
        assert_eq!(asset.files[0].decoded_size, 8);
        assert_eq!(asset.primary_model, "model.obj");
        assert_eq!(
            fs::read(asset.path().join("model.obj")).expect("read model"),
            b"v 0 0 0\n"
        );
        drop(asset);
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn rejects_checksum_mime_duplicate_and_size_failures() {
        let root = test_root("invalid");
        let base = IncomingFile {
            filename: Some("model.obj"),
            format: "obj",
            content: "data:model/obj;base64,diAwIDAgMAo=",
            md5: None,
        };
        let wrong_checksum = IncomingFile {
            md5: Some("00000000000000000000000000000000"),
            ..base
        };
        assert!(matches!(
            stage_asset(
                &root,
                &[wrong_checksum],
                StorageLimits::default(),
                &mut NoFaults
            ),
            Err(StorageError::ChecksumMismatch)
        ));
        let wrong_mime = IncomingFile {
            content: "data:image/png;base64,diAwIDAgMAo=",
            ..base
        };
        assert!(matches!(
            stage_asset(
                &root,
                &[wrong_mime],
                StorageLimits::default(),
                &mut NoFaults
            ),
            Err(StorageError::InvalidMime)
        ));
        let duplicate = IncomingFile {
            filename: Some("MODEL.OBJ"),
            ..base
        };
        assert!(matches!(
            stage_asset(
                &root,
                &[base, duplicate],
                StorageLimits::default(),
                &mut NoFaults
            ),
            Err(StorageError::DuplicateFilename)
        ));
        let limits = StorageLimits {
            max_files: 1,
            max_file_size: 7,
            max_total_size: 7,
        };
        assert!(matches!(
            stage_asset(&root, &[base], limits, &mut NoFaults),
            Err(StorageError::FileTooLarge)
        ));
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn rejects_malformed_data_urls_and_assets_without_a_model() {
        let root = test_root("malformed");
        for content in [
            "model/obj;base64,diAwIDAgMAo=",
            "data:model/obj,diAwIDAgMAo=",
            "data:model/obj;base64,",
            "data:model/obj;base64,not-base64!",
            "data:model/obj;name =model;base64,diAwIDAgMAo=",
        ] {
            let file = IncomingFile {
                filename: Some("model.obj"),
                format: "obj",
                content,
                md5: None,
            };
            assert!(matches!(
                stage_asset(&root, &[file], StorageLimits::default(), &mut NoFaults),
                Err(StorageError::InvalidDataUrl)
            ));
        }

        let texture = IncomingFile {
            filename: Some("texture.png"),
            format: "png",
            content: "data:image/png;base64,UE5H",
            md5: None,
        };
        assert!(matches!(
            stage_asset(&root, &[texture], StorageLimits::default(), &mut NoFaults),
            Err(StorageError::MissingImportableModel)
        ));
        fs::remove_dir_all(root).expect("remove test directory");
    }

    #[test]
    fn enforces_file_count_and_decoded_total_size() {
        let root = test_root("limits");
        let model = IncomingFile {
            filename: None,
            format: "obj",
            content: "data:model/obj;base64,diAwIDAgMAo=",
            md5: None,
        };
        assert!(matches!(
            stage_asset(
                &root,
                &[model],
                StorageLimits {
                    max_files: 0,
                    max_file_size: 8,
                    max_total_size: 8,
                },
                &mut NoFaults
            ),
            Err(StorageError::TooManyFiles)
        ));

        let texture = IncomingFile {
            filename: Some("texture.png"),
            format: "png",
            content: "data:image/png;base64,MTIzNDU2Nzg=",
            md5: None,
        };
        assert!(matches!(
            stage_asset(
                &root,
                &[model, texture],
                StorageLimits {
                    max_files: 2,
                    max_file_size: 8,
                    max_total_size: 15,
                },
                &mut NoFaults
            ),
            Err(StorageError::AssetTooLarge)
        ));
        fs::remove_dir_all(root).expect("remove test directory");
    }
}
