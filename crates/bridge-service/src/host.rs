use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::write::EncoderWriter;
use bridge_domain::{
    normalize_condition_type, BoolInput, ConditionType, ConfigInput, NumberInput, TaskConfig,
};
use bridge_protocol::config_value;
use md5::{Digest as _, Md5};
use serde_json::{json, Value};

const MAX_PANEL_BYTES: u64 = 64 * 1024;
const MAX_PROMPT_BYTES: u64 = 64 * 1024;
const MAX_IMAGE_LIST_BYTES: u64 = 64 * 1024;
const MAX_INPUT_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const MAX_TASK_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct HostPanelSnapshot {
    pub config: TaskConfig,
    pub condition_type: ConditionType,
}

impl HostPanelSnapshot {
    #[must_use]
    pub fn config_value(&self) -> Value {
        config_value(&self.config)
    }

    #[must_use]
    pub const fn condition_type_name(&self) -> &'static str {
        condition_type_text(self.condition_type)
    }
}

#[derive(Debug)]
pub struct PreparedHostTask {
    pub sid: String,
    pub task: Value,
    pub panel: HostPanelSnapshot,
}

pub fn read_panel_snapshot(session_root: &Path) -> Result<HostPanelSnapshot, &'static str> {
    let request_root = session_root.join("host").join("request");
    let values = parse_panel(&request_root.join("panel.ini"))?;
    let mut input = ConfigInput {
        generation_type: value(&values, "generation_type"),
        version: value(&values, "version"),
        model: Some("obj".to_owned()),
        materials: value(&values, "material").into_iter().collect(),
        resolution: value(&values, "resolution"),
        height: number_value(&values, "height"),
        align: value(&values, "align"),
        voxel_condition_cfg: value(&values, "voxel_condition_cfg"),
        voxel_condition_weight: number_value(&values, "voxel_condition_weight"),
        pcd_condition_uncertainty: number_value(&values, "pcd_condition_uncertainty"),
        polygons: value(&values, "polygons"),
        quality: number_value(&values, "quality"),
        text_to: bool_value(&values, "text_to"),
        bypass: bool_value(&values, "bypass"),
        text: None,
        mode: value(&values, "mode"),
        brilliant_mode: value(&values, "brilliant_mode"),
    };
    let text_to = input.normalize().text_to;
    if text_to {
        input.text = Some(read_prompt(&request_root.join("prompt.bin"))?);
    }
    let condition_type = normalize_condition_type(values.get("condition_type").map(String::as_str));
    Ok(HostPanelSnapshot {
        config: input.normalize(),
        condition_type,
    })
}

pub fn prepare_host_task(
    session_root: &Path,
    sid: String,
) -> Result<PreparedHostTask, &'static str> {
    if !valid_sid(&sid) {
        return Err("generated task SID is invalid");
    }
    let panel = read_panel_snapshot(session_root)?;
    let request_root = session_root.join("host").join("request");
    let images = if panel.config.text_to {
        if panel.config.text.is_empty() {
            return Err("text mode requires a prompt");
        }
        Vec::new()
    } else {
        let paths = read_image_paths(&request_root.join("images.txt"))?;
        if paths.is_empty() {
            return Err("image mode requires at least one image");
        }
        paths
            .iter()
            .map(|path| encode_file(path, FileKind::Image))
            .collect::<Result<Vec<_>, _>>()?
    };
    let condition = if panel.condition_type == ConditionType::Image {
        json!({})
    } else {
        let condition_path = request_root.join("condition.obj");
        if !condition_path.is_file() {
            return Err("non-image condition export is missing");
        }
        encode_file(&condition_path, FileKind::Condition)?
    };
    let prompt = if panel.config.text_to {
        panel.config.text.clone()
    } else {
        String::new()
    };
    let task = json!({
        "type": condition_type_text(panel.condition_type),
        "id": sid,
        "prompt": prompt,
        "config": config_value(&panel.config),
        "image": images,
        "condition": condition,
    });
    Ok(PreparedHostTask { sid, task, panel })
}

pub fn read_preview_input(session_root: &Path) -> Result<PathBuf, &'static str> {
    let request_root = session_root.join("host").join("request");
    let marker = read_limited(
        &request_root.join("preview.txt"),
        MAX_IMAGE_LIST_BYTES,
        "preview input is unavailable",
    )?;
    let marker = staging_utf8(
        &marker,
        "preview input is not UTF-8",
        "preview input contains NUL",
    )?
    .trim_matches(['\r', '\n', ' ']);
    let selected = PathBuf::from(marker);
    if selected.is_absolute() && selected.is_file() {
        return Ok(selected);
    }

    let mut images = read_image_paths(&request_root.join("images.txt"))?;
    if images.len() == 1 {
        return images.pop().ok_or("preview input is unavailable");
    }
    Err("preview input is unavailable")
}

