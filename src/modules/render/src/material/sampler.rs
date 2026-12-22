use resonate_rhi::{AddressMode, BorderColor, CompareOp, FilterMode, SamplerDesc};
use serde::{Deserialize, Serialize};

use super::MaterialError;

/// Material-level texture filter mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialFilterMode {
    Nearest,
    Linear,
}

impl MaterialFilterMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "nearest" => Some(Self::Nearest),
            "linear" => Some(Self::Linear),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nearest => "nearest",
            Self::Linear => "linear",
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Nearest => 0,
            Self::Linear => 1,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Nearest),
            1 => Some(Self::Linear),
            _ => None,
        }
    }
}

/// Material-level texture addressing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialAddressMode {
    ClampToEdge,
    Repeat,
    MirrorRepeat,
    ClampToBorder,
}

impl MaterialAddressMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "clamp" | "clamp_to_edge" | "clamp_edge" | "edge" => Some(Self::ClampToEdge),
            "repeat" | "wrap" => Some(Self::Repeat),
            "mirror" | "mirror_repeat" | "mirrored_repeat" => Some(Self::MirrorRepeat),
            "clamp_to_border" | "border" => Some(Self::ClampToBorder),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClampToEdge => "clamp_to_edge",
            Self::Repeat => "repeat",
            Self::MirrorRepeat => "mirror_repeat",
            Self::ClampToBorder => "clamp_to_border",
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::ClampToEdge => 0,
            Self::Repeat => 1,
            Self::MirrorRepeat => 2,
            Self::ClampToBorder => 3,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::ClampToEdge),
            1 => Some(Self::Repeat),
            2 => Some(Self::MirrorRepeat),
            3 => Some(Self::ClampToBorder),
            _ => None,
        }
    }
}

/// Material-level sampler comparison operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialCompareOp {
    Never,
    Less,
    Equal,
    LessOrEqual,
    Greater,
    NotEqual,
    GreaterOrEqual,
    Always,
}

impl MaterialCompareOp {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "never" => Some(Self::Never),
            "less" => Some(Self::Less),
            "equal" => Some(Self::Equal),
            "less_equal" | "less_or_equal" | "lequal" => Some(Self::LessOrEqual),
            "greater" => Some(Self::Greater),
            "not_equal" | "notequal" => Some(Self::NotEqual),
            "greater_equal" | "greater_or_equal" | "gequal" => Some(Self::GreaterOrEqual),
            "always" => Some(Self::Always),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Less => "less",
            Self::Equal => "equal",
            Self::LessOrEqual => "less_or_equal",
            Self::Greater => "greater",
            Self::NotEqual => "not_equal",
            Self::GreaterOrEqual => "greater_or_equal",
            Self::Always => "always",
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Never => 0,
            Self::Less => 1,
            Self::Equal => 2,
            Self::LessOrEqual => 3,
            Self::Greater => 4,
            Self::NotEqual => 5,
            Self::GreaterOrEqual => 6,
            Self::Always => 7,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Never),
            1 => Some(Self::Less),
            2 => Some(Self::Equal),
            3 => Some(Self::LessOrEqual),
            4 => Some(Self::Greater),
            5 => Some(Self::NotEqual),
            6 => Some(Self::GreaterOrEqual),
            7 => Some(Self::Always),
            _ => None,
        }
    }

    const fn to_rhi(self) -> CompareOp {
        match self {
            Self::Never => CompareOp::Never,
            Self::Less => CompareOp::Less,
            Self::Equal => CompareOp::Equal,
            Self::LessOrEqual => CompareOp::LessOrEqual,
            Self::Greater => CompareOp::Greater,
            Self::NotEqual => CompareOp::NotEqual,
            Self::GreaterOrEqual => CompareOp::GreaterOrEqual,
            Self::Always => CompareOp::Always,
        }
    }
}

/// Border color used when addressing is `ClampToBorder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialBorderColor {
    TransparentBlack,
    OpaqueBlack,
    OpaqueWhite,
}

impl MaterialBorderColor {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "transparent_black" => Some(Self::TransparentBlack),
            "opaque_black" => Some(Self::OpaqueBlack),
            "opaque_white" => Some(Self::OpaqueWhite),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TransparentBlack => "transparent_black",
            Self::OpaqueBlack => "opaque_black",
            Self::OpaqueWhite => "opaque_white",
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::TransparentBlack => 0,
            Self::OpaqueBlack => 1,
            Self::OpaqueWhite => 2,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::TransparentBlack),
            1 => Some(Self::OpaqueBlack),
            2 => Some(Self::OpaqueWhite),
            _ => None,
        }
    }

    const fn to_rhi(self) -> BorderColor {
        match self {
            Self::TransparentBlack => BorderColor::TransparentBlack,
            Self::OpaqueBlack => BorderColor::OpaqueBlack,
            Self::OpaqueWhite => BorderColor::OpaqueWhite,
        }
    }
}

