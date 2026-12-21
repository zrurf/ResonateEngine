using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using System.Xml.Linq;

namespace Resonate.Builder;

/// <summary>Builder C# build-layer task: dotnet library builds and base GameAssembly composition.</summary>
internal static class CSharpBuildLayer
{
    private const int MaxOutputTail = 4000;

    private static readonly JsonSerializerOptions ContributionJsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        WriteIndented = true,
    };

    private static readonly Regex DiagnosticLine = new(
        @"^(?<file>.+)\((?<line>\d+),(?<col>\d+)\):\s+(?<severity>warning|error)\s+(?<code>[A-Za-z]+\d+):\s+(?<message>.*)$",
        RegexOptions.Compiled | RegexOptions.CultureInvariant);

    public static async Task<PackageBuildOutput> BuildAsync(
        PackageBuildContext context,
        CancellationToken cancellationToken)
    {
        PackageBuildSpec build = context.Package.Build
            ?? throw new BuilderException(
                "package.build-missing",
                $"package '{context.Package.Name}' has no build declaration");
        CSharpBuildSpec spec = build.CSharp
            ?? throw new BuilderException(
                "csharp.config-missing",
                $"package '{context.Package.Name}' task 'csharp' requires [build.csharp]");
        return spec.Role switch
        {
            CSharpBuildRole.Contracts or CSharpBuildRole.Plugin =>
                await BuildStandaloneAsync(context, spec, cancellationToken),
            CSharpBuildRole.GameModule =>
                await BuildGameModuleAsync(context, spec, cancellationToken),
            CSharpBuildRole.GameAssembly =>
                await BuildGameAssemblyAsync(context, spec, cancellationToken),
            _ => throw new BuilderException(
                "csharp.unsupported-role",
                $"unsupported C# build role '{spec.Role}'"),
        };
    }

    private static async Task<PackageBuildOutput> BuildStandaloneAsync(
        PackageBuildContext context,
        CSharpBuildSpec spec,
        CancellationToken cancellationToken)
    {
        string projectPath = ResolveProjectPath(context, spec);
        string configuration = ResolveConfiguration(context, spec);
        string? targetFramework = ResolveOptionalTargetFramework(context, spec);
        string? runtime = ResolveRuntime(context, spec);
        if (spec.Publish && spec.SelfContained && runtime is null)
        {
            throw new BuilderException(
                "csharp.runtime-required",
                $"package '{context.Package.Name}': self-contained publish requires runtime");
        }

        List<string> args = [spec.Publish ? "publish" : "build", projectPath, "--nologo", "-c", configuration];
        if (targetFramework is not null)
        {
            args.Add("-f");
            args.Add(targetFramework);
        }
        if (runtime is not null)
        {
            args.Add("-r");
            args.Add(runtime);
        }
        if (spec.Publish)
        {
            args.Add("--self-contained");
            args.Add(spec.SelfContained ? "true" : "false");
        }
        args.Add("-p:BuildProjectReferences=false");
        AddManifestProperties(args, spec);
        if (spec.AssemblyName is not null)
        {
            args.Add($"-p:AssemblyName={spec.AssemblyName}");
        }

        ProcessResult result = await RunDotnetAsync(context, args, cancellationToken);
        RequireSuccess(context, result, "dotnet build/publish");
        List<BuilderDiagnostic> diagnostics = ParseDiagnostics(result.StandardOutput, result.StandardError, context.Package.Name);

        string outputDirectory = await QueryOutputDirectoryAsync(
            context,
            projectPath,
            configuration,
            targetFramework,
            runtime,
            spec,
            cancellationToken);
        IReadOnlyList<PackageArtifact> artifacts = CollectOutputArtifacts(context, outputDirectory);
        return new PackageBuildOutput(artifacts, diagnostics);
    }

    private static async Task<PackageBuildOutput> BuildGameModuleAsync(
        PackageBuildContext context,
        CSharpBuildSpec spec,
        CancellationToken cancellationToken)
    {
        PackageModuleSpec module = context.Package.Module
            ?? throw new BuilderException(
                "csharp.module-missing",
                $"game-module package '{context.Package.Name}' requires [module] id/version");
        string projectPath = ResolveProjectPath(context, spec);
        string configuration = ResolveConfiguration(context, spec);
        string? targetFramework = ResolveOptionalTargetFramework(context, spec);
        IReadOnlyList<string> compileItems = await QueryCompileItemsAsync(
            context,
            projectPath,
            configuration,
            targetFramework,
            spec,
            cancellationToken);
        List<ModuleSourceFile> sources = [];
        HashSet<string> seen = new(StringComparer.Ordinal);
        foreach (string item in compileItems)
        {
            string full = Path.GetFullPath(item);
            if (!full.EndsWith(".cs", StringComparison.OrdinalIgnoreCase) || !File.Exists(full))
            {
                continue;
            }
            string packagePrefix = context.PackageRoot.TrimEnd(Path.DirectorySeparatorChar)
                + Path.DirectorySeparatorChar;
            if (!full.StartsWith(packagePrefix, StringComparison.OrdinalIgnoreCase))
            {
                throw new BuilderException(
                    "csharp.source-outside-package",
                    $"package '{context.Package.Name}': compile item '{item}' is outside the package root");
            }
            string relative = PackageArtifactUtilities.NormalizeRelativePath(
                Path.GetRelativePath(context.Project.RootDirectory, full));
            if (relative.StartsWith("..", StringComparison.Ordinal) || Path.IsPathRooted(relative))
            {
                throw new BuilderException(
                    "csharp.source-outside-project",
                    $"package '{context.Package.Name}': compile item '{item}' is outside the project root");
            }
            if (seen.Add(relative))
            {
                sources.Add(new ModuleSourceFile(relative, PackageArtifactUtilities.Sha256File(full)));
            }
        }
        if (sources.Count == 0)
        {
            throw new BuilderException(
                "csharp.no-sources",
                $"game-module package '{context.Package.Name}' has no compile sources");
        }
        sources.Sort((left, right) => string.CompareOrdinal(left.Path, right.Path));

        string moduleDirectory = Path.Combine(
            context.GeneratedRoot,
            "csharp",
            "modules",
            SanitizePathSegment(context.Package.Name));
        Directory.CreateDirectory(moduleDirectory);
        string contributionPath = Path.Combine(moduleDirectory, "module-contribution.json");
        ModuleContribution contribution = new()
        {
            Schema = 1,
            ModuleId = module.Id,
            Version = module.Version,
            Package = context.Package.Name,
            Project = PackageArtifactUtilities.NormalizeRelativePath(
                Path.GetRelativePath(context.Project.RootDirectory, projectPath)),
            Sources = sources,
        };
        string temporary = $"{contributionPath}.{Guid.NewGuid():N}.tmp";
        await File.WriteAllTextAsync(
            temporary,
            JsonSerializer.Serialize(contribution, ContributionJsonOptions),
            cancellationToken);
        File.Move(temporary, contributionPath, overwrite: true);
        PackageArtifact artifact = PackageArtifactUtilities.DescribeFile(
            moduleDirectory,
            contributionPath,
            "module-contribution.json");
        return new PackageBuildOutput([artifact], []);
    }

    private static async Task<PackageBuildOutput> BuildGameAssemblyAsync(
        PackageBuildContext context,
        CSharpBuildSpec spec,
        CancellationToken cancellationToken)
    {
        List<ModuleContribution> contributions = [];
        Dictionary<string, (string Name, string Path)> referencesByName = new(StringComparer.Ordinal);
        HashSet<string> visited = new(StringComparer.Ordinal);
        Queue<string> pending = new();
        foreach (string dependency in context.Package.Dependencies)
        {
            pending.Enqueue(dependency);
        }
        while (pending.Count > 0)
        {
            string dependencyName = pending.Dequeue();
            if (!visited.Add(dependencyName))
            {
                continue;
            }
            if (!context.DependencyResults.TryGetValue(dependencyName, out PackageBuildResult? dependency) ||
                !dependency.Succeeded)
            {
                throw new BuilderException(
                    "csharp.dependency-unavailable",
                    $"package '{context.Package.Name}' dependency '{dependencyName}' is not built");
            }
            CSharpBuildSpec? dependencyCSharp = dependency.Manifest.Build?.CSharp;
            if (dependencyCSharp is not null && dependencyCSharp.Role == CSharpBuildRole.Contracts)
            {
                foreach (PackageArtifact artifact in dependency.Artifacts)
                {
                    if (artifact.RelativePath.EndsWith(".dll", StringComparison.OrdinalIgnoreCase))
                    {
                        string referenceName = Path.GetFileNameWithoutExtension(artifact.RelativePath);
                        if (!referencesByName.TryAdd(referenceName, (referenceName, artifact.FullPath)))
                        {
                            throw new BuilderException(
                                "csharp.duplicate-reference",
                                $"contracts assembly '{referenceName}' is provided by multiple packages");
                        }
                    }
                }
            }
            else if (dependencyCSharp is not null && dependencyCSharp.Role == CSharpBuildRole.GameModule)
            {
                PackageArtifact? contributionArtifact = dependency.Artifacts.FirstOrDefault(
                    artifact => artifact.RelativePath == "module-contribution.json");
                if (contributionArtifact is null)
                {
                    throw new BuilderException(
                        "csharp.module-contribution-missing",
                        $"game-module package '{dependencyName}' did not provide module-contribution.json");
                }
                ModuleContribution? contribution;
                try
                {
                    contribution = JsonSerializer.Deserialize<ModuleContribution>(
                        await File.ReadAllTextAsync(contributionArtifact.FullPath, cancellationToken),
                        ContributionJsonOptions);
                }
                catch (Exception exception) when (exception is not OperationCanceledException)
                {
                    throw new BuilderException(
                        "csharp.module-contribution-invalid",
                        $"game-module package '{dependencyName}' has an unreadable module contribution: {exception.Message}",
                        exception);
                }
                if (contribution is null)
                {
                    throw new BuilderException(
                        "csharp.module-contribution-invalid",
                        $"game-module package '{dependencyName}' has an empty module contribution");
                }
                if (dependency.Manifest.Module is { } declared)
                {
                    if (contribution.Schema != 1 ||
                        contribution.ModuleId != declared.Id ||
                        contribution.Version != declared.Version ||
                        contribution.Package != dependencyName ||
                        string.IsNullOrWhiteSpace(contribution.Project) ||
                        contribution.Sources.Count == 0)
                    {
                        throw new BuilderException(
                            "csharp.module-contribution-invalid",
                            $"game-module package '{dependencyName}' contribution does not match its manifest");
                    }
                }
                contributions.Add(contribution);
            }
            foreach (string transitive in dependency.Manifest.Dependencies)
            {
                pending.Enqueue(transitive);
            }
        }
        List<(string Name, string Path)> references = referencesByName.Values
            .OrderBy(reference => reference.Name, StringComparer.Ordinal)
            .ToList();
        if (contributions.Count == 0)
        {
            throw new BuilderException(
                "csharp.no-modules",
                $"game-assembly package '{context.Package.Name}' has no enabled game-module dependencies");
        }
        contributions.Sort((left, right) => string.CompareOrdinal(left.ModuleId, right.ModuleId));
        for (int index = 1; index < contributions.Count; index++)
        {
            if (contributions[index - 1].ModuleId == contributions[index].ModuleId)
            {
                throw new BuilderException(
                    "csharp.duplicate-module",
                    $"module id '{contributions[index].ModuleId}' is provided by multiple packages");
            }
        }
        string assemblyName = spec.AssemblyName ?? context.Package.Name;
        string targetFramework = ResolveTargetFramework(context, spec, "net11.0");
        string configuration = ResolveConfiguration(context, spec);
        string? runtime = ResolveRuntime(context, spec);
        if (spec.Publish && spec.SelfContained && runtime is null)
        {
            throw new BuilderException(
                "csharp.runtime-required",
                $"package '{context.Package.Name}': self-contained publish requires runtime");
        }
        string assemblyDirectory = Path.Combine(
            context.GeneratedRoot,
            "csharp",
            "game-assembly",
            SanitizePathSegment(context.Package.Name));
        Directory.CreateDirectory(assemblyDirectory);
        string projectPath = Path.Combine(assemblyDirectory, "GameAssembly.csproj");
        string registrationPath = Path.Combine(assemblyDirectory, "GameAssemblyRegistration.g.cs");

        await File.WriteAllTextAsync(
            registrationPath,
            GenerateRegistrationSource(contributions),
            new UTF8Encoding(false),
            cancellationToken);
        XDocument project = BuildGeneratedProject(
            context,
            spec,
            assemblyDirectory,
            assemblyName,
            targetFramework,
            contributions,
            references,
            registrationPath);
        await File.WriteAllTextAsync(
            projectPath,
            project.ToString(),
            new UTF8Encoding(false),
            cancellationToken);

        List<string> args = [spec.Publish ? "publish" : "build", projectPath, "--nologo", "-c", configuration, "-f", targetFramework];
        if (runtime is not null)
        {
            args.Add("-r");
            args.Add(runtime);
        }
        if (spec.Publish)
        {
            args.Add("--self-contained");
            args.Add(spec.SelfContained ? "true" : "false");
        }
        AddManifestProperties(args, spec);
        ProcessResult result = await RunDotnetAsync(context, args, cancellationToken);
        RequireSuccess(context, result, "dotnet GameAssembly build/publish");
        List<BuilderDiagnostic> diagnostics = ParseDiagnostics(result.StandardOutput, result.StandardError, context.Package.Name);
        string outputDirectory = await QueryOutputDirectoryAsync(
            context,
            projectPath,
            configuration,
            targetFramework,
            runtime,
            spec,
            cancellationToken);
        IReadOnlyList<PackageArtifact> artifacts = CollectOutputArtifacts(context, outputDirectory);
        PackageArtifact? assemblyArtifact = artifacts.FirstOrDefault(artifact =>
            string.Equals(Path.GetFileName(artifact.RelativePath), assemblyName + ".dll", StringComparison.OrdinalIgnoreCase));
        if (assemblyArtifact is null)
        {
            throw new BuilderException(
                "csharp.assembly-artifact-missing",
                $"package '{context.Package.Name}': built GameAssembly artifact '{assemblyName}.dll' was not found in '{outputDirectory}'");
        }
        ModuleManifestDocument manifest = new(
            1,
            new ModuleManifestEntry("csharp-game-assembly", context.Package.Name, assemblyName, assemblyArtifact.RelativePath),
            contributions
                .OrderBy(contribution => contribution.ModuleId, StringComparer.Ordinal)
                .Select(contribution => BuildModuleManifestRecord(context, contribution))
                .ToList());
        string manifestPath = Path.Combine(outputDirectory, "module-manifest.json");
        await File.WriteAllTextAsync(
            manifestPath,
            JsonSerializer.Serialize(manifest, ModuleManifestJson.Options) + "\n",
            new UTF8Encoding(false),
            cancellationToken);
        PackageArtifact manifestArtifact = PackageArtifactUtilities.DescribeFile(
            outputDirectory,
            manifestPath,
            "module-manifest.json");
        List<PackageArtifact> allArtifacts = [.. artifacts, manifestArtifact];
        allArtifacts.Sort((left, right) => string.CompareOrdinal(left.RelativePath, right.RelativePath));
        return new PackageBuildOutput(allArtifacts, diagnostics);
    }

    private static ModuleManifestRecord BuildModuleManifestRecord(
        PackageBuildContext context,
        ModuleContribution contribution)
    {
        PackageModuleSpec? declared = context.DependencyResults.TryGetValue(
            contribution.Package,
            out PackageBuildResult? dependency)
            ? dependency.Manifest.Module
            : null;
        return new ModuleManifestRecord(
            contribution.ModuleId,
            contribution.Version,
            contribution.Package,
            "csharp",
            null,
            null,
            null,
            contribution.Project,
            ModuleManifestContributions.FromSpec(declared?.Contributions),
            ModuleManifestDependency.FromSpec(declared?.Dependencies),
            [],
            false);
    }

    private static XDocument BuildGeneratedProject(
        PackageBuildContext context,
        CSharpBuildSpec spec,
        string assemblyDirectory,
        string assemblyName,
        string targetFramework,
        IReadOnlyList<ModuleContribution> contributions,
        IReadOnlyList<(string Name, string Path)> references,
        string registrationPath)
    {
        List<XElement> properties =
        [
            new XElement("TargetFramework", targetFramework),
            new XElement("AssemblyName", assemblyName),
            new XElement("EnableDefaultCompileItems", "false"),
            new XElement("AllowUnsafeBlocks", "true"),
            new XElement("ImplicitUsings", "enable"),
            new XElement("Nullable", "enable"),
            new XElement("Deterministic", "true"),
            new XElement("TreatWarningsAsErrors", "true"),
        ];
        if (!spec.Properties.ContainsKey("PathMap"))
        {
            string projectRoot = Path.GetFullPath(context.Project.RootDirectory)
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            properties.Add(new XElement("PathMap", $"{projectRoot}=/_/"));
        }
        foreach ((string key, string value) in spec.Properties.OrderBy(pair => pair.Key, StringComparer.Ordinal))
        {
            properties.Add(new XElement(key, value));
        }
        XElement compileGroup = new("ItemGroup");
        SortedSet<string> sourcePaths = new(StringComparer.Ordinal);
        foreach (ModuleContribution contribution in contributions)
        {
            foreach (ModuleSourceFile source in contribution.Sources)
            {
                string full = Path.GetFullPath(Path.Combine(
                    context.Project.RootDirectory,
                    source.Path.Replace('/', Path.DirectorySeparatorChar)));
                if (!File.Exists(full))
                {
                    throw new BuilderException(
                        "csharp.source-missing",
                        $"game-module '{contribution.ModuleId}' source '{source.Path}' does not exist");
                }
                if (PackageArtifactUtilities.Sha256File(full) != source.Sha256)
                {
                    throw new BuilderException(
                        "csharp.source-changed",
                        $"game-module '{contribution.ModuleId}' source '{source.Path}' changed after contribution was generated");
                }
                sourcePaths.Add(full);
            }
        }
        foreach (string sourcePath in sourcePaths)
        {
            compileGroup.Add(new XElement(
                "Compile",
                new XAttribute("Include", RelativeProjectPath(assemblyDirectory, sourcePath))));
        }
        compileGroup.Add(new XElement(
            "Compile",
            new XAttribute("Include", RelativeProjectPath(assemblyDirectory, registrationPath))));
        XElement? referenceGroup = null;
        if (references.Count > 0)
        {
            referenceGroup = new XElement("ItemGroup");
            foreach ((string name, string path) in references)
            {
                referenceGroup.Add(new XElement(
                    "Reference",
                    new XAttribute("Include", name),
                    new XElement("HintPath", RelativeProjectPath(assemblyDirectory, path)),
                    new XElement("Private", "false")));
            }
        }
        XElement project = new(
            "Project",
            new XAttribute("Sdk", "Microsoft.NET.Sdk"),
            new XElement("PropertyGroup", properties),
            compileGroup);
        if (referenceGroup is not null)
        {
            project.Add(referenceGroup);
        }
        return new XDocument(project);
    }

    private static string RelativeProjectPath(string baseDirectory, string path) =>
        Path.GetRelativePath(baseDirectory, path).Replace('\\', '/');

    private static string GenerateRegistrationSource(IReadOnlyList<ModuleContribution> contributions)
    {
        StringBuilder builder = new();
        builder.AppendLine("// <auto-generated/>");
        builder.AppendLine("namespace Resonate.Generated");
        builder.AppendLine("{");
        builder.AppendLine("    public static class GameAssemblyModules");
        builder.AppendLine("    {");
        builder.Append("        public static readonly string[] ModuleIds = new string[] { ");
        builder.Append(string.Join(", ", contributions.Select(contribution => Quote(contribution.ModuleId))));
        builder.AppendLine(" };");
        builder.Append("        public static readonly string[] ModuleVersions = new string[] { ");
        builder.Append(string.Join(", ", contributions.Select(contribution => Quote(contribution.Version))));
        builder.AppendLine(" };");
        builder.AppendLine("    }");
        builder.AppendLine("}");
        return builder.ToString();
    }

    private static string Quote(string value) => JsonSerializer.Serialize(value);

    private static string ResolveProjectPath(PackageBuildContext context, CSharpBuildSpec spec)
    {
        string full = Path.GetFullPath(Path.Combine(
            context.PackageRoot,
            spec.Project.Replace('/', Path.DirectorySeparatorChar)));
        string prefix = context.PackageRoot.TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if (!full.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
        {
            throw new BuilderException(
                "csharp.project-outside-package",
                $"package '{context.Package.Name}': project '{spec.Project}' escapes the package root");
        }
        if (!File.Exists(full))
        {
            throw new BuilderException(
                "csharp.project-missing",
                $"package '{context.Package.Name}': project file '{spec.Project}' does not exist");
        }
        return full;
    }

    private static string ResolveConfiguration(PackageBuildContext context, CSharpBuildSpec spec) =>
        context.Options.Configuration ?? spec.Configuration ?? "Release";

    private static string? ResolveOptionalTargetFramework(PackageBuildContext context, CSharpBuildSpec spec) =>
        context.Options.TargetFramework ?? spec.TargetFramework;

    private static string ResolveTargetFramework(
        PackageBuildContext context,
        CSharpBuildSpec spec,
        string fallback) =>
        ResolveOptionalTargetFramework(context, spec) ?? fallback;

    private static string? ResolveRuntime(PackageBuildContext context, CSharpBuildSpec spec) =>
        context.Options.Runtime ?? spec.Runtime;

    private static void AddManifestProperties(List<string> args, CSharpBuildSpec spec)
    {
        foreach ((string key, string value) in spec.Properties.OrderBy(pair => pair.Key, StringComparer.Ordinal))
        {
            args.Add($"-p:{key}={value}");
        }
    }

    private static Task<ProcessResult> RunDotnetAsync(
        PackageBuildContext context,
        IReadOnlyList<string> args,
        CancellationToken cancellationToken)
    {
        Dictionary<string, string> environment = new(StringComparer.Ordinal)
        {
            ["DOTNET_CLI_TELEMETRY_OPTOUT"] = "1",
            ["DOTNET_NOLOGO"] = "1",
            ["DOTNET_SKIP_FIRST_TIME_EXPERIENCE"] = "1",
            ["MSBUILDDISABLENODEREUSE"] = "1",
        };
        string executable = string.IsNullOrWhiteSpace(context.Options.DotnetExecutable)
            ? "dotnet"
            : context.Options.DotnetExecutable;
        return ProcessRunner.RunAsync(
            new ProcessRequest(
                executable,
                args,
                context.PackageRoot,
                environment,
                Timeout: context.Options.CommandTimeout),
            cancellationToken);
    }

    private static void RequireSuccess(PackageBuildContext context, ProcessResult result, string operation)
    {
        if (result.Cancelled)
        {
            throw new OperationCanceledException(
                $"package '{context.Package.Name}': {operation} was cancelled");
        }
        if (result.TimedOut)
        {
            throw new BuilderException(
                "csharp.timeout",
                $"package '{context.Package.Name}': {operation} timed out");
        }
        if (result.ExitCode != 0)
        {
            string combined = (result.StandardError + "\n" + result.StandardOutput).Trim();
            throw new BuilderException(
                "csharp.build-failed",
                $"package '{context.Package.Name}': {operation} failed with exit code {result.ExitCode}\n{Tail(combined)}");
        }
    }

    private static async Task<Dictionary<string, string?>> QueryPropertiesAsync(
        PackageBuildContext context,
        string projectPath,
        string configuration,
        string? targetFramework,
        string? runtime,
        CSharpBuildSpec spec,
        IReadOnlyList<string> propertyNames,
        CancellationToken cancellationToken)
    {
        List<string> args = ["msbuild", projectPath, "-nologo", $"-p:Configuration={configuration}"];
        if (targetFramework is not null)
        {
            args.Add($"-p:TargetFramework={targetFramework}");
        }
        if (runtime is not null)
        {
            args.Add($"-p:RuntimeIdentifier={runtime}");
        }
        AddManifestProperties(args, spec);
        foreach (string property in propertyNames)
        {
            args.Add($"-getProperty:{property}");
        }
        ProcessResult result = await RunDotnetAsync(context, args, cancellationToken);
        if (!result.Succeeded)
        {
            throw new BuilderException(
                "csharp.msbuild-query-failed",
                $"package '{context.Package.Name}': msbuild property query failed\n{Tail((result.StandardError + "\n" + result.StandardOutput).Trim())}");
        }
        try
        {
            using JsonDocument document = JsonDocument.Parse(result.StandardOutput);
            Dictionary<string, string?> values = new(StringComparer.Ordinal);
            if (document.RootElement.TryGetProperty("Properties", out JsonElement properties) &&
                properties.ValueKind == JsonValueKind.Object)
            {
                foreach (JsonProperty property in properties.EnumerateObject())
                {
                    values[property.Name] = property.Value.ValueKind == JsonValueKind.String
                        ? property.Value.GetString()
                        : property.Value.ToString();
                }
            }
            return values;
        }
        catch (JsonException exception)
        {
            throw new BuilderException(
                "csharp.msbuild-query-invalid",
                $"package '{context.Package.Name}': msbuild property query returned invalid JSON: {exception.Message}",
                exception);
        }
    }

    private static async Task<IReadOnlyList<string>> QueryCompileItemsAsync(
        PackageBuildContext context,
        string projectPath,
        string configuration,
        string? targetFramework,
        CSharpBuildSpec spec,
        CancellationToken cancellationToken)
    {
        List<string> args = ["msbuild", projectPath, "-nologo", $"-p:Configuration={configuration}"];
        if (targetFramework is not null)
        {
            args.Add($"-p:TargetFramework={targetFramework}");
        }
        AddManifestProperties(args, spec);
        args.Add("-getItem:Compile");
        ProcessResult result = await RunDotnetAsync(context, args, cancellationToken);
        if (!result.Succeeded)
        {
            throw new BuilderException(
                "csharp.msbuild-query-failed",
                $"package '{context.Package.Name}': msbuild compile item query failed\n{Tail((result.StandardError + "\n" + result.StandardOutput).Trim())}");
        }
        try
        {
            using JsonDocument document = JsonDocument.Parse(result.StandardOutput);
            if (!document.RootElement.TryGetProperty("Items", out JsonElement items) ||
                !items.TryGetProperty("Compile", out JsonElement compile) ||
                compile.ValueKind != JsonValueKind.Array)
            {
                return [];
            }
            List<string> paths = [];
            foreach (JsonElement item in compile.EnumerateArray())
            {
                if (item.TryGetProperty("FullPath", out JsonElement fullPath) &&
                    fullPath.ValueKind == JsonValueKind.String &&
                    fullPath.GetString() is { Length: > 0 } path)
                {
                    paths.Add(path);
                }
            }
            return paths;
        }
        catch (JsonException exception)
        {
            throw new BuilderException(
                "csharp.msbuild-query-invalid",
                $"package '{context.Package.Name}': msbuild compile item query returned invalid JSON: {exception.Message}",
                exception);
        }
    }

    private static async Task<string> QueryOutputDirectoryAsync(
        PackageBuildContext context,
        string projectPath,
        string configuration,
        string? targetFramework,
        string? runtime,
        CSharpBuildSpec spec,
        CancellationToken cancellationToken)
    {
        Dictionary<string, string?> properties = await QueryPropertiesAsync(
            context,
            projectPath,
            configuration,
            targetFramework,
            runtime,
            spec,
            ["TargetDir", "PublishDir"],
            cancellationToken);
        string? targetDir = properties.GetValueOrDefault("TargetDir");
        string? publishDir = properties.GetValueOrDefault("PublishDir");
        string? selected = null;
        if (spec.Publish && !string.IsNullOrWhiteSpace(publishDir) && Directory.Exists(publishDir))
        {
            selected = publishDir;
        }
        else if (!string.IsNullOrWhiteSpace(targetDir) && Directory.Exists(targetDir))
        {
            selected = targetDir;
        }
        if (selected is null)
        {
            throw new BuilderException(
                "csharp.output-missing",
                $"package '{context.Package.Name}': dotnet output directory was not found");
        }
        return Path.GetFullPath(selected);
    }

    private static IReadOnlyList<PackageArtifact> CollectOutputArtifacts(
        PackageBuildContext context,
        string outputDirectory)
    {
        IReadOnlyList<string> include = ["**"];
        IReadOnlyList<string> exclude = [];
        if (context.Package.Artifacts is { Include.Count: > 0 } spec)
        {
            include = spec.Include;
            exclude = spec.Exclude;
        }
        IReadOnlyList<PackageArtifact> artifacts = PackageArtifactUtilities.CollectFiles(
            outputDirectory,
            include,
            exclude,
            defaultIgnoreDirectories: false);
        if (artifacts.Count == 0)
        {
            throw new BuilderException(
                "csharp.no-artifacts",
                $"package '{context.Package.Name}' produced no artifacts in '{outputDirectory}'");
        }
        return artifacts;
    }

    private static List<BuilderDiagnostic> ParseDiagnostics(
        string standardOutput,
        string standardError,
        string packageName)
    {
        List<BuilderDiagnostic> diagnostics = [];
        foreach (string line in (standardOutput + "\n" + standardError).Split('\n'))
        {
            Match match = DiagnosticLine.Match(line.Trim());
            if (!match.Success)
            {
                continue;
            }
            DiagnosticSeverity severity = match.Groups["severity"].Value == "error"
                ? DiagnosticSeverity.Error
                : DiagnosticSeverity.Warning;
            string code = match.Groups["code"].Value;
            string message =
                $"{match.Groups["file"].Value}({match.Groups["line"].Value},{match.Groups["col"].Value}): {match.Groups["message"].Value}";
            diagnostics.Add(new BuilderDiagnostic(code, severity, message, packageName));
        }
        return diagnostics
            .Distinct()
            .OrderBy(diagnostic => diagnostic.Code, StringComparer.Ordinal)
            .ThenBy(diagnostic => diagnostic.Message, StringComparer.Ordinal)
            .ToList();
    }

    private static string Tail(string text)
    {
        if (text.Length <= MaxOutputTail)
        {
            return text;
        }
        return text[^MaxOutputTail..];
    }

    internal static string SanitizePathSegment(string value)
    {
        StringBuilder builder = new(value.Length);
        foreach (char ch in value)
        {
            builder.Append(char.IsAsciiLetterOrDigit(ch) || ch is '-' or '_' or '.' ? ch : '_');
        }
        string result = builder.ToString().Trim('.');
        return result.Length == 0 ? "_" : result;
    }

    private sealed class ModuleContribution
    {
        public int Schema { get; set; }
        public string ModuleId { get; set; } = string.Empty;
        public string Version { get; set; } = string.Empty;
        public string Package { get; set; } = string.Empty;
        public string Project { get; set; } = string.Empty;
        public List<ModuleSourceFile> Sources { get; set; } = [];
    }

    private sealed class ModuleSourceFile
    {
        public ModuleSourceFile()
        {
        }

        public ModuleSourceFile(string path, string sha256)
        {
            Path = path;
            Sha256 = sha256;
        }

        public string Path { get; set; } = string.Empty;
        public string Sha256 { get; set; } = string.Empty;
    }
}