pub fn write_task_snapshot(
    session_root: &Path,
    prepared: &PreparedHostTask,
) -> Result<String, &'static str> {
    let staging = session_root.join("staging");
    fs::create_dir_all(&staging).map_err(|_| "cannot create task staging directory")?;
    let name = format!("host-task-{}.json", prepared.sid);
    let target = staging.join(&name);
    let temporary = staging.join(format!(".{name}.tmp"));
    let bytes = serde_json::to_vec(&prepared.task).map_err(|_| "cannot serialize task snapshot")?;
    if bytes.len() > MAX_TASK_SNAPSHOT_BYTES {
        return Err("task snapshot exceeds the maximum size");
    }
    let mut file = File::create(&temporary).map_err(|_| "cannot create task snapshot")?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot persist task snapshot")?;
    drop(file);
    fs::rename(&temporary, &target).map_err(|_| "cannot publish task snapshot")?;
    Ok(name)
}

pub(crate) fn panel_from_wire(config: &Value, condition_type: &str) -> Option<HostPanelSnapshot> {
    let config = config.as_object()?;
    let material = config.get("material")?.as_object()?;
    let materials = material
        .get("type")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let number = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_f64)
            .map(NumberInput::Number)
    };
    let boolean = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_bool)
            .map(BoolInput::Bool)
    };
    let text = |key: &str| config.get(key).and_then(Value::as_str).map(str::to_owned);
    let input = ConfigInput {
        generation_type: text("type"),
        version: None,
        model: Some("obj".to_owned()),
        materials,
        resolution: material
            .get("resolution")
            .and_then(Value::as_str)
            .map(str::to_owned),
        height: number("height"),
        align: text("align"),
        voxel_condition_cfg: text("voxel_condition_cfg"),
        voxel_condition_weight: number("voxel_condition_weight"),
        pcd_condition_uncertainty: number("pcd_condition_uncertainty"),
        polygons: text("polygons"),
        quality: number("quality"),
        text_to: boolean("textTo"),
        bypass: boolean("bypass"),
        text: text("text"),
        mode: text("mode"),
        brilliant_mode: text("brilliant_mode"),
    };
    let condition_type = match condition_type {
        "image" => ConditionType::Image,
        "bbox" => ConditionType::Bbox,
        "voxel" => ConditionType::Voxel,
        "pointCloud" => ConditionType::PointCloud,
        _ => return None,
    };
    let panel = HostPanelSnapshot {
        config: input.normalize(),
        condition_type,
    };
    (config_value(&panel.config) == Value::Object(config.clone())).then_some(panel)
}

pub(crate) fn valid_embedded_input(value: &Value, condition: bool) -> bool {
    let Some(value) = value.as_object() else {
        return false;
    };
    if value.len() != 4 {
        return false;
    }
    let Some(format) = value.get("format").and_then(Value::as_str) else {
        return false;
    };
    let Some(content) = value.get("content").and_then(Value::as_str) else {
        return false;
    };
    let expected_prefix = if condition {
        if format != "obj" {
            return false;
        }
        "data:model/obj;base64,"
    } else {
        match format {
            "png" => "data:image/png;base64,",
            "jpg" | "jpeg" => "data:image/jpeg;base64,",
            "bmp" => "data:image/bmp;base64,",
            "tif" | "tiff" => "data:image/tiff;base64,",
            _ => return false,
        }
    };
    if !content.starts_with(expected_prefix)
        || value.get("length").and_then(Value::as_u64) != Some(content.len() as u64)
    {
        return false;
    }
    let Some(expected_md5) = value.get("md5").and_then(Value::as_str) else {
        return false;
    };
    expected_md5 == md5_hex(content.as_bytes())
}

fn parse_panel(path: &Path) -> Result<HashMap<String, String>, &'static str> {
    let bytes = read_limited(path, MAX_PANEL_BYTES, "panel configuration is unavailable")?;
    let text = staging_utf8(
        &bytes,
        "panel configuration is not UTF-8",
        "panel configuration contains NUL",
    )?;
    let mut values = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err("panel configuration contains an invalid line");
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        {
            return Err("panel configuration contains an invalid key");
        }
        values.insert(key.to_owned(), value.trim().to_owned());
    }
    Ok(values)
}

