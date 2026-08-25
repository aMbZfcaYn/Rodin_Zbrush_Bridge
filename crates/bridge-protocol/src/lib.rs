#![forbid(unsafe_code)]
#![doc = "Rodin browser protocol schemas, normalization, and validation."]

use std::fmt;

use bridge_domain::{
    Align, BrilliantMode, GenerationMode, GenerationType, MaterialType, ModelFormat, PolygonType,
    Resolution, VoxelMode,
};
pub use bridge_domain::{ConditionType, TaskConfig};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct FilePayload {
    #[serde(default)]
    pub filename: Option<String>,
    pub format: String,
    pub length: u64,
    #[serde(default)]
    pub md5: Option<String>,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssetFiles {
    MissingOrEmpty,
    Valid(Vec<FilePayload>),
    Invalid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendModelRequest {
    pub browser: Option<String>,
    pub sid: Option<String>,
    pub files: AssetFiles,
    pub location: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum PublicRequest {
    SendModel(SendModelRequest),
    FetchTask,
    FetchMaterialConfig,
    PingClientReturn { live: bool },
    Unknown(Value),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidJson,
    InvalidMessage,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson => formatter.write_str("message is not valid JSON"),
            Self::InvalidMessage => {
                formatter.write_str("message must be a JSON object with a type")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

pub fn parse_public_request(text: &str) -> Result<PublicRequest, ProtocolError> {
    let value: Value = serde_json::from_str(text).map_err(|_| ProtocolError::InvalidJson)?;
    let object = value.as_object().ok_or(ProtocolError::InvalidMessage)?;
    let request_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or(ProtocolError::InvalidMessage)?;
    match request_type {
        "send_model" => Ok(PublicRequest::SendModel(parse_send_model(object))),
        "fetch_task" => Ok(PublicRequest::FetchTask),
        "fetch_material_config" => Ok(PublicRequest::FetchMaterialConfig),
        "ping_client_return" => Ok(PublicRequest::PingClientReturn {
            live: object.get("status").and_then(Value::as_str) == Some("ok"),
        }),
        _ => Ok(PublicRequest::Unknown(value)),
    }
}

fn parse_send_model(object: &Map<String, Value>) -> SendModelRequest {
    let data = object.get("data").and_then(Value::as_object);
    let browser = data
        .and_then(|value| value.get("browser"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let sid = data
        .and_then(|value| value.get("sid"))
        .or_else(|| object.get("sid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let files = data
        .and_then(|value| value.get("files"))
        .map(parse_asset_files)
        .unwrap_or(AssetFiles::MissingOrEmpty);
    let location = data
        .and_then(|value| value.get("location"))
        .and_then(parse_location)
        .unwrap_or([0.0; 3]);
    SendModelRequest {
        browser,
        sid,
        files,
        location,
    }
}

fn parse_asset_files(value: &Value) -> AssetFiles {
    let empty = Vec::new();
    let selected = match value {
        Value::Array(files) => files,
        Value::Object(groups) => groups
            .get("pbr")
            .and_then(Value::as_array)
            .filter(|files| !files.is_empty())
            .or_else(|| groups.get("shaded").and_then(Value::as_array))
            .unwrap_or(&empty),
        Value::Null => return AssetFiles::MissingOrEmpty,
        _ => return AssetFiles::Invalid,
    };
    if selected.is_empty() {
        return AssetFiles::MissingOrEmpty;
    }
    selected
        .iter()
        .cloned()
        .map(serde_json::from_value)
        .collect::<Result<Vec<FilePayload>, _>>()
        .map(AssetFiles::Valid)
        .unwrap_or(AssetFiles::Invalid)
}

fn parse_location(value: &Value) -> Option<[f64; 3]> {
    let values = value.as_array()?;
    if values.len() != 3 {
        return None;
    }
    let location = [
        values[0].as_f64()?,
        values[1].as_f64()?,
        values[2].as_f64()?,
    ];
    location
        .iter()
        .all(|value| value.is_finite())
        .then_some(location)
}

#[must_use]
pub fn browser_uses_compatibility_mode(browser: Option<&str>) -> bool {
    matches!(browser, Some("Firefox" | "Safari"))
}

#[must_use]
pub fn send_model_response(sid: Option<&str>, accepted: bool) -> Value {
    json!({
        "type": "send_model_return",
        "sid": sid,
        "data": if accepted { "OK" } else { "Fail" },
    })
}

#[must_use]
pub fn no_task_response() -> Value {
    json!({"type": "fetch_task_return", "task": Value::Null})
}

pub fn task_response(
    sid: &str,
    mut task: Value,
    compatibility_mode: bool,
) -> Result<Value, ProtocolError> {
    let task_object = task.as_object_mut().ok_or(ProtocolError::InvalidMessage)?;
    if compatibility_mode {
        task_object
            .get_mut("config")
            .and_then(Value::as_object_mut)
            .ok_or(ProtocolError::InvalidMessage)?
            .insert("type".into(), Value::String("OneClick".into()));
    }
    Ok(json!({"type": "fetch_task_return", "sid": sid, "task": task}))
}

#[must_use]
pub fn material_config_response(config: &TaskConfig, condition_type: ConditionType) -> Value {
    json!({
        "type": "fetch_material_config_return",
        "config": config_value(config),
        "condition_type": condition_type_text(condition_type),
    })
}

#[must_use]
pub fn default_response(original: Value) -> Value {
    json!({"type": "default", "data": original})
}

#[must_use]
pub fn invalid_json_response() -> Value {
    json!({
        "type": "error",
        "error": {
            "code": "invalid_json",
            "message": "Message is not valid JSON"
        }
    })
}

#[must_use]
pub fn request_failed_response(request_type: &str, sid: Option<&str>) -> Value {
    let mut error = Map::new();
    error.insert("code".into(), Value::String("request_failed".into()));
    error.insert(
        "message".into(),
        Value::String("Request could not be completed".into()),
    );
    error.insert(
        "request_type".into(),
        Value::String(request_type.to_owned()),
    );
    let mut response = Map::new();
    response.insert("type".into(), Value::String("error".into()));
    response.insert("error".into(), Value::Object(error));
    if let Some(sid) = sid {
        response.insert("sid".into(), Value::String(sid.to_owned()));
    }
    Value::Object(response)
}

#[must_use]
pub fn config_value(config: &TaskConfig) -> Value {
    let mut value = json!({
        "type": generation_type_text(config.generation_type),
        "material": {
            "type": [material_text(config.material)],
            "resolution": resolution_text(config.resolution)
        },
        "height": json_number(config.height),
        "align": align_text(config.align),
        "voxel_condition_cfg": voxel_mode_text(config.voxel_condition_cfg),
        "voxel_condition_weight": json_number(config.voxel_condition_weight),
        "pcd_condition_uncertainty": json_number(config.pcd_condition_uncertainty),
        "polygons": polygon_text(config.polygons),
        "quality": config.quality,
        "textTo": config.text_to,
        "bypass": config.bypass,
        "text": config.text,
        "mode": generation_mode_text(config.mode),
        "model": model_text(config.model)
    });
    if let Some(brilliant_mode) = config.brilliant_mode {
        value.as_object_mut().expect("JSON object").insert(
            "brilliant_mode".into(),
            Value::String(brilliant_mode_text(brilliant_mode).into()),
        );
    }
    value
}

fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

const fn generation_type_text(value: GenerationType) -> &'static str {
    match value {
        GenerationType::OneClick => "OneClick",
        GenerationType::Manual => "Manual",
    }
}

const fn material_text(value: MaterialType) -> &'static str {
    match value {
        MaterialType::Pbr => "PBR",
        MaterialType::Shaded => "Shaded",
    }
}

const fn resolution_text(value: Resolution) -> &'static str {
    match value {
        Resolution::OneK => "1K",
        Resolution::TwoK => "2K",
        Resolution::FourK => "4K",
    }
}

const fn model_text(value: ModelFormat) -> &'static str {
    match value {
        ModelFormat::Obj => "obj",
        ModelFormat::Fbx => "fbx",
        ModelFormat::Stl => "stl",
    }
}

const fn align_text(value: Align) -> &'static str {
    match value {
        Align::Bottom => "Bottom",
        Align::Center => "Center",
    }
}

const fn voxel_mode_text(value: VoxelMode) -> &'static str {
    match value {
        VoxelMode::Strict => "Strict",
        VoxelMode::Rough => "Rough",
    }
}

const fn polygon_text(value: PolygonType) -> &'static str {
    match value {
        PolygonType::Quad => "Quad",
        PolygonType::Raw => "Raw",
    }
}

const fn generation_mode_text(value: GenerationMode) -> &'static str {
    match value {
        GenerationMode::Fast => "Fast",
        GenerationMode::Default => "Default",
        GenerationMode::Detail => "Detail",
        GenerationMode::Smooth => "Smooth",
        GenerationMode::Brilliant => "Brilliant",
    }
}

const fn brilliant_mode_text(value: BrilliantMode) -> &'static str {
    match value {
        BrilliantMode::ExtremeLow => "gen-2.5-extreme-low",
        BrilliantMode::Low => "gen-2.5-low",
        BrilliantMode::Medium => "gen-2.5-medium",
        BrilliantMode::High => "gen-2.5-high",
        BrilliantMode::ExtremeHigh => "gen-2.5-extreme-high",
    }
}