/// Complete sampler state owned by one material parameter or material instance
/// override. Every material can use a different configuration; identical GPU
/// sampler objects may still be deduplicated by the renderer cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialSampler {
    pub mag_filter: MaterialFilterMode,
    pub min_filter: MaterialFilterMode,
    pub mipmap_filter: MaterialFilterMode,
    pub address_u: MaterialAddressMode,
    pub address_v: MaterialAddressMode,
    pub address_w: MaterialAddressMode,
    pub compare: Option<MaterialCompareOp>,
    pub border_color: MaterialBorderColor,
    pub max_anisotropy: u8,
    pub lod_min_clamp: f32,
    pub lod_max_clamp: f32,
}

impl Default for MaterialSampler {
    fn default() -> Self {
        Self {
            mag_filter: MaterialFilterMode::Linear,
            min_filter: MaterialFilterMode::Linear,
            mipmap_filter: MaterialFilterMode::Linear,
            address_u: MaterialAddressMode::ClampToEdge,
            address_v: MaterialAddressMode::ClampToEdge,
            address_w: MaterialAddressMode::ClampToEdge,
            compare: None,
            border_color: MaterialBorderColor::TransparentBlack,
            max_anisotropy: 1,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
        }
    }
}

impl MaterialSampler {
    /// Parse one of the legacy shorthand sampler presets such as
    /// `nearest_repeat` or `linear_clamp`.
    pub fn from_preset(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        let (filter, address) = match normalized.as_str() {
            "nearest" | "nearest_clamp" | "nearest_clamped" => (
                MaterialFilterMode::Nearest,
                MaterialAddressMode::ClampToEdge,
            ),
            "linear" | "linear_clamp" | "linear_clamped" => {
                (MaterialFilterMode::Linear, MaterialAddressMode::ClampToEdge)
            }
            "nearest_repeat" | "nearest_wrap" => {
                (MaterialFilterMode::Nearest, MaterialAddressMode::Repeat)
            }
            "linear_repeat" | "linear_wrap" => {
                (MaterialFilterMode::Linear, MaterialAddressMode::Repeat)
            }
            "nearest_mirror" | "nearest_mirror_repeat" => (
                MaterialFilterMode::Nearest,
                MaterialAddressMode::MirrorRepeat,
            ),
            "linear_mirror" | "linear_mirror_repeat" => (
                MaterialFilterMode::Linear,
                MaterialAddressMode::MirrorRepeat,
            ),
            _ => return None,
        };
        Some(Self {
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: filter,
            address_u: address,
            address_v: address,
            address_w: address,
            ..Self::default()
        })
    }

    /// Validate sampler fields using the same constraints as the RHI sampler
    /// descriptor; returns a human-readable message on failure.
    pub(crate) fn validation_message(&self) -> Option<String> {
        if !(1..=16).contains(&self.max_anisotropy) {
            return Some(format!(
                "max_anisotropy {} must be in 1..=16",
                self.max_anisotropy
            ));
        }
        if !self.lod_min_clamp.is_finite()
            || !self.lod_max_clamp.is_finite()
            || self.lod_min_clamp < 0.0
            || self.lod_min_clamp > self.lod_max_clamp
        {
            return Some(
                "LOD clamp must be finite with 0 <= lod_min_clamp <= lod_max_clamp".to_string(),
            );
        }
        None
    }

    pub fn validate(&self) -> Result<(), MaterialError> {
        self.validation_message()
            .map_or(Ok(()), |message| Err(MaterialError::Artifact(message)))
    }

    /// Convert the material-owned sampler configuration to an RHI sampler
    /// descriptor for per-material GPU sampler creation.
    pub fn to_sampler_desc(&self) -> SamplerDesc {
        let filter = |value: MaterialFilterMode| match value {
            MaterialFilterMode::Nearest => FilterMode::Nearest,
            MaterialFilterMode::Linear => FilterMode::Linear,
        };
        let address = |value: MaterialAddressMode| match value {
            MaterialAddressMode::ClampToEdge => AddressMode::ClampToEdge,
            MaterialAddressMode::Repeat => AddressMode::Repeat,
            MaterialAddressMode::MirrorRepeat => AddressMode::MirrorRepeat,
            MaterialAddressMode::ClampToBorder => AddressMode::ClampToBorder,
        };
        SamplerDesc {
            mag_filter: filter(self.mag_filter),
            min_filter: filter(self.min_filter),
            mipmap_filter: filter(self.mipmap_filter),
            address_u: address(self.address_u),
            address_v: address(self.address_v),
            address_w: address(self.address_w),
            compare: self.compare.map(MaterialCompareOp::to_rhi),
            border_color: self.border_color.to_rhi(),
            max_anisotropy: self.max_anisotropy,
            lod_min_clamp: self.lod_min_clamp,
            lod_max_clamp: self.lod_max_clamp,
        }
    }
}
