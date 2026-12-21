using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

namespace Resonate.Builder;

/// <summary>Organization-layer package build orchestration over manifests, DAG waves, cache, and tools.</summary>
public static class PackageBuildService
{
    /// <summary>
    /// Build a deterministic dry-run plan without executing package providers or
    /// writing package cache entries. Plugins are preflighted so plugin/config
    /// errors surface and cache keys match the build phase. Leaf packages whose
    /// inputs can be hashed report an exact cache hit or miss; dependent packages
    /// report a deferred cache decision until dependency artifacts exist.
    /// </summary>
    public static async Task<PackageBuildPlan> PlanAsync(
        string projectRoot,
        PackageBuildOptions? options = null,
        CancellationToken cancellationToken = default)
    {
        options ??= new PackageBuildOptions();
        ProjectWorkspace workspace = ManifestLoader.LoadWorkspace(projectRoot);
        options = options with
        {
            Profile = options.Profile ?? workspace.Project.DefaultProfile ?? "dev",
        };
        Dictionary<string, PackageManifest> effective = BuildEffectivePackages(workspace, options);
        List<PackageManifest> activePackages = effective.Values
            .OrderBy(package => package.Name, StringComparer.Ordinal)
            .ToList();
        PackageGraph graph = PackageGraph.Create(activePackages);
        PackagePlan packagePlan = graph.CreatePlan();

        string projectDirectory = workspace.Project.RootDirectory;
        string cacheDirectory = options.CacheDirectory
            ?? Path.Combine(projectDirectory, ".build", "cache");
        string generatedRoot = options.GeneratedDirectory
            ?? Path.Combine(projectDirectory, ".build", "gen");
        PackageArtifactCache cache = new(cacheDirectory);
        bool needsDotnetVersion = activePackages.Any(package =>
            package.Dependencies.Count == 0
            && package.Cache.Strategy == "content"
            && package.Build?.CSharp is not null);
        string dotnetVersion = needsDotnetVersion
            ? await QueryDotnetVersionAsync(projectDirectory, options, cancellationToken)
            : string.Empty;
        bool needsRustcVersion = activePackages.Any(package =>
            package.Dependencies.Count == 0
            && package.Cache.Strategy == "content"
            && (package.Build?.Rust is not null || package.Build?.RustEntry is not null));
        string rustcVersion = needsRustcVersion
            ? await QueryRustcVersionAsync(projectDirectory, options, cancellationToken)
            : string.Empty;
        using BuilderPluginHost? pluginHost = activePackages.Any(
            package => string.Equals(package.Build?.Tool, "task", StringComparison.Ordinal))
            ? await BuilderPluginHost.LoadAsync(
                workspace.Project.ManifestPath,
                null,
                new BuilderPluginHostOptions
                {
                    GeneratedDirectory = generatedRoot,
                    DotnetExecutable = options.DotnetExecutable,
                    CommandTimeout = options.CommandTimeout,
                },
                cancellationToken)
            : null;
        string pluginFingerprint = ComputePluginFingerprint(pluginHost);
        Dictionary<string, PackageBuildResult> noResults = new(StringComparer.Ordinal);
        List<PackagePlanEntry> entries = [];
        List<BuilderDiagnostic> diagnostics = [];
        foreach (string name in packagePlan.OrderedNames)
        {
            PackageManifest package = effective[name];
            PackageBuildSpec build = package.Build
                ?? throw new BuilderException(
                    "package.build-missing",
                    $"package '{package.Name}' has no [build] declaration");
            string packageRoot = PackageArtifactUtilities.ResolvePackageRoot(
                projectDirectory,
                package.Path);
            bool cacheEnabled = options.EnableCache && package.Cache.Enabled;
            PackagePlanCache cachePlan;
            if (package.Cache.Strategy != "content")
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "package.cache-strategy-unsupported",
                    DiagnosticSeverity.Error,
                    $"package '{package.Name}': unsupported cache strategy '{package.Cache.Strategy}'",
                    package.Name));
                cachePlan = new PackagePlanCache(
                    cacheEnabled,
                    package.Cache.Strategy,
                    PackagePlanCacheStatus.Deferred,
                    null,
                    "unsupported-cache-strategy");
            }
            else if (!cacheEnabled)
            {
                cachePlan = new PackagePlanCache(false, package.Cache.Strategy, PackagePlanCacheStatus.Disabled, null, null);
            }
            else if (package.Dependencies.Count > 0)
            {
                cachePlan = new PackagePlanCache(
                    true,
                    package.Cache.Strategy,
                    PackagePlanCacheStatus.Deferred,
                    null,
                    "dependency-artifacts-unavailable");
            }
            else
            {
                BuildTaskInput input = new(
                    workspace.Project,
                    package,
                    options,
                    cache,
                    generatedRoot,
                    dotnetVersion,
                    rustcVersion,
                    noResults,
                    pluginHost,
                    pluginFingerprint);
                string key = ComputeCacheKey(input, packageRoot);
                PackagePlanCacheStatus status = cache.TryGet(key, out _)
                    ? PackagePlanCacheStatus.Hit
                    : PackagePlanCacheStatus.Miss;
                cachePlan = new PackagePlanCache(true, package.Cache.Strategy, status, key, null);
            }
            PackageArtifactSpec artifacts = package.Artifacts ?? new PackageArtifactSpec([], []);
            entries.Add(new PackagePlanEntry(
                package.Name,
                package.Path,
                packageRoot,
                package.ManifestPath,
                build.Tool,
                build.Task,
                package.Dependencies,
                cachePlan,
                new PackagePlanArtifacts(artifacts.Include, artifacts.Exclude)));
        }
        return new PackageBuildPlan(
            workspace.Project,
            options.Profile,
            packagePlan.Waves,
            entries,
            diagnostics);
    }

    public static Task<PackageBuildReport> BuildAsync(
        string projectRoot,
        PackageBuildOptions? options = null,
        CancellationToken cancellationToken = default) =>
        BuildAsync(projectRoot, options, progress: null, cancellationToken);

    public static async Task<PackageBuildReport> BuildAsync(
        string projectRoot,
        PackageBuildOptions? options,
        Action<PackageBuildProgress>? progress,
        CancellationToken cancellationToken = default)
    {
        options ??= new PackageBuildOptions();
        ProjectWorkspace workspace = ManifestLoader.LoadWorkspace(projectRoot);
        options = options with
        {
            Profile = options.Profile ?? workspace.Project.DefaultProfile ?? "dev",
        };
        if (workspace.Project.ThirdParty is { Count: > 0 })
        {
            await ThirdPartyService.FetchAsync(
                workspace.Project.RootDirectory,
                new ThirdPartyFetchOptions(CommandTimeout: options.CommandTimeout),
                cancellationToken);
        }
        Dictionary<string, PackageManifest> effective = BuildEffectivePackages(workspace, options);
        List<PackageManifest> activePackages = effective.Values
            .OrderBy(package => package.Name, StringComparer.Ordinal)
            .ToList();
        PackageGraph graph = PackageGraph.Create(activePackages);
        PackagePlan packagePlan = graph.CreatePlan();

        string projectDirectory = workspace.Project.RootDirectory;
        string cacheDirectory = options.CacheDirectory
            ?? Path.Combine(projectDirectory, ".build", "cache");
        string generatedRoot = options.GeneratedDirectory
            ?? Path.Combine(projectDirectory, ".build", "gen");
        PackageArtifactCache cache = new(cacheDirectory);
        string dotnetVersion = activePackages.Any(package => package.Build?.CSharp is not null)
            ? await QueryDotnetVersionAsync(projectDirectory, options, cancellationToken)
            : string.Empty;
        string rustcVersion = activePackages.Any(package =>
            package.Build?.Rust is not null || package.Build?.RustEntry is not null)
            ? await QueryRustcVersionAsync(projectDirectory, options, cancellationToken)
            : string.Empty;
        using BuilderPluginHost? pluginHost = activePackages.Any(
            package => string.Equals(package.Build?.Tool, "task", StringComparison.Ordinal))
            ? await BuilderPluginHost.LoadAsync(
                workspace.Project.ManifestPath,
                null,
                new BuilderPluginHostOptions
                {
                    GeneratedDirectory = generatedRoot,
                    DotnetExecutable = options.DotnetExecutable,
                    CommandTimeout = options.CommandTimeout,
                },
                cancellationToken)
            : null;
        string pluginFingerprint = ComputePluginFingerprint(pluginHost);

        Dictionary<string, PackageBuildResult> results = new(StringComparer.Ordinal);
        Dictionary<string, PackageManifest> byName = effective;
        int totalPackages = activePackages.Count;
        int completedPackages = 0;
        int waveCount = packagePlan.Waves.Count;
        using SemaphoreSlim limiter = new(Math.Max(1, options.MaxParallelism));
        for (int waveIndex = 0; waveIndex < waveCount; waveIndex++)
        {
            IReadOnlyList<string> wave = packagePlan.Waves[waveIndex];
            cancellationToken.ThrowIfCancellationRequested();
            IReadOnlyDictionary<string, PackageBuildResult> prior =
                new Dictionary<string, PackageBuildResult>(results, StringComparer.Ordinal);
            List<Task<PackageBuildResult>> tasks = [];
            foreach (string packageName in wave)
            {
                PackageManifest package = byName[packageName];
                if (FindFailedDependency(package, prior) is { } failedDependency)
                {
                    PackageBuildResult skipped = new(
                        package,
                        PackageBuildStatus.Skipped,
                        [],
                        false,
                        string.Empty,
                        0,
                        [
                            new BuilderDiagnostic(
                                "package.dependency-failed",
                                DiagnosticSeverity.Error,
                                $"package '{package.Name}' skipped because dependency '{failedDependency}' did not succeed",
                                package.Name),
                        ],
                        "package.dependency-failed",
                        $"dependency '{failedDependency}' did not succeed");
                    results[package.Name] = skipped;
                    completedPackages++;
                    progress?.Invoke(new PackageBuildProgress(
                        package.Name,
                        waveIndex,
                        waveCount,
                        completedPackages,
                        totalPackages,
                        skipped.Status,
                        skipped.CacheHit));
                    continue;
                }
                tasks.Add(BuildWithLimiterAsync(
                    new BuildTaskInput(
                        workspace.Project,
                        package,
                        options,
                        cache,
                        generatedRoot,
                        dotnetVersion,
                        rustcVersion,
                        prior,
                        pluginHost,
                        pluginFingerprint),
                    limiter,
                    cancellationToken));
            }
            if (tasks.Count > 0)
            {
                PackageBuildResult[] completed = await Task.WhenAll(tasks);
                foreach (PackageBuildResult result in completed
                    .OrderBy(result => result.Manifest.Name, StringComparer.Ordinal))
                {
                    results[result.Manifest.Name] = result;
                    completedPackages++;
                    progress?.Invoke(new PackageBuildProgress(
                        result.Manifest.Name,
                        waveIndex,
                        waveCount,
                        completedPackages,
                        totalPackages,
                        result.Status,
                        result.CacheHit));
                }
            }
        }

        List<PackageBuildResult> orderedResults = packagePlan.OrderedNames
            .Where(results.ContainsKey)
            .Select(name => results[name])
            .ToList();
        List<BuilderDiagnostic> diagnostics = orderedResults
            .SelectMany(result => result.Diagnostics)
            .ToList();
        return new PackageBuildReport(packagePlan.Waves, orderedResults, diagnostics, options.Profile);
    }

    private static Dictionary<string, PackageManifest> BuildEffectivePackages(
        ProjectWorkspace workspace,
        PackageBuildOptions options)
    {
        string targetPlatform = ResolveTargetPlatform(options);
        string targetArchitecture = ResolveTargetArchitecture(options);
        List<PackageManifest> csharpModules = workspace.Packages
            .Where(package => IsCSharpGameModule(package))
            .OrderBy(package => package.Name, StringComparer.Ordinal)
            .ToList();
        List<PackageManifest> rustModules = workspace.Packages
            .Where(package => IsRustModule(package))
            .OrderBy(package => package.Name, StringComparer.Ordinal)
            .ToList();
        List<PackageManifest> modulePackages = [.. csharpModules, .. rustModules];
        modulePackages.Sort((left, right) => string.CompareOrdinal(left.Name, right.Name));
        HashSet<string> allCSharpModuleNames = new(csharpModules.Select(package => package.Name), StringComparer.Ordinal);
        HashSet<string> allRustModuleNames = new(rustModules.Select(package => package.Name), StringComparer.Ordinal);
        HashSet<string> allModulePackageNames = new(modulePackages.Select(package => package.Name), StringComparer.Ordinal);
        HashSet<string> allModuleIds = new(StringComparer.Ordinal);
        foreach (PackageManifest modulePackage in modulePackages)
        {
            string moduleId = modulePackage.Module?.Id
                ?? throw new BuilderException(
                    "module.missing-declaration",
                    $"module package '{modulePackage.Name}' has no [module] id");
            allModuleIds.Add(moduleId);
        }

        HashSet<string> enabledModuleIds;
        if (workspace.Project.EnabledModules is null)
        {
            enabledModuleIds = new(allModuleIds, StringComparer.Ordinal);
        }
        else
        {
            enabledModuleIds = new(workspace.Project.EnabledModules, StringComparer.Ordinal);
            foreach (string enabled in enabledModuleIds)
            {
                if (!allModuleIds.Contains(enabled))
                {
                    throw new BuilderException(
                        "module.unknown",
                        $"project enables unknown module '{enabled}'");
                }
            }
        }
        foreach (string moduleId in workspace.Project.ModuleFeatures.Keys)
        {
            if (!allModuleIds.Contains(moduleId))
            {
                throw new BuilderException(
                    "module.unknown",
                    $"project configures features for unknown module '{moduleId}'");
            }
        }

        HashSet<string> activeModuleNames = new(StringComparer.Ordinal);
        HashSet<string> activeModuleIds = new(StringComparer.Ordinal);
        HashSet<string> activeCSharpModuleNames = new(StringComparer.Ordinal);
        HashSet<string> activeRustModuleNames = new(StringComparer.Ordinal);
        HashSet<string> platformExcludedModuleNames = new(StringComparer.Ordinal);
        HashSet<string> architectureExcludedModuleNames = new(StringComparer.Ordinal);
        foreach (PackageManifest modulePackage in modulePackages)
        {
            string moduleId = modulePackage.Module!.Id;
            if (!enabledModuleIds.Contains(moduleId))
            {
                continue;
            }
            if (workspace.Project.ModuleFeatures.TryGetValue(moduleId, out IReadOnlyList<string>? projectFeatures)
                && projectFeatures.Count > 0
                && modulePackage.Build?.Rust is null)
            {
                throw new BuilderException(
                    "module.features-unsupported",
                    $"module '{moduleId}' in package '{modulePackage.Name}' does not support Rust features");
            }
            if (!SupportsPlatform(modulePackage.Module!, targetPlatform))
            {
                platformExcludedModuleNames.Add(modulePackage.Name);
                continue;
            }
            if (!SupportsArchitecture(modulePackage.Module!, targetArchitecture))
            {
                architectureExcludedModuleNames.Add(modulePackage.Name);
                continue;
            }
            if (!activeModuleIds.Add(moduleId))
            {
                throw new BuilderException(
                    "module.duplicate-id",
                    $"module id '{moduleId}' is declared by multiple enabled packages");
            }
            activeModuleNames.Add(modulePackage.Name);
            if (IsCSharpGameModule(modulePackage))
            {
                activeCSharpModuleNames.Add(modulePackage.Name);
            }
            else
            {
                activeRustModuleNames.Add(modulePackage.Name);
            }
        }
        Dictionary<string, PackageManifest> activeModulesById = new(StringComparer.Ordinal);
        foreach (PackageManifest modulePackage in modulePackages)
        {
            if (activeModuleNames.Contains(modulePackage.Name))
            {
                activeModulesById[modulePackage.Module!.Id] = modulePackage;
            }
        }
        ValidateActiveModuleDependencies(
            modulePackages,
            activeModulesById,
            platformExcludedModuleNames,
            architectureExcludedModuleNames,
            targetPlatform,
            targetArchitecture);

        Dictionary<string, PackageManifest> effective = new(StringComparer.Ordinal);
        foreach (PackageManifest workspacePackage in workspace.Packages)
        {
            PackageManifest package = workspacePackage;
            if (activeModuleNames.Contains(package.Name)
                && package.Module is { } moduleMetadata
                && workspace.Project.ModuleFeatures.TryGetValue(moduleMetadata.Id, out IReadOnlyList<string>? projectFeatures)
                && projectFeatures.Count > 0
                && package.Build?.Rust is { } rustSpec)
            {
                List<string> mergedFeatures = rustSpec.Features
                    .Concat(projectFeatures)
                    .Distinct(StringComparer.Ordinal)
                    .OrderBy(feature => feature, StringComparer.Ordinal)
                    .ToList();
                package = package with
                {
                    Build = package.Build with { Rust = rustSpec with { Features = mergedFeatures } },
                };
            }
            bool isModule = IsCSharpGameModule(package) || IsRustModule(package);
            if (isModule && !activeModuleNames.Contains(package.Name))
            {
                continue;
            }
            CSharpBuildRole? role = package.Build?.CSharp?.Role;
            bool isRustEntry = IsRustEntry(package);
            List<string> dependencies = [];
            HashSet<string> seen = new(StringComparer.Ordinal);
            foreach (string dependency in package.Dependencies)
            {
                if (allModulePackageNames.Contains(dependency) && !activeModuleNames.Contains(dependency))
                {
                    bool autoComposed = (role == CSharpBuildRole.GameAssembly && allCSharpModuleNames.Contains(dependency))
                        || (isRustEntry && allRustModuleNames.Contains(dependency));
                    if (autoComposed)
                    {
                        continue;
                    }
                    if (platformExcludedModuleNames.Contains(dependency))
                    {
                        throw new BuilderException(
                            "module.unsupported-platform-dependency",
                            $"package '{package.Name}' depends on module package '{dependency}' which does not support platform '{targetPlatform}'");
                    }
                    if (architectureExcludedModuleNames.Contains(dependency))
                    {
                        throw new BuilderException(
                            "module.unsupported-architecture-dependency",
                            $"package '{package.Name}' depends on module package '{dependency}' which does not support architecture '{targetArchitecture}'");
                    }
                    throw new BuilderException(
                        "module.disabled-dependency",
                        $"package '{package.Name}' depends on disabled module package '{dependency}'");
                }
                if (seen.Add(dependency))
                {
                    dependencies.Add(dependency);
                }
            }
            if (role == CSharpBuildRole.GameAssembly)
            {
                foreach (string activeModule in activeCSharpModuleNames.OrderBy(name => name, StringComparer.Ordinal))
                {
                    if (seen.Add(activeModule))
                    {
                        dependencies.Add(activeModule);
                    }
                }
            }
            if (isRustEntry)
            {
                foreach (string activeModule in activeRustModuleNames.OrderBy(name => name, StringComparer.Ordinal))
                {
                    if (seen.Add(activeModule))
                    {
                        dependencies.Add(activeModule);
                    }
                }
            }
            if (activeModuleNames.Contains(package.Name)
                && package.Module is { Dependencies: { } declaredModuleDependencies })
            {
                foreach (PackageModuleDependencySpec moduleDependency in declaredModuleDependencies)
                {
                    if (activeModulesById.TryGetValue(moduleDependency.Id, out PackageManifest? dependencyPackage)
                        && seen.Add(dependencyPackage.Name))
                    {
                        dependencies.Add(dependencyPackage.Name);
                    }
                }
            }
            effective[package.Name] = package with { Dependencies = dependencies };
        }
        return effective;
    }

    private static void ValidateActiveModuleDependencies(
        IReadOnlyList<PackageManifest> modulePackages,
        IReadOnlyDictionary<string, PackageManifest> activeModulesById,
        HashSet<string> platformExcludedModuleNames,
        HashSet<string> architectureExcludedModuleNames,
        string targetPlatform,
        string targetArchitecture)
    {
        HashSet<string> declaredModuleIds = new(StringComparer.Ordinal);
        HashSet<string> platformExcludedModuleIds = new(StringComparer.Ordinal);
        HashSet<string> architectureExcludedModuleIds = new(StringComparer.Ordinal);
        foreach (PackageManifest modulePackage in modulePackages)
        {
            string moduleId = modulePackage.Module!.Id;
            declaredModuleIds.Add(moduleId);
            if (platformExcludedModuleNames.Contains(modulePackage.Name))
            {
                platformExcludedModuleIds.Add(moduleId);
            }
            if (architectureExcludedModuleNames.Contains(modulePackage.Name))
            {
                architectureExcludedModuleIds.Add(moduleId);
            }
        }
        foreach ((string moduleId, PackageManifest modulePackage) in activeModulesById
            .OrderBy(pair => pair.Key, StringComparer.Ordinal))
        {
            if (modulePackage.Module?.Dependencies is not { } dependencies)
            {
                continue;
            }
            foreach (PackageModuleDependencySpec dependency in dependencies)
            {
                if (activeModulesById.TryGetValue(dependency.Id, out PackageManifest? target))
                {
                    string targetVersion = target.Module!.Version;
                    if (!ModuleVersionRequirement.TryParse(dependency.Version, out ModuleVersionRequirement requirement)
                        || !ModuleSemanticVersion.TryParse(targetVersion, out ModuleSemanticVersion parsedVersion)
                        || !requirement.Matches(parsedVersion))
                    {
                        throw new BuilderException(
                            "module.version-mismatch",
                            $"module '{moduleId}' requires module '{dependency.Id}' {dependency.Version}, found {targetVersion}");
                    }
                    continue;
                }
                if (!declaredModuleIds.Contains(dependency.Id))
                {
                    if (dependency.Optional)
                    {
                        continue;
                    }
                    throw new BuilderException(
                        "module.dependency-missing",
                        $"module '{moduleId}' in package '{modulePackage.Name}' requires missing module '{dependency.Id}'");
                }
                if (dependency.Optional)
                {
                    continue;
                }
                if (platformExcludedModuleIds.Contains(dependency.Id))
                {
                    throw new BuilderException(
                        "module.unsupported-platform-dependency",
                        $"module '{moduleId}' depends on module '{dependency.Id}' which does not support platform '{targetPlatform}'");
                }
                if (architectureExcludedModuleIds.Contains(dependency.Id))
                {
                    throw new BuilderException(
                        "module.unsupported-architecture-dependency",
                        $"module '{moduleId}' depends on module '{dependency.Id}' which does not support architecture '{targetArchitecture}'");
                }
                throw new BuilderException(
                    "module.disabled-dependency",
                    $"module '{moduleId}' depends on disabled module '{dependency.Id}'");
            }
        }

        Dictionary<string, int> indegree = activeModulesById.Keys
            .ToDictionary(id => id, _ => 0, StringComparer.Ordinal);
        Dictionary<string, List<string>> dependents = new(StringComparer.Ordinal);
        foreach ((string moduleId, PackageManifest modulePackage) in activeModulesById)
        {
            HashSet<string> seenEdges = new(StringComparer.Ordinal);
            if (modulePackage.Module?.Dependencies is not { } dependencies)
            {
                continue;
            }
            foreach (PackageModuleDependencySpec dependency in dependencies)
            {
                if (!activeModulesById.ContainsKey(dependency.Id)
                    || !seenEdges.Add(dependency.Id))
                {
                    continue;
                }
                indegree[moduleId]++;
                if (!dependents.TryGetValue(dependency.Id, out List<string>? list))
                {
                    list = [];
                    dependents[dependency.Id] = list;
                }
                list.Add(moduleId);
            }
        }
        SortedSet<string> ready = new(StringComparer.Ordinal);
        foreach ((string moduleId, int degree) in indegree)
        {
            if (degree == 0)
            {
                ready.Add(moduleId);
            }
        }
        int processed = 0;
        while (ready.Count > 0)
        {
            string moduleId = ready.Min!;
            ready.Remove(moduleId);
            processed++;
            if (!dependents.TryGetValue(moduleId, out List<string>? children))
            {
                continue;
            }
            foreach (string child in children)
            {
                indegree[child]--;
                if (indegree[child] == 0)
                {
                    ready.Add(child);
                }
            }
        }
        if (processed != activeModulesById.Count)
        {
            List<string> cycle = indegree
                .Where(pair => pair.Value > 0)
                .Select(pair => pair.Key)
                .OrderBy(id => id, StringComparer.Ordinal)
                .ToList();
            throw new BuilderException(
                "module.dependency-cycle",
                $"module dependency graph contains a cycle among: {string.Join(", ", cycle)}");
        }
    }

    private static bool SupportsPlatform(PackageModuleSpec module, string targetPlatform)
    {
        IReadOnlyList<string>? platforms = module.Platforms;
        return platforms is null
            || platforms.Count == 0
            || platforms.Contains(targetPlatform, StringComparer.OrdinalIgnoreCase);
    }

    private static bool SupportsArchitecture(PackageModuleSpec module, string targetArchitecture)
    {
        IReadOnlyList<string>? architectures = module.Architectures;
        return architectures is null
            || architectures.Count == 0
            || architectures.Contains(targetArchitecture, StringComparer.OrdinalIgnoreCase);
    }

    private static string ResolveTargetArchitecture(PackageBuildOptions options)
    {
        string raw = options.Architecture ?? string.Empty;
        if (string.IsNullOrWhiteSpace(raw))
        {
            raw = RuntimeInformation.ProcessArchitecture switch
            {
                Architecture.X64 => "x86_64",
                Architecture.X86 => "x86",
                Architecture.Arm64 => "aarch64",
                Architecture.Arm => "armv7",
                Architecture.Wasm => "wasm32",
                _ => string.Empty,
            };
        }
        return ManifestLoader.NormalizeArchitecture(raw) ?? raw.Trim().ToLowerInvariant();
    }

    private static string ResolveTargetPlatform(PackageBuildOptions options)
    {
        string raw = options.Platform ?? string.Empty;
        if (string.IsNullOrWhiteSpace(raw))
        {
            raw = OperatingSystem.IsWindows()
                ? "windows"
                : OperatingSystem.IsMacOS()
                    ? "macos"
                    : OperatingSystem.IsLinux()
                        ? "linux"
                        : string.Empty;
        }
        return raw.Trim().ToLowerInvariant() switch
        {
            "win" or "win32" or "windows" => "windows",
            "linux" => "linux",
            "mac" or "macos" or "osx" or "darwin" => "macos",
            "android" => "android",
            "ios" => "ios",
            _ => raw.Trim().ToLowerInvariant(),
        };
    }

    private static bool IsCSharpGameModule(PackageManifest package) =>
        package.Build?.CSharp?.Role == CSharpBuildRole.GameModule;

    private static bool IsRustModule(PackageManifest package) =>
        package.Build?.Rust is not null && package.Module is not null;

    private static bool IsRustEntry(PackageManifest package) =>
        string.Equals(package.Build?.Tool, "builder", StringComparison.Ordinal)
        && string.Equals(package.Build?.Task, "rust-entry", StringComparison.Ordinal);

    /// <summary>Statically validate workspace manifests, module selection, DAG, and cache rules.</summary>
    public static PackageCheckResult Check(string projectRoot, PackageBuildOptions? options = null)
    {
        options ??= new PackageBuildOptions();
        ProjectWorkspace workspace = ManifestLoader.LoadWorkspace(projectRoot);
        Dictionary<string, PackageManifest> effective = BuildEffectivePackages(workspace, options);
        List<PackageManifest> activePackages = effective.Values
            .OrderBy(package => package.Name, StringComparer.Ordinal)
            .ToList();
        PackageGraph graph = PackageGraph.Create(activePackages);
        PackagePlan packagePlan = graph.CreatePlan();
        List<BuilderDiagnostic> diagnostics = [];
        foreach (PackageManifest package in activePackages)
        {
            if (package.Build is null)
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "package.build-missing",
                    DiagnosticSeverity.Error,
                    $"package '{package.Name}' has no [build] declaration",
                    package.Name));
            }
            else if (package.Cache.Strategy != "content")
            {
                diagnostics.Add(new BuilderDiagnostic(
                    "package.cache-strategy-unsupported",
                    DiagnosticSeverity.Error,
                    $"package '{package.Name}': unsupported cache strategy '{package.Cache.Strategy}'",
                    package.Name));
            }
        }
        return new PackageCheckResult(
            workspace.Project,
            packagePlan.Waves,
            activePackages,
            diagnostics);
    }

    private static string? FindFailedDependency(
        PackageManifest package,
        IReadOnlyDictionary<string, PackageBuildResult> prior)
    {
        foreach (string dependency in package.Dependencies)
        {
            if (!prior.TryGetValue(dependency, out PackageBuildResult? result) || !result.Succeeded)
            {
                return dependency;
            }
        }
        return null;
    }

    private static async Task<PackageBuildResult> BuildWithLimiterAsync(
        BuildTaskInput input,
        SemaphoreSlim limiter,
        CancellationToken cancellationToken)
    {
        await limiter.WaitAsync(cancellationToken);
        try
        {
            return await BuildOneAsync(input, cancellationToken);
        }
        finally
        {
            limiter.Release();
        }
    }

    private static async Task<PackageBuildResult> BuildOneAsync(
        BuildTaskInput input,
        CancellationToken cancellationToken)
    {
        Stopwatch stopwatch = Stopwatch.StartNew();
        string cacheKey = string.Empty;
        try
        {
            if (input.Package.Build is null)
            {
                throw new BuilderException(
                    "package.build-missing",
                    $"package '{input.Package.Name}' has no [build] declaration");
            }
            if (input.Package.Cache.Strategy != "content")
            {
                throw new BuilderException(
                    "package.cache-strategy-unsupported",
                    $"package '{input.Package.Name}': unsupported cache strategy '{input.Package.Cache.Strategy}'");
            }
            string packageRoot = PackageArtifactUtilities.ResolvePackageRoot(
                input.Project.RootDirectory,
                input.Package.Path);
            cacheKey = ComputeCacheKey(input, packageRoot);
            bool useCache = input.Options.EnableCache && input.Package.Cache.Enabled;
            if (useCache &&
                input.Cache.TryGet(cacheKey, out IReadOnlyList<PackageArtifact> cached))
            {
                stopwatch.Stop();
                return new PackageBuildResult(
                    input.Package,
                    PackageBuildStatus.Succeeded,
                    cached,
                    true,
                    cacheKey,
                    stopwatch.ElapsedMilliseconds,
                    []);
            }

            PackageBuildContext context = new(
                input.Project,
                input.Package,
                input.Options,
                packageRoot,
                input.GeneratedRoot,
                cacheKey,
                input.DependencyResults,
                input.PluginHost);
            PackageBuildOutput output = await ExecuteProviderAsync(context, cancellationToken);
            IReadOnlyList<PackageArtifact> artifacts = output.Artifacts;
            List<BuilderDiagnostic> diagnostics = [.. output.Diagnostics];
            if (useCache)
            {
                try
                {
                    artifacts = input.Cache.Store(cacheKey, artifacts);
                }
                catch (Exception exception) when (exception is BuilderException or IOException or UnauthorizedAccessException)
                {
                    diagnostics.Add(new BuilderDiagnostic(
                        "package.cache-write-failed",
                        DiagnosticSeverity.Warning,
                        $"package '{input.Package.Name}': failed to write cache entry: {exception.Message}",
                        input.Package.Name));
                }
            }
            stopwatch.Stop();
            return new PackageBuildResult(
                input.Package,
                PackageBuildStatus.Succeeded,
                artifacts,
                false,
                cacheKey,
                stopwatch.ElapsedMilliseconds,
                diagnostics);
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (BuilderException exception)
        {
            stopwatch.Stop();
            return new PackageBuildResult(
                input.Package,
                PackageBuildStatus.Failed,
                [],
                false,
                cacheKey,
                stopwatch.ElapsedMilliseconds,
                [new BuilderDiagnostic(exception.Code, DiagnosticSeverity.Error, exception.Message, input.Package.Name)],
                exception.Code,
                exception.Message);
        }
        catch (Exception exception)
        {
            stopwatch.Stop();
            string message = $"{exception.GetType().Name}: {exception.Message}";
            return new PackageBuildResult(
                input.Package,
                PackageBuildStatus.Failed,
                [],
                false,
                cacheKey,
                stopwatch.ElapsedMilliseconds,
                [new BuilderDiagnostic("package.build-error", DiagnosticSeverity.Error, message, input.Package.Name)],
                "package.build-error",
                message);
        }
    }

    private static async Task<PackageBuildOutput> ExecuteProviderAsync(
        PackageBuildContext context,
        CancellationToken cancellationToken)
    {
        PackageBuildSpec build = context.Package.Build!;
        switch (build.Tool)
        {
            case "command":
                return await RunCommandToolAsync(context, build, cancellationToken);
            case "builder" when build.Task == "csharp":
                return await CSharpBuildLayer.BuildAsync(context, cancellationToken);
            case "builder" when build.Task == "rust":
                return await RustBuildLayer.BuildAsync(context, cancellationToken);
            case "builder" when build.Task == "rust-entry":
                return await RustBuildLayer.BuildEntryAsync(context, cancellationToken);
            case "task":
                return await RunPluginTaskAsync(context, build, cancellationToken);
            case "builder":
                throw new BuilderException(
                    "package.unsupported-task",
                    $"package '{context.Package.Name}': unknown Builder build task '{build.Task}'");
            default:
                throw new BuilderException(
                    "package.unsupported-tool",
                    $"package '{context.Package.Name}': unknown build tool '{build.Tool}'");
        }
    }

    private static async Task<PackageBuildOutput> RunPluginTaskAsync(
        PackageBuildContext context,
        PackageBuildSpec build,
        CancellationToken cancellationToken)
    {
        BuilderPluginHost host = context.PluginHost
            ?? throw new BuilderException(
                "package.task-host-missing",
                $"package '{context.Package.Name}': plugin task host is not available");
        string taskReference = build.Task
            ?? throw new BuilderException(
                "package.task-missing",
                $"package '{context.Package.Name}': build.task must be a task:// URI");
        ConfigMap config = BuildPluginTaskConfig(context, taskReference);
        TaskExecutionReport report = await host.Tasks
            .ExecuteAsync(taskReference, config, cancellationToken)
            .ConfigureAwait(false);
        if (!report.Succeeded)
        {
            List<BuilderDiagnostic> errors = report.Diagnostics
                .Where(diagnostic => diagnostic.Severity == DiagnosticSeverity.Error)
                .ToList();
            string detail = errors.Count == 0
                ? "task did not succeed"
                : string.Join(
                    "; ",
                    errors.Select(diagnostic => $"[{diagnostic.Code}] {diagnostic.Message}"));
            throw new BuilderException(
                "package.task-failed",
                $"package '{context.Package.Name}': task '{taskReference}' failed: {detail}");
        }
        IReadOnlyList<PackageArtifact>? structured = ReadStructuredTaskArtifacts(
            context,
            host,
            taskReference,
            report);
        if (structured is not null)
        {
            return new PackageBuildOutput(structured, report.Diagnostics);
        }
        if (context.Package.Artifacts is not { Include.Count: > 0 } artifactsSpec)
        {
            throw new BuilderException(
                "package.artifacts-missing",
                $"package '{context.Package.Name}': tool \"task\" requires [build.artifacts] include patterns");
        }
        IReadOnlyList<PackageArtifact> artifacts = PackageArtifactUtilities.CollectFiles(
            context.PackageRoot,
            artifactsSpec.Include,
            artifactsSpec.Exclude,
            defaultIgnoreDirectories: false);
        if (artifacts.Count == 0)
        {
            throw new BuilderException(
                "package.no-artifacts",
                $"package '{context.Package.Name}': no files matched [build.artifacts] include patterns");
        }
        return new PackageBuildOutput(artifacts, report.Diagnostics);
    }

    private static IReadOnlyList<PackageArtifact>? ReadStructuredTaskArtifacts(
        PackageBuildContext context,
        BuilderPluginHost host,
        string taskReference,
        TaskExecutionReport report)
    {
        string taskUri = host.Tasks.ResolveTaskUri(taskReference).ToString();
        TaskExecutionResult? taskResult = report.Results.FirstOrDefault(
            result => string.Equals(result.TaskUri.ToString(), taskUri, StringComparison.Ordinal));
        if (taskResult?.Outputs is null
            || !taskResult.Outputs.TryGetValue(TaskOutputKeys.Artifacts, out object? value)
            || value is null)
        {
            return null;
        }
        if (value is not IEnumerable<string> paths || value is string)
        {
            throw new BuilderException(
                "package.task-artifacts-invalid",
                $"package '{context.Package.Name}': blackboard key '{TaskOutputKeys.Artifacts}' must be a list of relative file paths");
        }
        string packageRoot = Path.GetFullPath(context.PackageRoot);
        string packagePrefix = packageRoot.EndsWith(Path.DirectorySeparatorChar)
            ? packageRoot
            : packageRoot + Path.DirectorySeparatorChar;
        SortedDictionary<string, PackageArtifact> artifacts = new(StringComparer.Ordinal);
        foreach (string? rawPath in paths)
        {
            if (string.IsNullOrWhiteSpace(rawPath))
            {
                throw new BuilderException(
                    "package.task-artifacts-invalid",
                    $"package '{context.Package.Name}': task artifact path must not be empty");
            }
            string combined = Path.IsPathRooted(rawPath)
                ? rawPath
                : Path.Combine(packageRoot, rawPath.Replace('/', Path.DirectorySeparatorChar));
            string fullPath = Path.GetFullPath(combined);
            if (!fullPath.StartsWith(packagePrefix, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "package.task-artifacts-invalid",
                    $"package '{context.Package.Name}': task artifact '{rawPath}' escapes the package root");
            }
            if (!File.Exists(fullPath))
            {
                throw new BuilderException(
                    "package.task-artifact-missing",
                    $"package '{context.Package.Name}': task artifact '{rawPath}' does not exist");
            }
            string relative = PackageArtifactUtilities.NormalizeRelativePath(
                Path.GetRelativePath(packageRoot, fullPath));
            artifacts[relative] = PackageArtifactUtilities.DescribeFile(packageRoot, fullPath, relative);
        }
        if (artifacts.Count == 0)
        {
            throw new BuilderException(
                "package.no-artifacts",
                $"package '{context.Package.Name}': task returned an empty artifact list");
        }
        return artifacts.Values.ToList();
    }

    private static ConfigMap BuildPluginTaskConfig(
        PackageBuildContext context,
        string taskReference)
    {
        ConfigMap config = new();
        config.Set("project.root", context.Project.RootDirectory);
        config.Set("package.root", context.PackageRoot);
        config.Set("package.name", context.Package.Name);
        config.Set("package.path", context.Package.Path);
        config.Set("generated.root", context.GeneratedRoot);
        config.Set("profile", context.Options.Profile ?? "dev");
        config.Set("task.uri", taskReference);
        AddOptionalConfig(config, "configuration", context.Options.Configuration);
        AddOptionalConfig(config, "target_framework", context.Options.TargetFramework);
        AddOptionalConfig(config, "runtime", context.Options.Runtime);
        AddOptionalConfig(config, "platform", context.Options.Platform);
        AddOptionalConfig(config, "architecture", context.Options.Architecture);
        return config;
    }

    private static void AddOptionalConfig(ConfigMap config, string key, string? value)
    {
        if (!string.IsNullOrEmpty(value))
        {
            config.Set(key, value);
        }
    }

    private static string ComputePluginFingerprint(BuilderPluginHost? host)
    {
        if (host is null || host.Plugins.Count == 0)
        {
            return string.Empty;
        }
        List<string> entries = [];
        foreach (LoadedBuilderPlugin plugin in host.Plugins
            .OrderBy(plugin => plugin.Metadata.Id, StringComparer.Ordinal)
            .ThenBy(plugin => plugin.Name, StringComparer.Ordinal))
        {
            string assemblyHash = File.Exists(plugin.AssemblyPath)
                ? PackageArtifactUtilities.Sha256File(plugin.AssemblyPath)
                : "missing";
            entries.Add($"{plugin.Metadata.Id}@{plugin.Metadata.Version}:{assemblyHash}");
            if (plugin.SourceProjectPath is null)
            {
                continue;
            }
            string? outputDirectory = Path.GetDirectoryName(plugin.AssemblyPath);
            if (outputDirectory is null || !Directory.Exists(outputDirectory))
            {
                continue;
            }
            string assemblyFull = Path.GetFullPath(plugin.AssemblyPath);
            foreach (string dependency in Directory
                .EnumerateFiles(outputDirectory, "*.dll", SearchOption.AllDirectories)
                .OrderBy(path => path, StringComparer.Ordinal))
            {
                if (string.Equals(Path.GetFullPath(dependency), assemblyFull, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                string relative = Path.GetRelativePath(outputDirectory, dependency).Replace('\\', '/');
                entries.Add(
                    $"dep:{plugin.Metadata.Id}:{relative}:{PackageArtifactUtilities.Sha256File(dependency)}");
            }
        }
        return PackageArtifactUtilities.Sha256Hex(
            Encoding.UTF8.GetBytes(string.Join("\n", entries)));
    }

    private static async Task<PackageBuildOutput> RunCommandToolAsync(
        PackageBuildContext context,
        PackageBuildSpec build,
        CancellationToken cancellationToken)
    {
        CommandBuildSpec command = build.Command
            ?? throw new BuilderException(
                "package.command-missing",
                $"package '{context.Package.Name}' uses tool \"command\" without [build] command settings");
        string workingDirectory = Path.GetFullPath(Path.Combine(
            context.PackageRoot,
            command.WorkingDirectory == "."
                ? string.Empty
                : command.WorkingDirectory.Replace('/', Path.DirectorySeparatorChar)));
        string prefix = context.PackageRoot.TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if (workingDirectory != context.PackageRoot && !workingDirectory.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
        {
            throw new BuilderException(
                "package.invalid-workdir",
                $"package '{context.Package.Name}': build.working_directory escapes the package root");
        }
        if (!Directory.Exists(workingDirectory))
        {
            throw new BuilderException(
                "package.invalid-workdir",
                $"package '{context.Package.Name}': working directory '{workingDirectory}' does not exist");
        }
        Dictionary<string, string> environment = new(StringComparer.Ordinal);
        foreach ((string key, string value) in command.Environment)
        {
            environment[key] = value;
        }
        environment["RESONATE_PROJECT_ROOT"] = context.Project.RootDirectory;
        environment["RESONATE_PACKAGE_ROOT"] = context.PackageRoot;
        environment["RESONATE_PACKAGE_NAME"] = context.Package.Name;
        environment["RESONATE_PROFILE"] = context.Options.Profile ?? "dev";
        AddOptionalEnvironment(environment, "RESONATE_CONFIGURATION", context.Options.Configuration);
        AddOptionalEnvironment(environment, "RESONATE_TARGET_FRAMEWORK", context.Options.TargetFramework);
        AddOptionalEnvironment(environment, "RESONATE_RUNTIME", context.Options.Runtime);
        AddOptionalEnvironment(environment, "RESONATE_PLATFORM", context.Options.Platform);
        AddOptionalEnvironment(environment, "RESONATE_ARCHITECTURE", context.Options.Architecture);

        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                command.Command,
                command.Args,
                workingDirectory,
                environment,
                Timeout: context.Options.CommandTimeout),
            cancellationToken);
        if (result.Cancelled)
        {
            throw new OperationCanceledException(
                $"package '{context.Package.Name}': command '{command.Command}' was cancelled");
        }
        if (result.TimedOut)
        {
            throw new BuilderException(
                "package.command-timeout",
                $"package '{context.Package.Name}': command '{command.Command}' timed out");
        }
        if (result.ExitCode != 0)
        {
            string combined = (result.StandardError + "\n" + result.StandardOutput).Trim();
            if (combined.Length > 4000)
            {
                combined = combined[^4000..];
            }
            throw new BuilderException(
                "package.command-failed",
                $"package '{context.Package.Name}': command '{command.Command}' failed with exit code {result.ExitCode}\n{combined}");
        }
        if (context.Package.Artifacts is not { Include.Count: > 0 } artifactsSpec)
        {
            throw new BuilderException(
                "package.artifacts-missing",
                $"package '{context.Package.Name}': tool \"command\" requires [build.artifacts] include patterns");
        }
        IReadOnlyList<PackageArtifact> artifacts = PackageArtifactUtilities.CollectFiles(
            context.PackageRoot,
            artifactsSpec.Include,
            artifactsSpec.Exclude,
            defaultIgnoreDirectories: false);
        if (artifacts.Count == 0)
        {
            throw new BuilderException(
                "package.no-artifacts",
                $"package '{context.Package.Name}': no files matched [build.artifacts] include patterns");
        }
        return new PackageBuildOutput(artifacts, []);
    }

    private static void AddOptionalEnvironment(
        Dictionary<string, string> environment,
        string key,
        string? value)
    {
        if (!string.IsNullOrEmpty(value))
        {
            environment[key] = value;
        }
    }

    private static string ComputeCacheKey(BuildTaskInput input, string packageRoot)
    {
        StringBuilder builder = new();
        builder.Append("resonate-package-cache-v1\n");
        builder.Append("package\t").Append(input.Package.Name).Append('\n');
        builder.Append("path\t").Append(input.Package.Path).Append('\n');
        PackageBuildSpec build = input.Package.Build!;
        builder.Append("tool\t").Append(build.Tool).Append('\n');
        builder.Append("task\t").Append(build.Task ?? string.Empty).Append('\n');
        if (!string.IsNullOrEmpty(input.PluginFingerprint))
        {
            builder.Append("plugins\t").Append(input.PluginFingerprint).Append('\n');
        }
        if (build.Command is { } command)
        {
            builder.Append("command\t").Append(command.Command).Append('\n');
            builder.Append("workdir\t").Append(command.WorkingDirectory).Append('\n');
            foreach (string arg in command.Args)
            {
                builder.Append("arg\t").Append(arg).Append('\n');
            }
            foreach ((string key, string value) in command.Environment.OrderBy(pair => pair.Key, StringComparer.Ordinal))
            {
                builder.Append("env\t").Append(key).Append('\t').Append(value).Append('\n');
            }
        }
        if (build.CSharp is { } csharp)
        {
            builder.Append("csharp-role\t").Append(csharp.Role).Append('\n');
            builder.Append("csharp-project\t").Append(csharp.Project).Append('\n');
            builder.Append("csharp-assembly\t").Append(csharp.AssemblyName ?? string.Empty).Append('\n');
            builder.Append("csharp-config\t").Append(csharp.Configuration ?? string.Empty).Append('\n');
            builder.Append("csharp-tfm\t").Append(csharp.TargetFramework ?? string.Empty).Append('\n');
            builder.Append("csharp-runtime\t").Append(csharp.Runtime ?? string.Empty).Append('\n');
            builder.Append("csharp-publish\t").Append(csharp.Publish).Append('\n');
            builder.Append("csharp-self-contained\t").Append(csharp.SelfContained).Append('\n');
            foreach ((string key, string value) in csharp.Properties.OrderBy(pair => pair.Key, StringComparer.Ordinal))
            {
                builder.Append("csharp-property\t").Append(key).Append('\t').Append(value).Append('\n');
            }
            builder.Append("dotnet\t").Append(input.DotnetVersion).Append('\n');
            foreach (string path in WorkspaceBuildInputFiles(input.Project.RootDirectory, packageRoot))
            {
                builder.Append("workspace-input\t")
                    .Append(Path.GetRelativePath(input.Project.RootDirectory, path).Replace('\\', '/'))
                    .Append('\t')
                    .Append(PackageArtifactUtilities.Sha256File(path))
                    .Append('\n');
            }
        }
        if (build.Rust is { } rust)
        {
            builder.Append("rust-manifest\t").Append(rust.Manifest).Append('\n');
            builder.Append("rust-package\t").Append(rust.PackageName ?? string.Empty).Append('\n');
            builder.Append("rust-profile\t").Append(rust.Profile).Append('\n');
            builder.Append("rust-target\t").Append(rust.Target ?? string.Empty).Append('\n');
            builder.Append("rust-no-default-features\t").Append(rust.NoDefaultFeatures).Append('\n');
            foreach (string feature in rust.Features.OrderBy(feature => feature, StringComparer.Ordinal))
            {
                builder.Append("rust-feature\t").Append(feature).Append('\n');
            }
            foreach ((string key, string value) in rust.Environment.OrderBy(pair => pair.Key, StringComparer.Ordinal))
            {
                builder.Append("rust-env\t").Append(key).Append('\t').Append(value).Append('\n');
            }
            builder.Append("rustc\t").Append(input.RustcVersion).Append('\n');
            string explicitManifest = Path.GetFullPath(Path.Combine(
                packageRoot,
                rust.Manifest.Replace('/', Path.DirectorySeparatorChar)));
            if (File.Exists(explicitManifest))
            {
                builder.Append("rust-manifest-hash\t")
                    .Append(PackageArtifactUtilities.Sha256File(explicitManifest))
                    .Append('\n');
            }
        }
        if (build.RustEntry is { } rustEntry)
        {
            builder.Append("rust-entry-crate-name\t").Append(rustEntry.CrateName).Append('\n');
            builder.Append("rust-entry-kind\t").Append(rustEntry.Kind).Append('\n');
            builder.Append("rust-entry-profile\t").Append(rustEntry.Profile).Append('\n');
            builder.Append("rust-entry-target\t").Append(rustEntry.Target ?? string.Empty).Append('\n');
            foreach ((string key, string value) in rustEntry.Environment.OrderBy(pair => pair.Key, StringComparer.Ordinal))
            {
                builder.Append("rust-entry-env\t").Append(key).Append('\t').Append(value).Append('\n');
            }
            builder.Append("rustc\t").Append(input.RustcVersion).Append('\n');
            foreach (string dependencyName in input.Package.Dependencies.OrderBy(name => name, StringComparer.Ordinal))
            {
                if (input.DependencyResults.TryGetValue(dependencyName, out PackageBuildResult? dependency)
                    && dependency.Manifest.Module is { } dependencyModule)
                {
                    builder.Append("rust-entry-module\t")
                        .Append(dependencyName)
                        .Append('\t')
                        .Append(dependencyModule.Id)
                        .Append('\t')
                        .Append(dependencyModule.Version)
                        .Append('\t')
                        .Append(dependencyModule.Registration ?? string.Empty)
                        .Append('\t')
                        .Append(string.Join(
                            ",",
                            (dependency.Manifest.Build?.Rust?.Features ?? [])
                                .OrderBy(feature => feature, StringComparer.Ordinal)))
                        .Append('\t')
                        .Append(dependency.Manifest.Build?.Rust?.NoDefaultFeatures == true ? "1" : "0")
                        .Append('\n');
                    AppendModuleContributions(
                        builder,
                        $"rust-entry-module:{dependencyName}",
                        dependencyModule.Contributions);
                    AppendModuleDependencies(
                        builder,
                        $"rust-entry-module:{dependencyName}",
                        dependencyModule.Dependencies);
                }
            }
        }
        if (input.Package.Module is { } module)
        {
            builder.Append("module\t").Append(module.Id).Append('\t').Append(module.Version).Append('\n');
            AppendModuleContributions(builder, "module", module.Contributions);
            AppendModuleDependencies(builder, "module", module.Dependencies);
        }
        builder.Append("profile\t").Append(input.Options.Profile ?? "dev").Append('\n');
        builder.Append("configuration\t").Append(input.Options.Configuration ?? string.Empty).Append('\n');
        builder.Append("tfm\t").Append(input.Options.TargetFramework ?? string.Empty).Append('\n');
        builder.Append("runtime\t").Append(input.Options.Runtime ?? string.Empty).Append('\n');
        builder.Append("platform\t").Append(input.Options.Platform ?? string.Empty).Append('\n');
        builder.Append("architecture\t").Append(input.Options.Architecture ?? string.Empty).Append('\n');
        builder.Append("inputs\t")
            .Append(PackageArtifactUtilities.ComputePackageInputHash(input.Project, input.Package, input.Options))
            .Append('\n');
        foreach (string dependencyName in input.Package.Dependencies.OrderBy(name => name, StringComparer.Ordinal))
        {
            if (!input.DependencyResults.TryGetValue(dependencyName, out PackageBuildResult? dependency))
            {
                builder.Append("dependency-missing\t").Append(dependencyName).Append('\n');
                continue;
            }
            foreach (PackageArtifact artifact in dependency.Artifacts.OrderBy(artifact => artifact.RelativePath, StringComparer.Ordinal))
            {
                builder.Append("dependency-artifact\t")
                    .Append(dependencyName)
                    .Append('\t')
                    .Append(artifact.RelativePath)
                    .Append('\t')
                    .Append(artifact.Size)
                    .Append('\t')
                    .Append(artifact.Sha256)
                    .Append('\n');
            }
        }
        return PackageArtifactUtilities.Sha256Hex(Encoding.UTF8.GetBytes(builder.ToString()));
    }

    private static void AppendModuleContributions(
        StringBuilder builder,
        string prefix,
        PackageModuleContributionsSpec? contributions)
    {
        if (contributions is null)
        {
            return;
        }
        Append("services", contributions.Services);
        Append("extension-points", contributions.ExtensionPoints);
        Append("extension-contributions", contributions.ExtensionContributions);
        Append("uri-schemes", contributions.UriSchemes);
        Append("cvars", contributions.Cvars);
        Append("console-commands", contributions.ConsoleCommands);
        Append("settings", contributions.Settings);
        Append("capabilities", contributions.Capabilities);

        void Append(string kind, IReadOnlyList<string> values)
        {
            foreach (string value in values.OrderBy(value => value, StringComparer.Ordinal))
            {
                builder.Append(prefix)
                    .Append('\t')
                    .Append(kind)
                    .Append('\t')
                    .Append(value)
                    .Append('\n');
            }
        }
    }

    private static void AppendModuleDependencies(
        StringBuilder builder,
        string prefix,
        IReadOnlyList<PackageModuleDependencySpec>? dependencies)
    {
        if (dependencies is null)
        {
            return;
        }
        foreach (PackageModuleDependencySpec dependency in dependencies
            .OrderBy(dependency => dependency.Id, StringComparer.Ordinal))
        {
            builder.Append(prefix)
                .Append("\tdependency\t")
                .Append(dependency.Id)
                .Append('\t')
                .Append(dependency.Version)
                .Append('\t')
                .Append(dependency.Optional ? "optional" : "required")
                .Append('\n');
        }
    }

    private static IEnumerable<string> WorkspaceBuildInputFiles(string projectRoot, string packageRoot)
    {
        HashSet<string> names = new(StringComparer.OrdinalIgnoreCase)
        {
            "Directory.Build.props",
            "Directory.Build.targets",
            "Directory.Packages.props",
            "global.json",
            "NuGet.config",
        };
        SortedSet<string> found = new(StringComparer.Ordinal);
        DirectoryInfo? current = new(packageRoot);
        DirectoryInfo root = new(projectRoot);
        while (current is not null)
        {
            foreach (string name in names)
            {
                string candidate = Path.Combine(current.FullName, name);
                if (File.Exists(candidate))
                {
                    found.Add(Path.GetFullPath(candidate));
                }
            }
            if (string.Equals(current.FullName.TrimEnd(Path.DirectorySeparatorChar), root.FullName.TrimEnd(Path.DirectorySeparatorChar), StringComparison.OrdinalIgnoreCase))
            {
                break;
            }
            current = current.Parent;
        }
        return found;
    }

    private static async Task<string> QueryRustcVersionAsync(
        string projectRoot,
        PackageBuildOptions options,
        CancellationToken cancellationToken)
    {
        try
        {
            ProcessResult result = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    string.IsNullOrWhiteSpace(options.RustcExecutable) ? "rustc" : options.RustcExecutable,
                    ["--version", "--verbose"],
                    projectRoot),
                cancellationToken);
            return result.Succeeded ? result.StandardOutput.Trim() : "unknown";
        }
        catch (BuilderException)
        {
            return "unknown";
        }
    }

    private static async Task<string> QueryDotnetVersionAsync(
        string projectRoot,
        PackageBuildOptions options,
        CancellationToken cancellationToken)
    {
        try
        {
            ProcessResult result = await ProcessRunner.RunAsync(
                new ProcessRequest(
                    string.IsNullOrWhiteSpace(options.DotnetExecutable) ? "dotnet" : options.DotnetExecutable,
                    ["--version"],
                    projectRoot,
                    new Dictionary<string, string>(StringComparer.Ordinal)
                    {
                        ["DOTNET_CLI_TELEMETRY_OPTOUT"] = "1",
                        ["DOTNET_NOLOGO"] = "1",
                    }),
                cancellationToken);
            return result.Succeeded ? result.StandardOutput.Trim() : "unknown";
        }
        catch (BuilderException)
        {
            return "unknown";
        }
    }

    private sealed record BuildTaskInput(
        ProjectManifest Project,
        PackageManifest Package,
        PackageBuildOptions Options,
        PackageArtifactCache Cache,
        string GeneratedRoot,
        string DotnetVersion,
        string RustcVersion,
        IReadOnlyDictionary<string, PackageBuildResult> DependencyResults,
        BuilderPluginHost? PluginHost,
        string PluginFingerprint);
}
