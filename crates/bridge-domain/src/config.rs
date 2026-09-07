#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoolInput {
    Bool(bool),
    Number(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum NumberInput {
    Number(f64),
    Text(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GenerationType {
    #[default]
    OneClick,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GenerationVersion {
    One,
    Two,
    #[default]
    TwoFive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaterialType {
    Pbr,
    #[default]
    Shaded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    OneK,
    #[default]
    TwoK,
    FourK,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelFormat {
    #[default]
    Obj,
    Fbx,
    Stl,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Bottom,
    Center,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoxelMode {
    #[default]
    Strict,
    Rough,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PolygonType {
    Quad,
    #[default]
    Raw,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GenerationMode {
    Fast,
    Default,
    Detail,
    Smooth,
    #[default]
    Brilliant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrilliantMode {
    ExtremeLow,
    Low,
    #[default]
    Medium,
    High,
    ExtremeHigh,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConditionType {
    #[default]
    Image,
    Bbox,
    Voxel,
    PointCloud,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigInput {
    pub generation_type: Option<String>,
    pub version: Option<String>,
    pub model: Option<String>,
    pub materials: Vec<String>,
    pub resolution: Option<String>,
    pub height: Option<NumberInput>,
    pub align: Option<String>,
    pub voxel_condition_cfg: Option<String>,
    pub voxel_condition_weight: Option<NumberInput>,
    pub pcd_condition_uncertainty: Option<NumberInput>,
    pub polygons: Option<String>,
    pub quality: Option<NumberInput>,
    pub text_to: Option<BoolInput>,
    pub bypass: Option<BoolInput>,
    pub text: Option<String>,
    pub mode: Option<String>,
    pub brilliant_mode: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskConfig {
    pub generation_type: GenerationType,
    pub model: ModelFormat,
    pub material: MaterialType,
    pub resolution: Resolution,
    pub height: f64,
    pub align: Align,
    pub voxel_condition_cfg: VoxelMode,
    pub voxel_condition_weight: f64,
    pub pcd_condition_uncertainty: f64,
    pub polygons: PolygonType,
    pub quality: u32,
    pub text_to: bool,
    pub bypass: bool,
    pub text: String,
    pub mode: GenerationMode,
    pub brilliant_mode: Option<BrilliantMode>,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            generation_type: GenerationType::OneClick,
            model: ModelFormat::Obj,
            material: MaterialType::Shaded,
            resolution: Resolution::TwoK,
            height: 100.0,
            align: Align::Bottom,
            voxel_condition_cfg: VoxelMode::Strict,
            voxel_condition_weight: 1.0,
            pcd_condition_uncertainty: 0.0,
            polygons: PolygonType::Raw,
            quality: 18_000,
            text_to: false,
            bypass: true,
            text: String::new(),
            mode: GenerationMode::Brilliant,
            brilliant_mode: None,
        }
    }
}

impl ConfigInput {
    #[must_use]
    pub fn normalize(&self) -> TaskConfig {
        let version = self.version.as_deref().and_then(parse_version);
        let mut mode = choice_mode(self.mode.as_deref());
        if matches!(
            version,
            Some(GenerationVersion::Two | GenerationVersion::TwoFive)
        ) {
            mode = GenerationMode::Brilliant;
        }

        let mut resolution = choice_resolution(self.resolution.as_deref());
        match version {
            Some(GenerationVersion::One) if mode == GenerationMode::Fast => {
                resolution = Resolution::OneK;
            }
            Some(GenerationVersion::One | GenerationVersion::Two)
                if resolution == Resolution::OneK =>
            {
                resolution = Resolution::TwoK;
            }
            Some(GenerationVersion::TwoFive) => resolution = Resolution::FourK,
            _ => {}
        }

        let brilliant_mode = if mode == GenerationMode::Brilliant
            && match version {
                Some(GenerationVersion::TwoFive) => true,
                Some(GenerationVersion::One | GenerationVersion::Two) => false,
                None => self.brilliant_mode.is_some(),
            } {
            Some(choice_brilliant_mode(self.brilliant_mode.as_deref()))
        } else {
            None
        };
        let polygons = choice_polygon_type(self.polygons.as_deref());
        let quality_version = version.unwrap_or_else(|| {
            if brilliant_mode.is_some() {
                GenerationVersion::TwoFive
            } else if mode == GenerationMode::Brilliant {
                GenerationVersion::Two
            } else {
                GenerationVersion::One
            }
        });

        TaskConfig {
            generation_type: choice_generation_type(self.generation_type.as_deref()),
            model: choice_model(self.model.as_deref()),
            material: choose_material(&self.materials),
            resolution,
            height: number(self.height.as_ref(), 100.0, 0.0, 1_000_000.0),
            align: choice_align(self.align.as_deref()),
            voxel_condition_cfg: choice_voxel_mode(self.voxel_condition_cfg.as_deref()),
            voxel_condition_weight: number(self.voxel_condition_weight.as_ref(), 1.0, 0.0, 1.0),
            pcd_condition_uncertainty: number(
                self.pcd_condition_uncertainty.as_ref(),
                0.0,
                0.0,
                0.05,
            ),
            polygons,
            quality: normalize_quality(
                self.quality.as_ref(),
                quality_version,
                polygons,
                brilliant_mode,
            ),
            text_to: boolean(self.text_to.as_ref(), false),
            bypass: boolean(self.bypass.as_ref(), true),
            text: self.text.as_deref().unwrap_or_default().trim().to_owned(),
            mode,
            brilliant_mode,
        }
    }
}

#[must_use]
pub fn normalize_condition_type(value: Option<&str>) -> ConditionType {
    match value.unwrap_or("image").trim() {
        "image" => ConditionType::Image,
        "bbox" => ConditionType::Bbox,
        "voxel" => ConditionType::Voxel,
        "pointCloud" | "pointcloud" | "point_cloud" => ConditionType::PointCloud,
        _ => ConditionType::Image,
    }
}

fn boolean(value: Option<&BoolInput>, default: bool) -> bool {
    match value {
        Some(BoolInput::Bool(value)) => *value,
        Some(BoolInput::Number(value)) => *value != 0,
        Some(BoolInput::Text(value)) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "text" => true,
            "false" | "0" | "no" | "off" | "image" => false,
            _ => default,
        },
        None => default,
    }
}

fn number(value: Option<&NumberInput>, default: f64, minimum: f64, maximum: f64) -> f64 {
    let parsed = match value {
        Some(NumberInput::Number(value)) => *value,
        Some(NumberInput::Text(value)) => value.trim().parse().unwrap_or(default),
        None => default,
    };
    if parsed.is_finite() {
        parsed.clamp(minimum, maximum)
    } else {
        default
    }
}

fn parse_version(value: &str) -> Option<GenerationVersion> {
    match value.trim().to_ascii_lowercase().as_str() {
        "one" | "1" | "1.5" | "gen-1.5" => Some(GenerationVersion::One),
        "two" | "2" | "gen-2" => Some(GenerationVersion::Two),
        "twofive" | "2.5" | "gen-2.5" => Some(GenerationVersion::TwoFive),
        _ => None,
    }
}

fn choice_generation_type(value: Option<&str>) -> GenerationType {
    match value.map(str::trim) {
        Some("Manual") => GenerationType::Manual,
        _ => GenerationType::OneClick,
    }
}

fn choice_model(value: Option<&str>) -> ModelFormat {
    match value
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "fbx" => ModelFormat::Fbx,
        "stl" => ModelFormat::Stl,
        _ => ModelFormat::Obj,
    }
}

fn choose_material(values: &[String]) -> MaterialType {
    if values.iter().any(|value| value.trim() == "PBR") {
        MaterialType::Pbr
    } else {
        MaterialType::Shaded
    }
}

fn choice_resolution(value: Option<&str>) -> Resolution {
    match value
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "1K" => Resolution::OneK,
        "4K" => Resolution::FourK,
        _ => Resolution::TwoK,
    }
}

fn choice_align(value: Option<&str>) -> Align {
    match value.map(str::trim) {
        Some("Center") => Align::Center,
        _ => Align::Bottom,
    }
}

fn choice_voxel_mode(value: Option<&str>) -> VoxelMode {
    match value.map(str::trim) {
        Some("Rough") => VoxelMode::Rough,
        _ => VoxelMode::Strict,
    }
}

fn choice_polygon_type(value: Option<&str>) -> PolygonType {
    match value.map(str::trim) {
        Some("Quad") => PolygonType::Quad,
        _ => PolygonType::Raw,
    }
}

fn normalize_quality(
    value: Option<&NumberInput>,
    version: GenerationVersion,
    polygons: PolygonType,
    brilliant_mode: Option<BrilliantMode>,
) -> u32 {
    let parsed = match value {
        Some(NumberInput::Number(value)) => *value,
        Some(NumberInput::Text(value)) => value.trim().parse().unwrap_or(18_000.0),
        None => 18_000.0,
    };
    if !parsed.is_finite() {
        return 18_000;
    }
    if version == GenerationVersion::TwoFive
        && polygons == PolygonType::Raw
        && brilliant_mode == Some(BrilliantMode::ExtremeHigh)
        && parsed == 10_000_000.0
    {
        return 10_000_000;
    }
    parsed
        .clamp(1_000.0, quality_maximum(version, polygons, brilliant_mode))
        .trunc() as u32
}

const fn quality_maximum(
    version: GenerationVersion,
    polygons: PolygonType,
    brilliant_mode: Option<BrilliantMode>,
) -> f64 {
    if matches!(
        (version, polygons, brilliant_mode),
        (
            GenerationVersion::TwoFive,
            PolygonType::Raw,
            Some(BrilliantMode::ExtremeHigh)
        )
    ) {
        return 2_000_000.0;
    }
    match (version, polygons) {
        (GenerationVersion::One, PolygonType::Quad) => 100_000.0,
        (GenerationVersion::One, PolygonType::Raw)
        | (GenerationVersion::TwoFive, PolygonType::Quad) => 200_000.0,
        (GenerationVersion::Two, PolygonType::Quad | PolygonType::Raw)
        | (GenerationVersion::TwoFive, PolygonType::Raw) => 1_000_000.0,
    }
}

fn choice_mode(value: Option<&str>) -> GenerationMode {
    match value.map(str::trim) {
        Some("Fast") => GenerationMode::Fast,
        Some("Default") => GenerationMode::Default,
        Some("Detail") => GenerationMode::Detail,
        Some("Smooth") => GenerationMode::Smooth,
        _ => GenerationMode::Brilliant,
    }
}

fn choice_brilliant_mode(value: Option<&str>) -> BrilliantMode {
    match value.map(str::trim) {
        Some("gen-2.5-extreme-low") => BrilliantMode::ExtremeLow,
        Some("gen-2.5-low") => BrilliantMode::Low,
        Some("gen-2.5-high") => BrilliantMode::High,
        Some("gen-2.5-extreme-high") => BrilliantMode::ExtremeHigh,
        _ => BrilliantMode::Medium,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_frozen_contract() {
        assert_eq!(ConfigInput::default().normalize(), TaskConfig::default());
    }

    #[test]
    fn normalizes_all_ranges_enums_and_boolean_strings() {
        let input = ConfigInput {
            generation_type: Some("Manual".into()),
            model: Some("FBX".into()),
            materials: vec!["Shaded".into(), "PBR".into()],
            resolution: Some("4k".into()),
            height: Some(NumberInput::Number(-1.0)),
            align: Some("Center".into()),
            voxel_condition_cfg: Some("Rough".into()),
            voxel_condition_weight: Some(NumberInput::Number(2.0)),
            pcd_condition_uncertainty: Some(NumberInput::Number(1.0)),
            polygons: Some("Quad".into()),
            quality: Some(NumberInput::Text("120000".into())),
            text_to: Some(BoolInput::Text("false".into())),
            bypass: Some(BoolInput::Text("0".into())),
            text: Some("  bronze mask  ".into()),
            mode: Some("Smooth".into()),
            brilliant_mode: Some("gen-2.5-high".into()),
            ..ConfigInput::default()
        };
        let config = input.normalize();
        assert_eq!(config.generation_type, GenerationType::Manual);
        assert_eq!(config.model, ModelFormat::Fbx);
        assert_eq!(config.material, MaterialType::Pbr);
        assert_eq!(config.resolution, Resolution::FourK);
        assert_eq!(config.height, 0.0);
        assert_eq!(config.align, Align::Center);
        assert_eq!(config.voxel_condition_cfg, VoxelMode::Rough);
        assert_eq!(config.voxel_condition_weight, 1.0);
        assert_eq!(config.pcd_condition_uncertainty, 0.05);
        assert_eq!(config.polygons, PolygonType::Quad);
        assert_eq!(config.quality, 100_000);
        assert!(!config.text_to);
        assert!(!config.bypass);
        assert_eq!(config.text, "bronze mask");
        assert_eq!(config.mode, GenerationMode::Smooth);
        assert_eq!(config.brilliant_mode, None);
    }

    #[test]
    fn invalid_values_fall_back_without_accepting_non_finite_numbers() {
        let config = ConfigInput {
            generation_type: Some("Automatic".into()),
            model: Some("usdz".into()),
            materials: vec!["invalid".into()],
            resolution: Some("8K".into()),
            height: Some(NumberInput::Number(f64::NAN)),
            voxel_condition_weight: Some(NumberInput::Number(f64::INFINITY)),
            quality: Some(NumberInput::Text("NaN".into())),
            text_to: Some(BoolInput::Text("maybe".into())),
            ..ConfigInput::default()
        }
        .normalize();
        assert_eq!(config, TaskConfig::default());
    }

    #[test]
    fn generation_versions_enforce_resolution_and_effort_rules() {
        let speedy = ConfigInput {
            version: Some("one".into()),
            mode: Some("Fast".into()),
            resolution: Some("4K".into()),
            ..ConfigInput::default()
        }
        .normalize();
        assert_eq!(speedy.mode, GenerationMode::Fast);
        assert_eq!(speedy.resolution, Resolution::OneK);
        assert_eq!(speedy.brilliant_mode, None);

        let gen_two = ConfigInput {
            version: Some("gen-2".into()),
            mode: Some("Detail".into()),
            resolution: Some("1K".into()),
            brilliant_mode: Some("gen-2.5-high".into()),
            ..ConfigInput::default()
        }
        .normalize();
        assert_eq!(gen_two.mode, GenerationMode::Brilliant);
        assert_eq!(gen_two.resolution, Resolution::TwoK);
        assert_eq!(gen_two.brilliant_mode, None);

        let gen_two_five = ConfigInput {
            version: Some("2.5".into()),
            mode: Some("Smooth".into()),
            resolution: Some("2K".into()),
            brilliant_mode: Some("gen-2.5-high".into()),
            ..ConfigInput::default()
        }
        .normalize();
        assert_eq!(gen_two_five.mode, GenerationMode::Brilliant);
        assert_eq!(gen_two_five.resolution, Resolution::FourK);
        assert_eq!(gen_two_five.brilliant_mode, Some(BrilliantMode::High));
    }

    #[test]
    fn condition_aliases_are_stable() {
        assert_eq!(
            normalize_condition_type(Some("pointcloud")),
            ConditionType::PointCloud
        );
        assert_eq!(
            normalize_condition_type(Some("point_cloud")),
            ConditionType::PointCloud
        );
        assert_eq!(
            normalize_condition_type(Some("unknown")),
            ConditionType::Image
        );
    }

    #[test]
    fn numeric_boundaries_are_inclusive_and_never_non_finite() {
        for (value, expected) in [
            (-1.0, 0.0),
            (0.0, 0.0),
            (1_000_000.0, 1_000_000.0),
            (1_000_001.0, 1_000_000.0),
            (f64::NEG_INFINITY, 100.0),
            (f64::INFINITY, 100.0),
            (f64::NAN, 100.0),
        ] {
            let config = ConfigInput {
                height: Some(NumberInput::Number(value)),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.height, expected);
            assert!(config.height.is_finite());
        }
        for (value, expected) in [
            (999.0, 1_000),
            (1_000.0, 1_000),
            (1_000_000.0, 1_000_000),
            (1_000_001.0, 1_000_000),
        ] {
            let config = ConfigInput {
                quality: Some(NumberInput::Number(value)),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.quality, expected);
        }
    }

    #[test]
    fn quality_ranges_follow_generation_and_topology() {
        for (version, polygons, maximum) in [
            ("gen-1.5", "Raw", 200_000),
            ("gen-1.5", "Quad", 100_000),
            ("gen-2", "Raw", 1_000_000),
            ("gen-2", "Quad", 1_000_000),
            ("gen-2.5", "Raw", 1_000_000),
            ("gen-2.5", "Quad", 200_000),
        ] {
            for (quality, expected) in [
                (999.0, 1_000),
                (1_000.0, 1_000),
                (f64::from(maximum), maximum),
                (f64::from(maximum + 1), maximum),
            ] {
                let config = ConfigInput {
                    version: Some(version.into()),
                    polygons: Some(polygons.into()),
                    quality: Some(NumberInput::Number(quality)),
                    ..ConfigInput::default()
                }
                .normalize();
                assert_eq!(config.quality, expected, "{version} {polygons} {quality}");
            }
        }
    }

    #[test]
    fn gen_two_five_extreme_high_raw_has_two_million_range_and_fixed_ten_million() {
        for (quality, expected) in [
            (999.0, 1_000),
            (2_000_000.0, 2_000_000),
            (2_000_001.0, 2_000_000),
            (5_000_000.0, 2_000_000),
            (10_000_000.0, 10_000_000),
            (10_000_001.0, 2_000_000),
        ] {
            let config = ConfigInput {
                version: Some("gen-2.5".into()),
                polygons: Some("Raw".into()),
                quality: Some(NumberInput::Number(quality)),
                brilliant_mode: Some("gen-2.5-extreme-high".into()),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.quality, expected, "quality {quality}");
        }

        for (version, brilliant_mode, polygons, expected) in [
            ("gen-2.5", "gen-2.5-high", "Raw", 1_000_000),
            ("gen-2.5", "gen-2.5-extreme-high", "Quad", 200_000),
            ("gen-2", "gen-2.5-extreme-high", "Raw", 1_000_000),
        ] {
            let config = ConfigInput {
                version: Some(version.into()),
                polygons: Some(polygons.into()),
                quality: Some(NumberInput::Number(10_000_000.0)),
                brilliant_mode: Some(brilliant_mode.into()),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(
                config.quality, expected,
                "{version} {brilliant_mode} {polygons}"
            );
        }
    }

    #[test]
    fn serialized_configs_infer_quality_generation_without_private_version() {
        for (mode, brilliant_mode, polygons, quality, expected) in [
            ("Fast", None, "Quad", 100_001.0, 100_000),
            ("Brilliant", None, "Quad", 1_000_000.0, 1_000_000),
            (
                "Brilliant",
                Some("gen-2.5-medium"),
                "Quad",
                200_001.0,
                200_000,
            ),
            (
                "Brilliant",
                Some("gen-2.5-extreme-high"),
                "Raw",
                10_000_000.0,
                10_000_000,
            ),
        ] {
            let config = ConfigInput {
                mode: Some(mode.into()),
                brilliant_mode: brilliant_mode.map(str::to_owned),
                polygons: Some(polygons.into()),
                quality: Some(NumberInput::Number(quality)),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.quality, expected);
        }
    }

    #[test]
    fn every_documented_enum_value_is_preserved() {
        for (value, expected) in [
            ("Fast", GenerationMode::Fast),
            ("Default", GenerationMode::Default),
            ("Detail", GenerationMode::Detail),
            ("Smooth", GenerationMode::Smooth),
            ("Brilliant", GenerationMode::Brilliant),
        ] {
            let config = ConfigInput {
                mode: Some(value.into()),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.mode, expected);
        }
        for (value, expected) in [
            ("obj", ModelFormat::Obj),
            ("fbx", ModelFormat::Fbx),
            ("stl", ModelFormat::Stl),
        ] {
            let config = ConfigInput {
                model: Some(value.into()),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.model, expected);
        }
        for (value, expected) in [
            ("gen-2.5-extreme-low", BrilliantMode::ExtremeLow),
            ("gen-2.5-low", BrilliantMode::Low),
            ("gen-2.5-medium", BrilliantMode::Medium),
            ("gen-2.5-high", BrilliantMode::High),
            ("gen-2.5-extreme-high", BrilliantMode::ExtremeHigh),
        ] {
            let config = ConfigInput {
                mode: Some("Brilliant".into()),
                brilliant_mode: Some(value.into()),
                ..ConfigInput::default()
            }
            .normalize();
            assert_eq!(config.brilliant_mode, Some(expected));
        }
    }
}
