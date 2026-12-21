using System.Collections;
using System.Globalization;
using Tomlyn;
using Tomlyn.Model;

namespace Resonate.Builder;

/// <summary>Tomlyn-based strict loader for project and package manifests.</summary>
public static class ManifestLoader
{
    private const int CurrentSchema = 1;

    private static readonly HashSet<string> DefaultExcludedDirectoryNames = new(StringComparer.OrdinalIgnoreCase)
    {
        ".git",
        ".build",
        "bin",
        "obj",
        "target",
        "node_modules",
    };

    private static readonly string[] DefaultPackageExcludes =
    [
        "**/.git",
        "**/.build",
        "**/bin",
        "**/obj",
        "**/target",
        "**/node_modules",
    ];

    public static ProjectManifest LoadProject(string manifestPath)
    {
        string file = Path.GetFullPath(manifestPath);
        TomlTable root = ParseToml(file);
        ValidateSchema(root, file);
        EnsureAllowedKeys(root, file, "", ["schema", "project", "packages", "build", "modules", "third_party"]);

        TomlTable projectTable = RequireTable(root, "project", file, "");
        EnsureAllowedKeys(projectTable, file, "project", ["name", "version"]);
        string name = RequireString(projectTable, "name", file, "project");
        if (string.IsNullOrWhiteSpace(name))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "project.name must not be empty");
        }
        string? version = OptionalString(projectTable, "version", file, "project");

        IReadOnlyList<string> includes = ["."];
        IReadOnlyList<string> excludes = [];
        if (OptionalTable(root, "packages", file, "") is { } packagesTable)
        {
            EnsureAllowedKeys(packagesTable, file, "packages", ["include", "exclude"]);
            IReadOnlyList<string> parsedIncludes = OptionalStringArray(packagesTable, "include", file, "packages");
            if (parsedIncludes.Count > 0)
            {
                includes = parsedIncludes;
            }
            foreach (string include in includes)
            {
                if (include.Contains('*') || include.Contains('?'))
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        $"packages.include entry '{include}' must be a directory path, not a glob");
                }
                ValidateRelativeLiteral(include, file, "packages.include");
            }
            excludes = OptionalStringArray(packagesTable, "exclude", file, "packages");
            foreach (string pattern in excludes)
            {
                GlobPattern.ValidatePattern(pattern, file, "packages.exclude");
            }
        }

        string? defaultProfile = null;
        List<BuilderPluginSpec> plugins = [];
        if (OptionalTable(root, "build", file, "") is { } buildTable)
        {
            EnsureAllowedKeys(buildTable, file, "build", ["default_profile", "plugins"]);
            defaultProfile = OptionalString(buildTable, "default_profile", file, "build");
            if (OptionalTable(buildTable, "plugins", file, "build") is { } pluginsTable)
            {
                foreach ((string pluginName, object? value) in pluginsTable)
                {
                    if (value is not TomlTable pluginTable)
                    {
                        throw ManifestErrors.InvalidType(file, "manifest.invalid-type", $"build.plugins.{pluginName}", "a table");
                    }
                    EnsureAllowedKeys(pluginTable, file, $"build.plugins.{pluginName}", ["project", "assembly"]);
                    string? project = OptionalString(pluginTable, "project", file, $"build.plugins.{pluginName}");
                    string? assembly = OptionalString(pluginTable, "assembly", file, $"build.plugins.{pluginName}");
                    if ((project is null) == (assembly is null))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.invalid-value",
                            $"build.plugins.{pluginName} must declare exactly one of 'project' or 'assembly'");
                    }
                    if (project is not null)
                    {
                        ValidateRelativeLiteral(project, file, $"build.plugins.{pluginName}.project");
                    }
                    if (assembly is not null)
                    {
                        ValidateRelativeLiteral(assembly, file, $"build.plugins.{pluginName}.assembly");
                    }
                    if (pluginName.Length == 0 || pluginName.Any(char.IsWhiteSpace))
                    {
                        throw ManifestErrors.Invalid(file, "manifest.invalid-value", $"invalid plugin name '{pluginName}'");
                    }
                    plugins.Add(new BuilderPluginSpec(pluginName, project, assembly));
                }
            }
        }

        IReadOnlyList<string>? enabledModules = null;
        IReadOnlyDictionary<string, IReadOnlyList<string>> moduleFeatures =
            new Dictionary<string, IReadOnlyList<string>>(StringComparer.Ordinal);
        if (OptionalTable(root, "modules", file, "") is { } modulesTable)
        {
            EnsureAllowedKeys(modulesTable, file, "modules", ["enabled", "features"]);
            IReadOnlyList<string> enabled = OptionalStringArray(modulesTable, "enabled", file, "modules");
            foreach (string moduleId in enabled)
            {
                if (string.IsNullOrWhiteSpace(moduleId) || moduleId.Any(char.IsWhiteSpace))
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        $"invalid module id '{moduleId}' in modules.enabled");
                }
            }
            if (enabled.Count != enabled.Distinct(StringComparer.Ordinal).Count())
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.duplicate-value",
                    "modules.enabled contains duplicate module ids");
            }
            enabledModules = enabled;
            if (OptionalTable(modulesTable, "features", file, "modules") is { } featuresTable)
            {
                SortedDictionary<string, IReadOnlyList<string>> parsedFeatures = new(StringComparer.Ordinal);
                foreach ((string moduleId, object? featureValue) in featuresTable.OrderBy(
                    pair => pair.Key,
                    StringComparer.Ordinal))
                {
                    if (string.IsNullOrWhiteSpace(moduleId) || moduleId.Any(char.IsWhiteSpace))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.invalid-value",
                            $"invalid module id '{moduleId}' in modules.features");
                    }
                    if (featureValue is string || featureValue is TomlTable || featureValue is not IEnumerable)
                    {
                        throw ManifestErrors.InvalidType(
                            file,
                            "manifest.invalid-type",
                            $"modules.features.{moduleId}",
                            "an array of strings");
                    }
                    IReadOnlyList<string> features = OptionalStringArray(
                        featuresTable,
                        moduleId,
                        file,
                        "modules.features");
                    foreach (string feature in features)
                    {
                        if (string.IsNullOrWhiteSpace(feature) || feature.Any(char.IsWhiteSpace))
                        {
                            throw ManifestErrors.Invalid(
                                file,
                                "manifest.invalid-value",
                                $"invalid feature '{feature}' in modules.features.{moduleId}");
                        }
                    }
                    if (features.Count != features.Distinct(StringComparer.Ordinal).Count())
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.duplicate-value",
                            $"modules.features.{moduleId} contains duplicate features");
                    }
                    parsedFeatures[moduleId] = features;
                }
                moduleFeatures = parsedFeatures;
            }
        }

        string rootDirectory = Path.GetDirectoryName(file)
            ?? throw new BuilderException("manifest.invalid-path", $"cannot resolve directory of '{file}'");
        List<ThirdPartyDependency> thirdParty = [];
        if (OptionalTable(root, "third_party", file, "") is { } thirdPartyTable)
        {
            foreach ((string dependencyName, object? value) in thirdPartyTable.OrderBy(pair => pair.Key, StringComparer.Ordinal))
            {
                if (dependencyName.Length == 0
                    || dependencyName.Any(char.IsWhiteSpace)
                    || dependencyName.IndexOfAny(['/', '\\']) >= 0)
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        $"third_party contains invalid dependency name '{dependencyName}'");
                }
                if (value is not TomlTable dependencyTable)
                {
                    throw ManifestErrors.InvalidType(
                        file,
                        "manifest.invalid-type",
                        $"third_party.{dependencyName}",
                        "a table");
                }
                string location = $"third_party.{dependencyName}";
                EnsureAllowedKeys(dependencyTable, file, location, ["git", "tag", "commit"]);
                string git = RequireString(dependencyTable, "git", file, location);
                if (string.IsNullOrWhiteSpace(git))
                {
                    throw ManifestErrors.Invalid(file, "manifest.invalid-value", $"{location}.git must not be empty");
                }
                string? tag = OptionalString(dependencyTable, "tag", file, location);
                if (tag is not null
                    && (string.IsNullOrWhiteSpace(tag)
                        || tag.Any(char.IsWhiteSpace)
                        || tag.IndexOfAny(['/', '\\']) >= 0
                        || tag is "." or ".."))
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        $"{location}.tag must not be empty, contain whitespace or path separators");
                }
                string? commit = OptionalString(dependencyTable, "commit", file, location);
                if (commit is not null)
                {
                    if (commit.Length != 40 || !commit.All(Uri.IsHexDigit))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.invalid-value",
                            $"{location}.commit must be a full 40-character hexadecimal commit hash");
                    }
                    commit = commit.ToLowerInvariant();
                }
                if (tag is null && commit is null)
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.missing-key",
                        $"{location} must declare 'tag' or 'commit'");
                }
                thirdParty.Add(new ThirdPartyDependency(dependencyName, git, tag, commit));
            }
        }
        return new ProjectManifest(
            rootDirectory,
            file,
            name,
            version,
            includes,
            excludes,
            defaultProfile,
            enabledModules,
            moduleFeatures,
            plugins,
            thirdParty);
    }

    public static PackageManifest LoadPackage(string manifestPath, string projectRoot)
    {
        string file = Path.GetFullPath(manifestPath);
        string root = Path.GetFullPath(projectRoot);
        string packageDirectory = Path.GetDirectoryName(file)
            ?? throw new BuilderException("manifest.invalid-path", $"cannot resolve package directory of '{file}'");
        string relativePath = Path.GetRelativePath(root, packageDirectory).Replace('\\', '/');
        if (relativePath == ".")
        {
            relativePath = ".";
        }
        else if (relativePath.StartsWith("..", StringComparison.Ordinal) || Path.IsPathRooted(relativePath))
        {
            throw ManifestErrors.Invalid(file, "manifest.package-path", "package directory must be inside the project root");
        }
        PackageGraph.ValidateRelativePath(relativePath);

        TomlTable rootTable = ParseToml(file);
        ValidateSchema(rootTable, file);
        EnsureAllowedKeys(rootTable, file, "", ["schema", "package", "build", "module"]);

        TomlTable packageTable = RequireTable(rootTable, "package", file, "");
        EnsureAllowedKeys(packageTable, file, "package", ["name", "dependencies", "description"]);
        string name = RequireString(packageTable, "name", file, "package");
        if (string.IsNullOrWhiteSpace(name) || name.Any(char.IsWhiteSpace))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"invalid package name '{name}'");
        }
        IReadOnlyList<string> dependencies = OptionalStringArray(packageTable, "dependencies", file, "package");
        foreach (string dependency in dependencies)
        {
            if (string.IsNullOrWhiteSpace(dependency) || dependency.Any(char.IsWhiteSpace))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"invalid dependency name '{dependency}'");
            }
        }
        if (dependencies.Count != dependencies.Distinct(StringComparer.Ordinal).Count())
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.duplicate-value",
                "package.dependencies contains duplicate package names");
        }
        string description = OptionalString(packageTable, "description", file, "package") ?? string.Empty;

        PackageModuleSpec? module = null;
        if (OptionalTable(rootTable, "module", file, "") is { } moduleTable)
        {
            EnsureAllowedKeys(
                moduleTable,
                file,
                "module",
                [
                    "id",
                    "version",
                    "registration",
                    "contributions",
                    "platforms",
                    "architectures",
                    "dependencies",
                    "optional_dependencies",
                ]);
            string moduleId = RequireString(moduleTable, "id", file, "module");
            string moduleVersion = RequireString(moduleTable, "version", file, "module");
            if (string.IsNullOrWhiteSpace(moduleId) || string.IsNullOrWhiteSpace(moduleVersion))
            {
                throw ManifestErrors.Invalid(file, "manifest.invalid-value", "module.id and module.version must not be empty");
            }
            if (!ModuleSemanticVersion.TryParse(moduleVersion, out _))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"module.version '{moduleVersion}' must be a semantic version (major.minor.patch)");
            }
            string? registration = OptionalString(moduleTable, "registration", file, "module");
            if (registration is not null && !IsIdentifierPath(registration))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"module.registration '{registration}' must be a Rust function path");
            }
            PackageModuleContributionsSpec? contributions = null;
            if (OptionalTable(moduleTable, "contributions", file, "module") is { } contributionsTable)
            {
                contributions = ParseModuleContributions(file, contributionsTable);
            }
            IReadOnlyList<string>? platforms = null;
            if (moduleTable.ContainsKey("platforms"))
            {
                IReadOnlyList<string> parsedPlatforms = OptionalStringArray(
                    moduleTable,
                    "platforms",
                    file,
                    "module");
                if (parsedPlatforms.Count == 0)
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        "module.platforms must not be empty when present");
                }
                List<string> normalizedPlatforms = [];
                foreach (string platform in parsedPlatforms)
                {
                    string normalized = platform.ToLowerInvariant();
                    if (normalized is not ("windows" or "linux" or "macos" or "android" or "ios"))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.invalid-value",
                            $"unknown module platform '{platform}', expected windows, linux, macos, android, or ios");
                    }
                    if (normalizedPlatforms.Contains(normalized, StringComparer.Ordinal))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.duplicate-value",
                            "module.platforms contains duplicate entries");
                    }
                    normalizedPlatforms.Add(normalized);
                }
                platforms = normalizedPlatforms;
            }
            IReadOnlyList<string>? architectures = null;
            if (moduleTable.ContainsKey("architectures"))
            {
                IReadOnlyList<string> parsedArchitectures = OptionalStringArray(
                    moduleTable,
                    "architectures",
                    file,
                    "module");
                if (parsedArchitectures.Count == 0)
                {
                    throw ManifestErrors.Invalid(
                        file,
                        "manifest.invalid-value",
                        "module.architectures must not be empty when present");
                }
                List<string> normalizedArchitectures = [];
                foreach (string architecture in parsedArchitectures)
                {
                    string? normalized = NormalizeArchitecture(architecture);
                    if (normalized is null)
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.invalid-value",
                            $"unknown module architecture '{architecture}', expected x86_64, x86, aarch64, armv7, riscv64, or wasm32");
                    }
                    if (normalizedArchitectures.Contains(normalized, StringComparer.Ordinal))
                    {
                        throw ManifestErrors.Invalid(
                            file,
                            "manifest.duplicate-value",
                            "module.architectures contains duplicate entries");
                    }
                    normalizedArchitectures.Add(normalized);
                }
                architectures = normalizedArchitectures;
            }
            IReadOnlyList<PackageModuleDependencySpec>? moduleDependencies = null;
            List<PackageModuleDependencySpec> parsedDependencies = [];
            HashSet<string> dependencyIds = new(StringComparer.Ordinal);
            if (OptionalTable(moduleTable, "dependencies", file, "module") is { } dependenciesTable)
            {
                ParseModuleDependencies(
                    file,
                    dependenciesTable,
                    "module.dependencies",
                    optional: false,
                    parsedDependencies,
                    dependencyIds);
            }
            if (OptionalTable(moduleTable, "optional_dependencies", file, "module") is { } optionalTable)
            {
                ParseModuleDependencies(
                    file,
                    optionalTable,
                    "module.optional_dependencies",
                    optional: true,
                    parsedDependencies,
                    dependencyIds);
            }
            if (parsedDependencies.Count > 0)
            {
                parsedDependencies.Sort((left, right) => string.CompareOrdinal(left.Id, right.Id));
                moduleDependencies = parsedDependencies;
            }
            module = new PackageModuleSpec(
                moduleId,
                moduleVersion,
                registration,
                contributions,
                platforms,
                moduleDependencies,
                architectures);
        }

        TomlTable buildTable = RequireTable(rootTable, "build", file, "");
        EnsureAllowedKeys(
            buildTable,
            file,
            "build",
            ["tool", "task", "command", "args", "working_directory", "env", "csharp", "rust", "rust_entry", "cache", "artifacts"]);
        string tool = RequireString(buildTable, "tool", file, "build");
        if (string.IsNullOrWhiteSpace(tool))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.tool must not be empty");
        }
        string? task = OptionalString(buildTable, "task", file, "build");
        if (tool is not ("command" or "builder" or "task"))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"unsupported build.tool '{tool}'");
        }
        if (tool is "builder" or "task" && string.IsNullOrWhiteSpace(task))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.missing-key",
                $"build.task is required when tool = \"{tool}\"");
        }
        if (tool == "task")
        {
            if (!ResourceUri.TryParse(task, out ResourceUri? taskUri)
                || taskUri is null
                || !string.Equals(taskUri.Scheme, "task", StringComparison.Ordinal))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"build.task must be a canonical task:// URI, got '{task}'");
            }
            task = taskUri.ToString();
        }
        if (tool == "builder" && task is not ("csharp" or "rust" or "rust-entry"))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"unsupported Builder build task '{task}'");
        }
        CommandBuildSpec? command = null;
        if (tool == "command")
        {
            string commandValue = RequireString(buildTable, "command", file, "build");
            if (string.IsNullOrWhiteSpace(commandValue))
            {
                throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.command must not be empty");
            }
            IReadOnlyList<string> args = OptionalStringArray(buildTable, "args", file, "build");
            string workingDirectory = OptionalString(buildTable, "working_directory", file, "build") ?? ".";
            ValidateRelativeLiteral(workingDirectory, file, "build.working_directory");
            IReadOnlyDictionary<string, string> environment =
                OptionalStringMap(buildTable, "env", file, "build");
            command = new CommandBuildSpec(commandValue, args, workingDirectory, environment);
        }
        else if (buildTable.ContainsKey("command") || buildTable.ContainsKey("args") ||
                 buildTable.ContainsKey("working_directory") || buildTable.ContainsKey("env"))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "build.command/args/working_directory/env are only valid for tool = \"command\"");
        }
        if (tool == "command" && OptionalTable(buildTable, "artifacts", file, "build") is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "build.artifacts");
        }
        if (tool == "task" && OptionalTable(buildTable, "artifacts", file, "build") is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "build.artifacts");
        }

        CSharpBuildSpec? csharp = null;
        if (OptionalTable(buildTable, "csharp", file, "build") is { } csharpTable)
        {
            if (tool != "builder" || task != "csharp")
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    "build.csharp requires build.tool = \"builder\" and build.task = \"csharp\"");
            }
            csharp = ParseCSharpBuild(file, csharpTable);
        }
        if (tool == "builder" && task == "csharp" && csharp is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "build.csharp");
        }
        if (csharp?.Role == CSharpBuildRole.GameModule && module is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "module");
        }

        RustBuildSpec? rust = null;
        if (OptionalTable(buildTable, "rust", file, "build") is { } rustTable)
        {
            if (tool != "builder" || task != "rust")
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    "build.rust requires build.tool = \"builder\" and build.task = \"rust\"");
            }
            rust = ParseRustBuild(file, rustTable);
        }
        if (tool == "builder" && task == "rust" && rust is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "build.rust");
        }
        RustEntryBuildSpec? rustEntry = null;
        if (OptionalTable(buildTable, "rust_entry", file, "build") is { } rustEntryTable)
        {
            if (tool != "builder" || task != "rust-entry")
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    "build.rust_entry requires build.tool = \"builder\" and build.task = \"rust-entry\"");
            }
            rustEntry = ParseRustEntryBuild(file, rustEntryTable, name);
        }
        if (tool == "builder" && task == "rust-entry" && rustEntry is null)
        {
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", "build.rust_entry");
        }
        if (module?.Registration is not null && rust is null)
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "module.registration is only valid for Rust module packages");
        }

        PackageCacheSpec cache = PackageCacheSpec.Default;
        if (OptionalTable(buildTable, "cache", file, "build") is { } cacheTable)
        {
            EnsureAllowedKeys(cacheTable, file, "build.cache", ["enabled", "strategy", "inputs", "exclude"]);
            bool enabled = OptionalBool(cacheTable, "enabled", file, "build.cache", true);
            string strategy = OptionalString(cacheTable, "strategy", file, "build.cache") ?? "content";
            if (string.IsNullOrWhiteSpace(strategy))
            {
                throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.cache.strategy must not be empty");
            }
            IReadOnlyList<string> inputs = OptionalStringArray(cacheTable, "inputs", file, "build.cache");
            IReadOnlyList<string> exclude = OptionalStringArray(cacheTable, "exclude", file, "build.cache");
            foreach (string pattern in inputs)
            {
                GlobPattern.ValidatePattern(pattern, file, "build.cache.inputs");
            }
            foreach (string pattern in exclude)
            {
                GlobPattern.ValidatePattern(pattern, file, "build.cache.exclude");
            }
            cache = new PackageCacheSpec(enabled, strategy, inputs, exclude);
        }

        PackageArtifactSpec? artifacts = null;
        if (OptionalTable(buildTable, "artifacts", file, "build") is { } artifactsTable)
        {
            EnsureAllowedKeys(artifactsTable, file, "build.artifacts", ["include", "exclude"]);
            IReadOnlyList<string> include = OptionalStringArray(artifactsTable, "include", file, "build.artifacts");
            IReadOnlyList<string> exclude = OptionalStringArray(artifactsTable, "exclude", file, "build.artifacts");
            foreach (string pattern in include)
            {
                GlobPattern.ValidatePattern(pattern, file, "build.artifacts.include");
            }
            foreach (string pattern in exclude)
            {
                GlobPattern.ValidatePattern(pattern, file, "build.artifacts.exclude");
            }
            artifacts = new PackageArtifactSpec(include, exclude);
        }
        if (tool == "command" && (artifacts is null || artifacts.Include.Count == 0))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "tool \"command\" requires at least one build.artifacts.include pattern");
        }
        if (tool == "task" && (artifacts is null || artifacts.Include.Count == 0))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "tool \"task\" requires at least one build.artifacts.include pattern");
        }

        return new PackageManifest(name, relativePath, dependencies)
        {
            ManifestPath = file,
            Description = description,
            Build = new PackageBuildSpec(tool, task, command, csharp, rust, rustEntry),
            Cache = cache,
            Artifacts = artifacts,
            Module = module,
        };
    }

    /// <summary>Load the root project manifest and discover all package manifests.</summary>
    public static ProjectWorkspace LoadWorkspace(string projectRoot)
    {
        string root = Path.GetFullPath(projectRoot);
        string projectManifestPath = Path.Combine(root, ManifestFileNames.Project);
        if (!File.Exists(projectManifestPath))
        {
            throw ManifestErrors.Invalid(
                projectManifestPath,
                "manifest.not-found",
                $"project manifest '{ManifestFileNames.Project}' was not found");
        }
        ProjectManifest project = LoadProject(projectManifestPath);
        List<GlobPattern> excludes =
        [
            .. DefaultPackageExcludes.Select(GlobPattern.Compile),
            .. project.PackageExcludes.Select(GlobPattern.Compile),
        ];
        List<string> manifests = DiscoverPackageManifests(root, project, excludes);
        List<PackageManifest> packages = [];
        foreach (string manifest in manifests)
        {
            packages.Add(LoadPackage(manifest, root));
        }
        PackageGraph graph = PackageGraph.Create(packages);
        return new ProjectWorkspace(project, packages, graph);
    }

    private static List<string> DiscoverPackageManifests(
        string root,
        ProjectManifest project,
        IReadOnlyList<GlobPattern> excludes)
    {
        SortedSet<string> discovered = new(StringComparer.Ordinal);
        foreach (string include in project.PackageIncludes)
        {
            string normalizedInclude = include.Replace('\\', '/');
            if (normalizedInclude is "." or "")
            {
                normalizedInclude = string.Empty;
            }
            string startDirectory = normalizedInclude.Length == 0
                ? root
                : Path.GetFullPath(Path.Combine(root, normalizedInclude.Replace('/', Path.DirectorySeparatorChar)));
            if (!startDirectory.StartsWith(root, StringComparison.OrdinalIgnoreCase))
            {
                throw ManifestErrors.Invalid(
                    project.ManifestPath,
                    "manifest.invalid-value",
                    $"packages.include '{include}' escapes the project root");
            }
            if (!Directory.Exists(startDirectory))
            {
                throw ManifestErrors.Invalid(
                    project.ManifestPath,
                    "manifest.package-root-missing",
                    $"packages.include directory '{include}' does not exist");
            }
            Stack<string> pending = new();
            pending.Push(startDirectory);
            while (pending.Count > 0)
            {
                string directory = pending.Pop();
                string relative = Path.GetRelativePath(root, directory).Replace('\\', '/');
                if (relative == ".")
                {
                    relative = string.Empty;
                }
                if (relative.Length > 0 && IsExcludedDirectory(relative, excludes))
                {
                    continue;
                }
                string manifest = Path.Combine(directory, ManifestFileNames.Package);
                if (File.Exists(manifest))
                {
                    discovered.Add(Path.GetFullPath(manifest));
                }
                List<string> children = Directory
                    .EnumerateDirectories(directory, "*", SearchOption.TopDirectoryOnly)
                    .OrderBy(path => path, StringComparer.OrdinalIgnoreCase)
                    .ToList();
                for (int index = children.Count - 1; index >= 0; index--)
                {
                    string childRelative = Path.GetRelativePath(root, children[index]).Replace('\\', '/');
                    if (!IsExcludedDirectory(childRelative, excludes))
                    {
                        pending.Push(children[index]);
                    }
                }
            }
        }
        return discovered.ToList();
    }

    private static bool IsExcludedDirectory(string relativePath, IReadOnlyList<GlobPattern> excludes)
    {
        string name = Path.GetFileName(relativePath);
        if (DefaultExcludedDirectoryNames.Contains(name))
        {
            return true;
        }
        foreach (GlobPattern pattern in excludes)
        {
            if (pattern.IsMatch(relativePath))
            {
                return true;
            }
        }
        return false;
    }

    private static CSharpBuildSpec ParseCSharpBuild(string file, TomlTable table)
    {
        EnsureAllowedKeys(
            table,
            file,
            "build.csharp",
            ["role", "project", "assembly_name", "configuration", "target_framework", "runtime", "publish", "self_contained", "properties"]);
        string roleText = RequireString(table, "role", file, "build.csharp");
        CSharpBuildRole role = roleText switch
        {
            "contracts" => CSharpBuildRole.Contracts,
            "game-module" => CSharpBuildRole.GameModule,
            "game-assembly" => CSharpBuildRole.GameAssembly,
            "plugin" => CSharpBuildRole.Plugin,
            _ => throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"unknown C# build role '{roleText}', expected contracts, game-module, game-assembly, or plugin"),
        };
        string project = RequireString(table, "project", file, "build.csharp");
        ValidateRelativeLiteral(project, file, "build.csharp.project");
        if (!project.EndsWith(".csproj", StringComparison.OrdinalIgnoreCase))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "build.csharp.project must reference a .csproj file");
        }
        string? assemblyName = OptionalString(table, "assembly_name", file, "build.csharp");
        if (assemblyName is not null && string.IsNullOrWhiteSpace(assemblyName))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.csharp.assembly_name must not be empty");
        }
        string? configuration = OptionalString(table, "configuration", file, "build.csharp");
        string? targetFramework = OptionalString(table, "target_framework", file, "build.csharp");
        string? runtime = OptionalString(table, "runtime", file, "build.csharp");
        bool publish = OptionalBool(table, "publish", file, "build.csharp", false);
        bool selfContained = OptionalBool(table, "self_contained", file, "build.csharp", false);
        IReadOnlyDictionary<string, string> properties =
            OptionalStringMap(table, "properties", file, "build.csharp");
        return new CSharpBuildSpec(
            role,
            project,
            assemblyName,
            configuration,
            targetFramework,
            runtime,
            publish,
            selfContained,
            properties);
    }

    private static RustBuildSpec ParseRustBuild(string file, TomlTable table)
    {
        EnsureAllowedKeys(
            table,
            file,
            "build.rust",
            ["manifest", "package", "profile", "target", "features", "no_default_features", "env"]);
        string manifest = OptionalString(table, "manifest", file, "build.rust") ?? "Cargo.toml";
        ValidateRelativeLiteral(manifest, file, "build.rust.manifest");
        string normalizedManifest = manifest.Replace('\\', '/');
        if (!string.Equals(normalizedManifest, "Cargo.toml", StringComparison.OrdinalIgnoreCase)
            && !normalizedManifest.EndsWith("/Cargo.toml", StringComparison.OrdinalIgnoreCase))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "build.rust.manifest must reference a Cargo.toml file");
        }
        string? packageName = OptionalString(table, "package", file, "build.rust");
        if (packageName is not null && string.IsNullOrWhiteSpace(packageName))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.rust.package must not be empty");
        }
        string profile = OptionalString(table, "profile", file, "build.rust") ?? "dev";
        if (string.IsNullOrWhiteSpace(profile) || profile.Any(char.IsWhiteSpace))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.rust.profile must not be empty or contain whitespace");
        }
        string? target = OptionalString(table, "target", file, "build.rust");
        if (target is not null && (string.IsNullOrWhiteSpace(target) || target.Any(char.IsWhiteSpace)))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.rust.target must not be empty or contain whitespace");
        }
        IReadOnlyList<string> features = OptionalStringArray(table, "features", file, "build.rust");
        foreach (string feature in features)
        {
            if (string.IsNullOrWhiteSpace(feature) || feature.Any(char.IsWhiteSpace))
            {
                throw ManifestErrors.Invalid(file, "manifest.invalid-value", "build.rust.features entries must not be empty or contain whitespace");
            }
        }
        bool noDefaultFeatures = OptionalBool(table, "no_default_features", file, "build.rust", false);
        IReadOnlyDictionary<string, string> environment = OptionalStringMap(table, "env", file, "build.rust");
        return new RustBuildSpec(
            normalizedManifest,
            packageName,
            profile,
            target,
            features,
            noDefaultFeatures,
            environment);
    }

    private static PackageModuleContributionsSpec ParseModuleContributions(
        string file,
        TomlTable table)
    {
        EnsureAllowedKeys(
            table,
            file,
            "module.contributions",
            [
                "services",
                "extension_points",
                "extension_contributions",
                "uri_schemes",
                "cvars",
                "console_commands",
                "settings",
                "capabilities",
            ]);
        IReadOnlyList<string> services = ParseContributionList(
            OptionalStringArray(table, "services", file, "module.contributions"),
            file,
            "module.contributions.services");
        IReadOnlyList<string> extensionPoints = ParseContributionList(
            OptionalStringArray(table, "extension_points", file, "module.contributions"),
            file,
            "module.contributions.extension_points");
        IReadOnlyList<string> extensionContributions = ParseContributionList(
            OptionalStringArray(table, "extension_contributions", file, "module.contributions"),
            file,
            "module.contributions.extension_contributions");
        foreach (string contribution in extensionContributions)
        {
            string[] parts = contribution.Split(':');
            if (parts.Length != 2 || parts.Any(part => string.IsNullOrWhiteSpace(part)))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"module.contributions.extension_contributions entry '{contribution}' must be '<point_id>:<key>'");
            }
        }
        return new PackageModuleContributionsSpec(
            services,
            extensionPoints,
            extensionContributions,
            ParseContributionList(
                OptionalStringArray(table, "uri_schemes", file, "module.contributions"),
                file,
                "module.contributions.uri_schemes"),
            ParseContributionList(
                OptionalStringArray(table, "cvars", file, "module.contributions"),
                file,
                "module.contributions.cvars"),
            ParseContributionList(
                OptionalStringArray(table, "console_commands", file, "module.contributions"),
                file,
                "module.contributions.console_commands"),
            ParseContributionList(
                OptionalStringArray(table, "settings", file, "module.contributions"),
                file,
                "module.contributions.settings"),
            ParseContributionList(
                OptionalStringArray(table, "capabilities", file, "module.contributions"),
                file,
                "module.contributions.capabilities"));
    }

    internal static string? NormalizeArchitecture(string architecture) =>
        architecture.Trim().ToLowerInvariant() switch
        {
            "x86_64" or "amd64" or "x64" => "x86_64",
            "x86" or "i386" or "i686" => "x86",
            "aarch64" or "arm64" => "aarch64",
            "armv7" or "arm" => "armv7",
            "riscv64" => "riscv64",
            "wasm32" => "wasm32",
            _ => null,
        };

    private static void ParseModuleDependencies(
        string file,
        TomlTable table,
        string location,
        bool optional,
        List<PackageModuleDependencySpec> output,
        HashSet<string> seenIds)
    {
        foreach ((string dependencyId, object? value) in table.OrderBy(pair => pair.Key, StringComparer.Ordinal))
        {
            if (string.IsNullOrWhiteSpace(dependencyId) || dependencyId.Any(char.IsWhiteSpace))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"{location}: invalid module id '{dependencyId}'");
            }
            if (value is not string requirementText)
            {
                throw ManifestErrors.InvalidType(
                    file,
                    "manifest.invalid-type",
                    $"{location}.{dependencyId}",
                    "a version requirement string");
            }
            if (!ModuleVersionRequirement.TryParse(requirementText, out ModuleVersionRequirement requirement))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"{location}.{dependencyId}: invalid version requirement '{requirementText}'");
            }
            if (!seenIds.Add(dependencyId))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.duplicate-value",
                    $"{location} contains duplicate module dependency '{dependencyId}'");
            }
            output.Add(new PackageModuleDependencySpec(dependencyId, requirement.ToString(), optional));
        }
    }

    private static IReadOnlyList<string> ParseContributionList(
        IReadOnlyList<string> entries,
        string file,
        string location)
    {
        foreach (string entry in entries)
        {
            if (string.IsNullOrWhiteSpace(entry) || entry.Any(char.IsWhiteSpace))
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-value",
                    $"{location} entries must not be empty or contain whitespace");
            }
        }
        if (entries.Count != entries.Distinct(StringComparer.Ordinal).Count())
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.duplicate-value",
                $"{location} contains duplicate entries");
        }
        return entries;
    }

    private static RustEntryBuildSpec ParseRustEntryBuild(
        string file,
        TomlTable table,
        string packageName)
    {
        EnsureAllowedKeys(
            table,
            file,
            "build.rust_entry",
            ["crate_name", "crate_type", "profile", "target", "env"]);
        string? configuredName = OptionalString(table, "crate_name", file, "build.rust_entry");
        string crateName = configuredName ?? packageName.Replace('-', '_');
        if (!IsRustIdentifier(crateName))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"build.rust_entry.crate_name '{crateName}' is not a valid Rust crate identifier");
        }
        string crateTypeText = OptionalString(table, "crate_type", file, "build.rust_entry") ?? "cdylib";
        RustEntryKind kind = crateTypeText switch
        {
            "cdylib" => RustEntryKind.Cdylib,
            "staticlib" => RustEntryKind.Staticlib,
            "bin" => RustEntryKind.Bin,
            _ => throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                $"unknown build.rust_entry.crate_type '{crateTypeText}', expected cdylib, staticlib, or bin"),
        };
        string profile = OptionalString(table, "profile", file, "build.rust_entry") ?? "dev";
        if (string.IsNullOrWhiteSpace(profile) || profile.Any(char.IsWhiteSpace))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "build.rust_entry.profile must not be empty or contain whitespace");
        }
        string? target = OptionalString(table, "target", file, "build.rust_entry");
        if (target is not null && (string.IsNullOrWhiteSpace(target) || target.Any(char.IsWhiteSpace)))
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.invalid-value",
                "build.rust_entry.target must not be empty or contain whitespace");
        }
        IReadOnlyDictionary<string, string> environment = OptionalStringMap(table, "env", file, "build.rust_entry");
        return new RustEntryBuildSpec(crateName, kind, profile, target, environment);
    }

    private static bool IsIdentifierPath(string path)
    {
        return path.Split("::").All(IsRustIdentifier);
    }

    private static bool IsRustIdentifier(string text)
    {
        if (text.Length == 0)
        {
            return false;
        }
        char first = text[0];
        if (!(char.IsAsciiLetter(first) || first == '_'))
        {
            return false;
        }
        return text.Skip(1).All(character => char.IsAsciiLetterOrDigit(character) || character == '_');
    }

    private static void ValidateSchema(TomlTable root, string file)
    {
        if (!root.TryGetValue("schema", out object? value) || value is not long schema)
        {
            throw ManifestErrors.MissingKey(file, "manifest.schema", "schema");
        }
        if (schema != CurrentSchema)
        {
            throw ManifestErrors.Invalid(
                file,
                "manifest.unsupported-schema",
                $"unsupported manifest schema {schema.ToString(CultureInfo.InvariantCulture)}; expected {CurrentSchema}");
        }
    }

    internal static void ValidateRelativeLiteral(string path, string file, string location)
    {
        if (string.IsNullOrWhiteSpace(path) || Path.IsPathRooted(path))
        {
            throw ManifestErrors.Invalid(file, "manifest.invalid-path", $"{location}: path '{path}' must be relative");
        }
        string normalized = path.Replace('\\', '/');
        if (normalized == ".")
        {
            return;
        }
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment == "." || segment == "..")
            {
                throw ManifestErrors.Invalid(
                    file,
                    "manifest.invalid-path",
                    $"{location}: path '{path}' contains an invalid segment");
            }
        }
    }

    private static TomlTable ParseToml(string file)
    {
        try
        {
            TomlTable? model = TomlSerializer.Deserialize<TomlTable>(File.ReadAllText(file));
            return model ?? throw new BuilderException("manifest.toml-parse", $"{file}: empty TOML document");
        }
        catch (TomlException exception)
        {
            throw new BuilderException("manifest.toml-parse", $"{file}: {exception.Message}", exception);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException)
        {
            throw new BuilderException("manifest.io", $"{file}: {exception.Message}", exception);
        }
    }

    private static void EnsureAllowedKeys(TomlTable table, string file, string path, params string[] allowed)
    {
        HashSet<string> allowedSet = new(allowed, StringComparer.Ordinal);
        foreach (string key in table.Keys)
        {
            if (!allowedSet.Contains(key))
            {
                string full = path.Length == 0 ? key : $"{path}.{key}";
                throw ManifestErrors.Invalid(file, "manifest.unknown-key", $"unknown key '{full}'");
            }
        }
    }

    private static TomlTable RequireTable(TomlTable table, string key, string file, string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", full);
        }
        if (value is not TomlTable nested)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a table");
        }
        return nested;
    }

    private static TomlTable? OptionalTable(TomlTable table, string key, string file, string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            return null;
        }
        if (value is not TomlTable nested)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a table");
        }
        return nested;
    }

    private static string RequireString(TomlTable table, string key, string file, string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.MissingKey(file, "manifest.missing-key", full);
        }
        if (value is not string text)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a string");
        }
        return text;
    }

    private static string? OptionalString(TomlTable table, string key, string file, string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            return null;
        }
        if (value is not string text)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a string");
        }
        return text;
    }

    private static bool OptionalBool(TomlTable table, string key, string file, string path, bool fallback)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            return fallback;
        }
        if (value is not bool flag)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a boolean");
        }
        return flag;
    }

    private static IReadOnlyList<string> OptionalStringArray(TomlTable table, string key, string file, string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            return [];
        }
        if (value is string || value is TomlTable || value is not IEnumerable)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "an array of strings");
        }
        List<string> result = [];
        int index = 0;
        foreach (object? item in (IEnumerable)value)
        {
            if (item is not string text)
            {
                string full = path.Length == 0 ? key : $"{path}.{key}";
                throw ManifestErrors.InvalidType(
                    file,
                    "manifest.invalid-type",
                    $"{full}[{index.ToString(CultureInfo.InvariantCulture)}]",
                    "a string");
            }
            result.Add(text);
            index++;
        }
        return result;
    }

    private static IReadOnlyDictionary<string, string> OptionalStringMap(
        TomlTable table,
        string key,
        string file,
        string path)
    {
        if (!table.TryGetValue(key, out object? value))
        {
            return new Dictionary<string, string>(StringComparer.Ordinal);
        }
        if (value is not TomlTable map)
        {
            string full = path.Length == 0 ? key : $"{path}.{key}";
            throw ManifestErrors.InvalidType(file, "manifest.invalid-type", full, "a string map/table");
        }
        SortedDictionary<string, string> result = new(StringComparer.Ordinal);
        foreach ((string entryKey, object? entryValue) in map)
        {
            if (string.IsNullOrWhiteSpace(entryKey))
            {
                string full = path.Length == 0 ? key : $"{path}.{key}";
                throw ManifestErrors.Invalid(file, "manifest.invalid-key", $"{full}: map key must not be empty");
            }
            if (entryValue is not string text)
            {
                string full = path.Length == 0 ? key : $"{path}.{key}";
                throw ManifestErrors.InvalidType(
                    file,
                    "manifest.invalid-type",
                    $"{full}.{entryKey}",
                    "a string");
            }
            result.Add(entryKey, text);
        }
        return result;
    }
}