fn read_prompt(path: &Path) -> Result<String, &'static str> {
    let bytes = read_limited(path, MAX_PROMPT_BYTES, "prompt staging is unavailable")?;
    let text = if let Some(bytes) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        std::str::from_utf8(bytes)
            .map_err(|_| "prompt is not valid UTF-8")?
            .to_owned()
    } else if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        decode_utf16(bytes, true)?
    } else if let Some(bytes) = bytes.strip_prefix(&[0xfe, 0xff]) {
        decode_utf16(bytes, false)?
    } else {
        std::str::from_utf8(&bytes)
            .map_err(|_| "prompt encoding is unsupported")?
            .to_owned()
    };
    Ok(text.trim_matches(['\0', '\r', '\n', ' ']).to_owned())
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, &'static str> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err("prompt contains incomplete UTF-16 data");
    }
    let values = pairs.iter().map(|pair| {
        if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(values)
        .collect::<Result<String, _>>()
        .map_err(|_| "prompt contains invalid UTF-16 data")
}

fn read_image_paths(path: &Path) -> Result<Vec<PathBuf>, &'static str> {
    let bytes = read_limited(path, MAX_IMAGE_LIST_BYTES, "image list is unavailable")?;
    let text = staging_utf8(&bytes, "image list is not UTF-8", "image list contains NUL")?;
    let paths = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if paths.len() > 8 {
        return Err("image list exceeds eight files");
    }
    if paths
        .iter()
        .any(|path| !path.is_absolute() || !path.is_file())
    {
        return Err("image list contains an unavailable path");
    }
    Ok(paths)
}

fn staging_utf8<'a>(
    mut bytes: &'a [u8],
    invalid_utf8: &'static str,
    embedded_nul: &'static str,
) -> Result<&'a str, &'static str> {
    while bytes.last() == Some(&0) {
        bytes = &bytes[..bytes.len() - 1];
    }
    if bytes.contains(&0) {
        return Err(embedded_nul);
    }
    std::str::from_utf8(bytes).map_err(|_| invalid_utf8)
}

#[derive(Clone, Copy)]
enum FileKind {
    Image,
    Condition,
}

fn encode_file(path: &Path, kind: FileKind) -> Result<Value, &'static str> {
    let metadata = fs::metadata(path).map_err(|_| "input file is unavailable")?;
    if metadata.len() == 0 || metadata.len() > MAX_INPUT_FILE_BYTES {
        return Err("input file size is outside the allowed range");
    }
    let format = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or("input file has no supported extension")?;
    let mime = match (kind, format.as_str()) {
        (FileKind::Image, "png") => "image/png",
        (FileKind::Image, "jpg" | "jpeg") => "image/jpeg",
        (FileKind::Image, "bmp") => "image/bmp",
        (FileKind::Image, "tif" | "tiff") => "image/tiff",
        (FileKind::Condition, "obj") => "model/obj",
        _ => return Err("input file has an unsupported extension"),
    };
    let mut data_url = format!("data:{mime};base64,").into_bytes();
    let copied;
    {
        let mut encoder = EncoderWriter::new(&mut data_url, &STANDARD);
        let reader = BufReader::new(File::open(path).map_err(|_| "cannot open input file")?);
        copied = std::io::copy(&mut reader.take(MAX_INPUT_FILE_BYTES + 1), &mut encoder)
            .map_err(|_| "cannot encode input file")?;
        encoder
            .finish()
            .map_err(|_| "cannot finish input encoding")?;
    }
    if copied > MAX_INPUT_FILE_BYTES || copied != metadata.len() {
        return Err("input file changed while it was being read");
    }
    let md5 = md5_hex(&data_url);
    let length = data_url.len();
    let content = String::from_utf8(data_url).map_err(|_| "input encoding is not ASCII")?;
    Ok(json!({
        "format": format,
        "length": length,
        "md5": md5,
        "content": content,
    }))
}

