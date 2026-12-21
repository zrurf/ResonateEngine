//! Module descriptors, versions, and dependency declarations

use std::fmt;
use std::str::FromStr;

use crate::lifecycle::InitPhase;

/// Semantic version of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ModuleVersion {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse a `major.minor.patch` version without pre-release or build metadata.
    pub fn parse(text: &str) -> Result<Self, ModuleVersionError> {
        text.parse()
    }
}

impl fmt::Display for ModuleVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for ModuleVersion {
    type Err = ModuleVersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return Err(ModuleVersionError::new(text));
        }
        let mut values = [0u32; 3];
        for (slot, part) in values.iter_mut().zip(parts) {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ModuleVersionError::new(text));
            }
            *slot = part.parse().map_err(|_| ModuleVersionError::new(text))?;
        }
        Ok(Self::new(values[0], values[1], values[2]))
    }
}

/// Error returned when parsing a module version fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleVersionError {
    input: String,
}

impl ModuleVersionError {
    fn new(input: &str) -> Self {
        Self {
            input: input.to_string(),
        }
    }
}

impl fmt::Display for ModuleVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid module version '{}'", self.input)
    }
}

impl std::error::Error for ModuleVersionError {}

/// Version constraint attached to a module dependency.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VersionRequirement {
    #[default]
    Any,
    AtLeast(ModuleVersion),
    Exact(ModuleVersion),
}

impl VersionRequirement {
    /// Parse `*`, `>=major.minor.patch`, `==major.minor.patch`, or a bare version (exact).
    pub fn parse(text: &str) -> Result<Self, ModuleVersionError> {
        let text = text.trim();
        if text == "*" {
            return Ok(Self::Any);
        }
        if let Some(rest) = text.strip_prefix(">=") {
            return Ok(Self::AtLeast(ModuleVersion::parse(rest.trim())?));
        }
        if let Some(rest) = text.strip_prefix("==") {
            return Ok(Self::Exact(ModuleVersion::parse(rest.trim())?));
        }
        Ok(Self::Exact(ModuleVersion::parse(text)?))
    }

    pub fn matches(&self, version: ModuleVersion) -> bool {
        match self {
            Self::Any => true,
            Self::AtLeast(minimum) => version >= *minimum,
            Self::Exact(expected) => version == *expected,
        }
    }
}

impl FromStr for VersionRequirement {
    type Err = ModuleVersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl fmt::Display for VersionRequirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("*"),
            Self::AtLeast(minimum) => write!(f, ">={minimum}"),
            Self::Exact(expected) => write!(f, "=={expected}"),
        }
    }
}

/// Implementation category of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModuleKind {
    Rust,
    CSharp,
    AssetConfiguration,
    ExternalTool,
}

/// Dependency from one module to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDependency {
    pub id: String,
    pub requirement: VersionRequirement,
    pub optional: bool,
}

impl ModuleDependency {
    pub fn required(id: impl Into<String>, requirement: VersionRequirement) -> Self {
        Self {
            id: id.into(),
            requirement,
            optional: false,
        }
    }

    pub fn optional(id: impl Into<String>, requirement: VersionRequirement) -> Self {
        Self {
            id: id.into(),
            requirement,
            optional: true,
        }
    }

    pub fn any(id: impl Into<String>) -> Self {
        Self::required(id, VersionRequirement::Any)
    }
}

/// Declarations of services and registry contributions owned by a module.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModuleContributions {
    pub services: Vec<String>,
    pub extension_points: Vec<String>,
    pub extension_contributions: Vec<(String, String)>,
    pub uri_schemes: Vec<String>,
    pub cvars: Vec<String>,
    pub console_commands: Vec<String>,
    pub settings: Vec<String>,
    pub capabilities: Vec<String>,
}

impl ModuleContributions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn service(mut self, name: impl Into<String>) -> Self {
        self.services.push(name.into());
        self
    }

    pub fn extension_point(mut self, id: impl Into<String>) -> Self {
        self.extension_points.push(id.into());
        self
    }

    pub fn extension_contribution(
        mut self,
        point_id: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        self.extension_contributions
            .push((point_id.into(), key.into()));
        self
    }

    pub fn uri_scheme(mut self, scheme: impl Into<String>) -> Self {
        self.uri_schemes.push(scheme.into());
        self
    }

    pub fn cvar(mut self, name: impl Into<String>) -> Self {
        self.cvars.push(name.into());
        self
    }

    pub fn console_command(mut self, name: impl Into<String>) -> Self {
        self.console_commands.push(name.into());
        self
    }

    pub fn setting(mut self, name: impl Into<String>) -> Self {
        self.settings.push(name.into());
        self
    }

    pub fn capability(mut self, id: impl Into<String>) -> Self {
        self.capabilities.push(id.into());
        self
    }
}

/// Static declaration of a runtime module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDescriptor {
    pub id: String,
    pub version: ModuleVersion,
    pub kind: ModuleKind,
    pub phase: InitPhase,
    pub dependencies: Vec<ModuleDependency>,
    /// Optional modules may fail initialization without aborting startup.
    pub optional: bool,
    /// Services and registry definitions this module is allowed to register.
    pub contributions: ModuleContributions,
}

impl ModuleDescriptor {
    pub fn new(id: impl Into<String>, version: ModuleVersion, phase: InitPhase) -> Self {
        Self {
            id: id.into(),
            version,
            kind: ModuleKind::Rust,
            phase,
            dependencies: Vec::new(),
            optional: false,
            contributions: ModuleContributions::default(),
        }
    }

    pub fn with_kind(mut self, kind: ModuleKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_dependency(mut self, dependency: ModuleDependency) -> Self {
        self.dependencies.push(dependency);
        self
    }

    pub fn with_optional_dependency(
        mut self,
        id: impl Into<String>,
        requirement: VersionRequirement,
    ) -> Self {
        self.dependencies
            .push(ModuleDependency::optional(id, requirement));
        self
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    pub fn with_contributions(mut self, contributions: ModuleContributions) -> Self {
        self.contributions = contributions;
        self
    }
}
