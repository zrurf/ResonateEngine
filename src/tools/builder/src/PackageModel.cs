namespace Resonate.Builder;

/// <summary>Fixed file names for project and package manifests.</summary>
public static class ManifestFileNames
{
    public const string Project = "resonate.toml";
    public const string Package = "resonate.package.toml";
}

/// <summary>Declared build entry of a package in the organization layer.</summary>
public sealed record PackageBuildSpec(
    string Tool,
    string? Task = null,
    CommandBuildSpec? Command = null,
    CSharpBuildSpec? CSharp = null,
    RustBuildSpec? Rust = null,
    RustEntryBuildSpec? RustEntry = null);

/// <summary>External command/script build entry.</summary>
public sealed record CommandBuildSpec(
    string Command,
    IReadOnlyList<string> Args,
    string WorkingDirectory,
    IReadOnlyDictionary<string, string> Environment);

/// <summary>Role of a C# project inside the Builder C# build layer.</summary>
public enum CSharpBuildRole
{
    Contracts,
    GameModule,
    GameAssembly,
    Plugin,
}

/// <summary>Builder C# build-layer task configuration.</summary>
public sealed record CSharpBuildSpec(
    CSharpBuildRole Role,
    string Project,
    string? AssemblyName,
    string? Configuration,
    string? TargetFramework,
    string? Runtime,
    bool Publish,
    bool SelfContained,
    IReadOnlyDictionary<string, string> Properties);

/// <summary>Builder Rust build-layer task configuration.</summary>
public sealed record RustBuildSpec(
    string Manifest,
    string? PackageName,
    string Profile,
    string? Target,
    IReadOnlyList<string> Features,
    bool NoDefaultFeatures,
    IReadOnlyDictionary<string, string> Environment);

/// <summary>Target artifact kind produced by a generated Rust entry crate.</summary>
public enum RustEntryKind
{
    Cdylib,
    Staticlib,
    Bin,
}

/// <summary>Builder Rust entry-crate composition configuration.</summary>
public sealed record RustEntryBuildSpec(
    string CrateName,
    RustEntryKind Kind,
    string Profile,
    string? Target,
    IReadOnlyDictionary<string, string> Environment);

/// <summary>Per-package cache configuration.</summary>
public sealed record PackageCacheSpec(
    bool Enabled,
    string Strategy,
    IReadOnlyList<string> Inputs,
    IReadOnlyList<string> Exclude)
{
    public static PackageCacheSpec Default { get; } = new(
        true,
        "content",
        [],
        []);
}

/// <summary>Explicit artifact filters relative to a package root or output directory.</summary>
public sealed record PackageArtifactSpec(
    IReadOnlyList<string> Include,
    IReadOnlyList<string> Exclude);

/// <summary>Declared runtime contributions of a module package.</summary>
public sealed record PackageModuleContributionsSpec(
    IReadOnlyList<string> Services,
    IReadOnlyList<string> ExtensionPoints,
    IReadOnlyList<string> ExtensionContributions,
    IReadOnlyList<string> UriSchemes,
    IReadOnlyList<string> Cvars,
    IReadOnlyList<string> ConsoleCommands,
    IReadOnlyList<string> Settings,
    IReadOnlyList<string> Capabilities)
{
    public static PackageModuleContributionsSpec Empty { get; } = new([], [], [], [], [], [], [], []);
}

/// <summary>Declared module dependency with a version constraint.</summary>
public sealed record PackageModuleDependencySpec(string Id, string Version, bool Optional);

/// <summary>Runtime module metadata declared by a C# game module or Rust module package.</summary>
public sealed record PackageModuleSpec(
    string Id,
    string Version,
    string? Registration = null,
    PackageModuleContributionsSpec? Contributions = null,
    IReadOnlyList<string>? Platforms = null,
    IReadOnlyList<PackageModuleDependencySpec>? Dependencies = null,
    IReadOnlyList<string>? Architectures = null);

/// <summary>Builder compile-time plugin declaration in the project manifest.</summary>
public sealed record BuilderPluginSpec(
    string Name,
    string? Project,
    string? Assembly);

/// <summary>Pinned third-party source checkout declared in the project manifest.</summary>
public sealed record ThirdPartyDependency(
    string Name,
    string Git,
    string? Tag,
    string? Commit);

/// <summary>Root project manifest (<c>resonate.toml</c>).</summary>
public sealed record ProjectManifest(
    string RootDirectory,
    string ManifestPath,
    string Name,
    string? Version,
    IReadOnlyList<string> PackageIncludes,
    IReadOnlyList<string> PackageExcludes,
    string? DefaultProfile,
    IReadOnlyList<string>? EnabledModules,
    IReadOnlyDictionary<string, IReadOnlyList<string>> ModuleFeatures,
    IReadOnlyList<BuilderPluginSpec> Plugins,
    IReadOnlyList<ThirdPartyDependency>? ThirdParty = null);

/// <summary>Discovered workspace: project manifest plus parsed package manifests.</summary>
public sealed record ProjectWorkspace(
    ProjectManifest Project,
    IReadOnlyList<PackageManifest> Packages,
    PackageGraph PackagesGraph);