const fn condition_type_text(value: ConditionType) -> &'static str {
    match value {
        ConditionType::Image => "image",
        ConditionType::Bbox => "bbox",
        ConditionType::Voxel => "voxel",
        ConditionType::PointCloud => "pointCloud",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_probe_and_no_task_responses_match_exactly() {
        assert_eq!(
            send_model_response(None, false),
            json!({"type":"send_model_return","sid":null,"data":"Fail"})
        );
        assert_eq!(
            no_task_response(),
            json!({"type":"fetch_task_return","task":null})
        );
    }

    #[test]
    fn nested_files_prefer_non_empty_pbr_and_fall_back_to_shaded() {
        let pbr = parse_public_request(
            r#"{"type":"send_model","data":{"files":{"pbr":[{"format":"obj","length":0,"content":"data:model/obj;base64,YQ=="}],"shaded":[{"format":"stl","length":0,"content":"data:model/stl;base64,Yg=="}]}}}"#,
        )
        .expect("valid request");
        let PublicRequest::SendModel(request) = pbr else {
            panic!("wrong request")
        };
        let AssetFiles::Valid(files) = request.files else {
            panic!("files not parsed")
        };
        assert_eq!(files[0].format, "obj");

        let shaded = parse_public_request(
            r#"{"type":"send_model","data":{"files":{"pbr":[],"shaded":[{"format":"stl","length":0,"content":"data:model/stl;base64,Yg=="}]}}}"#,
        )
        .expect("valid request");
        let PublicRequest::SendModel(request) = shaded else {
            panic!("wrong request")
        };
        let AssetFiles::Valid(files) = request.files else {
            panic!("files not parsed")
        };
        assert_eq!(files[0].format, "stl");
    }

    #[test]
    fn compatibility_override_only_changes_the_returned_copy() {
        let stored = json!({"config":{"type":"Manual"}});
        let response = task_response("sid", stored.clone(), true).expect("task response");
        assert_eq!(response["task"]["config"]["type"], "OneClick");
        assert_eq!(stored["config"]["type"], "Manual");
    }

    #[test]
    fn material_config_always_names_obj_and_omits_simready() {
        let response = material_config_response(&TaskConfig::default(), ConditionType::Image);
        assert_eq!(response["config"]["model"], "obj");
        assert_eq!(response["config"]["height"], json!(100));
        assert_eq!(response["config"]["voxel_condition_weight"], json!(1));
        assert_eq!(response["config"]["pcd_condition_uncertainty"], json!(0));
        assert!(response["config"].get("simReadyOn").is_none());
        assert!(response["config"].get("simAttributes").is_none());
    }

    #[test]
    fn material_config_preserves_fractional_numbers() {
        let config = TaskConfig {
            height: 12.5,
            voxel_condition_weight: 0.25,
            pcd_condition_uncertainty: 0.05,
            ..TaskConfig::default()
        };
        let response = material_config_response(&config, ConditionType::Image);
        assert_eq!(response["config"]["height"], json!(12.5));
        assert_eq!(response["config"]["voxel_condition_weight"], json!(0.25));
        assert_eq!(response["config"]["pcd_condition_uncertainty"], json!(0.05));
    }

    #[test]
    fn unknown_messages_and_simready_are_wrapped_unchanged() {
        let original = json!({"type":"fetch_sim_ready","attributes":{}});
        let request = parse_public_request(&original.to_string()).expect("valid request");
        assert_eq!(request, PublicRequest::Unknown(original.clone()));
        assert_eq!(default_response(original.clone())["data"], original);
    }

    #[test]
    fn liveness_requires_strict_lowercase_ok() {
        for (status, expected) in [("ok", true), ("OK", false), ("true", false)] {
            let request = parse_public_request(
                &json!({"type":"ping_client_return","status":status}).to_string(),
            )
            .expect("valid request");
            assert_eq!(request, PublicRequest::PingClientReturn { live: expected });
        }
    }
}