fn md5_hex(bytes: &[u8]) -> String {
    let digest = Md5::digest(bytes);
    let mut encoded = String::with_capacity(32);
    for byte in digest {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn read_limited(path: &Path, maximum: u64, missing: &'static str) -> Result<Vec<u8>, &'static str> {
    let metadata = fs::metadata(path).map_err(|_| missing)?;
    if metadata.len() > maximum {
        return Err("host staging file exceeds its size limit");
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .map_err(|_| missing)?
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read host staging file")?;
    if bytes.len() as u64 > maximum {
        return Err("host staging file exceeds its size limit");
    }
    Ok(bytes)
}

fn value(values: &HashMap<String, String>, key: &str) -> Option<String> {
    values.get(key).cloned()
}

fn number_value(values: &HashMap<String, String>, key: &str) -> Option<NumberInput> {
    value(values, key).map(NumberInput::Text)
}

fn bool_value(values: &HashMap<String, String>, key: &str) -> Option<BoolInput> {
    value(values, key).map(BoolInput::Text)
}

const fn condition_type_text(value: ConditionType) -> &'static str {
    match value {
        ConditionType::Image => "image",
        ConditionType::Bbox => "bbox",
        ConditionType::Voxel => "voxel",
        ConditionType::PointCloud => "pointCloud",
    }
}

fn valid_sid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new(name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("rodin-host-{name}-{}-{nonce}", std::process::id()));
            fs::create_dir_all(root.join("host/request")).unwrap();
            Self(root)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_panel(root: &Path, extra: &str) {
        fs::write(
            root.join("host/request/panel.ini"),
            format!(
                "generation_type=Manual\nversion=twofive\nmaterial=PBR\nresolution=1K\n\
                 quality=24000\ntext_to=0\nbypass=1\ncondition_type=image\n{extra}"
            ),
        )
        .unwrap();
    }

    #[test]
    fn panel_quality_ranges_survive_wire_validation() {
        for (version, mode, brilliant_mode, polygons, quality, expected) in [
            ("gen-1.5", "Fast", None, "Raw", 200_001.0, 200_000),
            ("gen-1.5", "Fast", None, "Quad", 100_001.0, 100_000),
            ("gen-2", "Brilliant", None, "Raw", 1_000_000.0, 1_000_000),
            ("gen-2", "Brilliant", None, "Quad", 1_000_000.0, 1_000_000),
            (
                "gen-2.5",
                "Brilliant",
                Some("gen-2.5-medium"),
                "Raw",
                1_000_000.0,
                1_000_000,
            ),
            (
                "gen-2.5",
                "Brilliant",
                Some("gen-2.5-medium"),
                "Quad",
                200_001.0,
                200_000,
            ),
            (
                "gen-2.5",
                "Brilliant",
                Some("gen-2.5-extreme-high"),
                "Raw",
                2_000_000.0,
                2_000_000,
            ),
            (
                "gen-2.5",
                "Brilliant",
                Some("gen-2.5-extreme-high"),
                "Raw",
                10_000_000.0,
                10_000_000,
            ),
        ] {
            let config = ConfigInput {
                version: Some(version.into()),
                mode: Some(mode.into()),
                brilliant_mode: brilliant_mode.map(str::to_owned),
                polygons: Some(polygons.into()),
                quality: Some(NumberInput::Number(quality)),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.quality, expected);

            let wire = config_value(&config);
            let validated = panel_from_wire(&wire, "image").expect("valid serialized panel");
            assert_eq!(validated.config, config, "{version} {polygons}");
        }
    }

    #[test]
    fn image_task_matches_the_c4d_business_shape_and_limits_images() {
        let root = TestRoot::new("image");
        write_panel(&root.0, "");
        let image = root.0.join("reference.png");
        fs::write(&image, b"png fixture").unwrap();
        fs::write(
            root.0.join("host/request/images.txt"),
            image.to_string_lossy().as_bytes(),
        )
        .unwrap();
        let prepared = prepare_host_task(&root.0, "phase4-image".into()).unwrap();
        assert_eq!(prepared.task["type"], "image");
        assert_eq!(prepared.task["id"], "phase4-image");
        assert_eq!(prepared.task["prompt"], "");
        assert_eq!(prepared.task["config"]["type"], "Manual");
        assert_eq!(prepared.task["config"]["model"], "obj");
        assert_eq!(prepared.task["config"]["mode"], "Brilliant");
        assert_eq!(prepared.task["config"]["material"]["resolution"], "4K");
        assert_eq!(prepared.task["image"].as_array().unwrap().len(), 1);
        assert_eq!(prepared.task["condition"], json!({}));
        assert!(valid_embedded_input(&prepared.task["image"][0], false));
        let mut corrupted = prepared.task["image"][0].clone();
        corrupted["md5"] = Value::String("00000000000000000000000000000000".to_owned());
        assert!(!valid_embedded_input(&corrupted, false));

        let nine = std::iter::repeat_n(image.to_string_lossy(), 9)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(root.0.join("host/request/images.txt"), nine).unwrap();
        assert_eq!(
            prepare_host_task(&root.0, "too-many".into()).unwrap_err(),
            "image list exceeds eight files"
        );
    }

    #[test]
    fn zscript_trailing_nul_is_accepted_but_embedded_nul_is_rejected() {
        let root = TestRoot::new("zscript-nul");
        write_panel(&root.0, "");
        let panel_path = root.0.join("host/request/panel.ini");
        let mut panel = fs::read(&panel_path).unwrap();
        panel.push(0);
        fs::write(&panel_path, panel).unwrap();

        let image = root.0.join("reference.png");
        fs::write(&image, b"png fixture").unwrap();
        let mut image_list = image.to_string_lossy().as_bytes().to_vec();
        image_list.push(0);
        fs::write(root.0.join("host/request/images.txt"), image_list).unwrap();
        assert!(prepare_host_task(&root.0, "trailing-nul".into()).is_ok());

        fs::write(&panel_path, b"generation_type=Manual\0\ntext_to=0\n").unwrap();
        assert_eq!(
            read_panel_snapshot(&root.0).unwrap_err(),
            "panel configuration contains NUL"
        );

        write_panel(&root.0, "");
        let mut image_list = image.to_string_lossy().as_bytes().to_vec();
        image_list.extend_from_slice(b"\0ignored.png");
        fs::write(root.0.join("host/request/images.txt"), image_list).unwrap();
        assert_eq!(
            prepare_host_task(&root.0, "embedded-nul".into()).unwrap_err(),
            "image list contains NUL"
        );
    }

    #[test]
    fn preview_uses_the_only_staged_image_when_the_old_marker_is_invalid() {
        let root = TestRoot::new("preview-fallback");
        let image = root.0.join("reference.png");
        fs::write(&image, b"png fixture").unwrap();
        fs::write(root.0.join("host/request/preview.txt"), b"previewInput\0").unwrap();
        fs::write(
            root.0.join("host/request/images.txt"),
            image.to_string_lossy().as_bytes(),
        )
        .unwrap();
        assert_eq!(read_preview_input(&root.0).unwrap(), image);

        let second = root.0.join("second.png");
        fs::write(&second, b"png fixture").unwrap();
        fs::write(
            root.0.join("host/request/images.txt"),
            format!("{}\n{}", image.display(), second.display()),
        )
        .unwrap();
        assert_eq!(
            read_preview_input(&root.0).unwrap_err(),
            "preview input is unavailable"
        );
    }

    #[test]
    fn text_mode_never_reuses_images_and_requires_a_prompt() {
        let root = TestRoot::new("text");
        write_panel(&root.0, "text_to=1\n");
        fs::write(root.0.join("host/request/prompt.bin"), " bronze mask \n").unwrap();
        fs::write(root.0.join("host/request/images.txt"), "missing.png\n").unwrap();
        let prepared = prepare_host_task(&root.0, "phase4-text".into()).unwrap();
        assert_eq!(prepared.task["image"], json!([]));
        assert_eq!(prepared.task["prompt"], "bronze mask");
        assert_eq!(prepared.task["config"]["textTo"], true);
        assert_eq!(prepared.task["config"]["text"], "bronze mask");

        fs::write(root.0.join("host/request/prompt.bin"), "  ").unwrap();
        assert_eq!(
            prepare_host_task(&root.0, "empty-text".into()).unwrap_err(),
            "text mode requires a prompt"
        );
    }

    #[test]
    fn non_image_condition_requires_the_export_before_task_creation() {
        let root = TestRoot::new("condition");
        write_panel(&root.0, "condition_type=voxel\n");
        let image = root.0.join("reference.jpg");
        fs::write(&image, b"jpg fixture").unwrap();
        fs::write(
            root.0.join("host/request/images.txt"),
            image.to_string_lossy().as_bytes(),
        )
        .unwrap();
        assert_eq!(
            prepare_host_task(&root.0, "missing-condition".into()).unwrap_err(),
            "non-image condition export is missing"
        );
        fs::write(root.0.join("host/request/condition.obj"), b"o condition\n").unwrap();
        let prepared = prepare_host_task(&root.0, "condition-ok".into()).unwrap();
        assert_eq!(prepared.task["type"], "voxel");
        assert_eq!(prepared.task["condition"]["format"], "obj");
        assert_eq!(prepared.task["config"]["model"], "obj");
    }

    #[test]
    fn utf8_and_bom_utf16_prompts_decode_without_replacement() {
        let root = TestRoot::new("prompt-encoding");
        write_panel(&root.0, "text_to=1\n");
        fs::write(
            root.0.join("host/request/prompt.bin"),
            [0xff, 0xfe, b'A', 0, b'B', 0],
        )
        .unwrap();
        assert_eq!(read_panel_snapshot(&root.0).unwrap().config.text, "AB");
        fs::write(root.0.join("host/request/prompt.bin"), [0x80]).unwrap();
        assert_eq!(
            read_panel_snapshot(&root.0).unwrap_err(),
            "prompt encoding is unsupported"
        );
    }
}
