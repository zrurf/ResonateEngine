using System.Text;
using System.Text.Json;
using Tomlyn;
using Tomlyn.Model;

namespace Resonate.Builder;

/// <summary>Builder Rust build-layer task: compiles Cargo packages into rlibs and generated entry crates.</summary>
internal static class RustBuildLayer
{
    private const int MaxOutputTail = 4000;

    public static async Task<PackageBuildOutput> BuildAsync(
        PackageBuildContext context,
        CancellationToken cancellationToken)
    {
        PackageBuildSpec build = context.Package.Build
            ?? throw new BuilderException(
                "package.build-missing",
                $"package '{context.Package.Name}' has no [build] declaration");
        RustBuildSpec spec = build.Rust
            ?? throw new BuilderException(
                "rust.config-missing",
                $"package '{context.Package.Name}' task 'rust' requires [build.rust]");
        string manifestPath = ResolveManifestPath(context, spec);
        if (!File.Exists(manifestPath))
        {
            throw new BuilderException(
                "rust.manifest-missing",
                $"package '{context.Package.Name}': Cargo manifest '{manifestPath}' does not exist");
        }
        string packageName = spec.PackageName
            ?? ReadCargoPackageName(manifestPath)
            ?? throw new BuilderException(
                "rust.package-required",
                $"package '{context.Package.Name}': Cargo.toml has no [package] name; set [build.rust].package");
        string cargo = string.IsNullOrWhiteSpace(context.Options.CargoExecutable)
            ? "cargo"
            : context.Options.CargoExecutable;
        string targetDirectory = Path.Combine(context.PackageRoot, ".build", "rust-target");
        List<string> args =
        [
            "build",
            "--manifest-path",
            manifestPath,
            "--message-format=json",
            "--target-dir",
            targetDirectory,
            "--package",
            packageName,
        ];
        AddProfileAndTarget(args, spec.Profile, spec.Target);
        if (spec.NoDefaultFeatures)
        {
            args.Add("--no-default-features");
        }
        if (spec.Features.Count > 0)
        {
            args.Add("--features");
            args.Add(string.Join(",", spec.Features));
        }
        Dictionary<string, string> environment = new(StringComparer.Ordinal)
        {
            ["CARGO_TERM_COLOR"] = "never",
        };
        foreach ((string key, string value) in spec.Environment)
        {
            environment[key] = value;
        }
        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                cargo,
                args,
                context.PackageRoot,
                environment,
                Timeout: context.Options.CommandTimeout),
            cancellationToken);
        (List<string> rlibs, IReadOnlyList<BuilderDiagnostic> diagnostics, IReadOnlyList<string> rendered) =
            ParseCargoOutput(result.StandardOutput, packageName, context.Package.Name);
        RequireCargoSuccess(context, result, rendered);
        if (rlibs.Count == 0)
        {
            throw new BuilderException(
                "rust.no-artifacts",
                $"package '{context.Package.Name}': cargo build produced no rlib for package '{packageName}'");
        }
        string outputDirectory = Path.Combine(
            context.PackageRoot,
            ".build",
            "gen",
            "rust",
            SanitizeDirectoryName(packageName));
        Directory.CreateDirectory(outputDirectory);
        SortedDictionary<string, PackageArtifact> artifacts = new(StringComparer.Ordinal);
        foreach (string rlib in rlibs.Distinct(StringComparer.Ordinal).OrderBy(path => path, StringComparer.Ordinal))
        {
            if (!File.Exists(rlib))
            {
                throw new BuilderException(
                    "rust.artifact-missing",
                    $"package '{context.Package.Name}': cargo reported missing artifact '{rlib}'");
            }
            string destination = Path.Combine(outputDirectory, Path.GetFileName(rlib));
            File.Copy(rlib, destination, overwrite: true);
            string relative = PackageArtifactUtilities.NormalizeRelativePath(
                Path.GetRelativePath(context.PackageRoot, destination));
            artifacts[relative] = PackageArtifactUtilities.DescribeFile(
                context.PackageRoot,
                destination,
                relative);
        }
        return new PackageBuildOutput(artifacts.Values.ToList(), diagnostics);
    }

    public static async Task<PackageBuildOutput> BuildEntryAsync(
        PackageBuildContext context,
        CancellationToken cancellationToken)
    {
        PackageBuildSpec build = context.Package.Build
            ?? throw new BuilderException(
                "package.build-missing",
                $"package '{context.Package.Name}' has no [build] declaration");
        RustEntryBuildSpec spec = build.RustEntry
            ?? throw new BuilderException(
                "rust.config-missing",
                $"package '{context.Package.Name}' task 'rust-entry' requires [build.rust_entry]");
        List<RustModuleLink> modules = await CollectModulesAsync(context, cancellationToken);
        if (modules.Count == 0)
        {
            throw new BuilderException(
                "rust.no-modules",
                $"rust-entry package '{context.Package.Name}' has no enabled Rust module dependencies");
        }
        HashSet<string> moduleIds = new(StringComparer.Ordinal);
        HashSet<string> crateNames = new(StringComparer.Ordinal);
        foreach (RustModuleLink module in modules)
        {
            if (!moduleIds.Add(module.ModuleId))
            {
                throw new BuilderException(
                    "rust.duplicate-module",
                    $"Rust module id '{module.ModuleId}' is provided by multiple packages");
            }
            if (!crateNames.Add(module.CrateName))
            {
                throw new BuilderException(
                    "rust.duplicate-crate",
                    $"Rust module crate name '{module.CrateName}' is provided by multiple packages");
            }
        }

        string outputDirectory = Path.Combine(
            context.PackageRoot,
            ".build",
            "gen",
            "rust",
            SanitizeDirectoryName(context.Package.Name));
        string crateDirectory = Path.Combine(outputDirectory, "crate");
        string sourceDirectory = Path.Combine(crateDirectory, "src");
        Directory.CreateDirectory(sourceDirectory);
        string kind = RustEntryKindName(spec.Kind);
        string predictedArtifactRelative = PackageArtifactUtilities.NormalizeRelativePath(
            Path.GetRelativePath(
                context.PackageRoot,
                Path.Combine(outputDirectory, EntryArtifactFilename(spec))));
        ModuleManifestDocument summary = new(
            1,
            new ModuleManifestEntry(
                "rust-entry",
                context.Package.Name,
                spec.CrateName,
                predictedArtifactRelative,
                kind),
            modules.Select(module => new ModuleManifestRecord(
                module.ModuleId,
                module.ModuleVersion,
                module.BuilderPackageName,
                "rust",
                module.Registration,
                module.CargoPackageName,
                module.CrateName,
                null,
                ModuleManifestContributions.FromSpec(module.Contributions),
                ModuleManifestDependency.FromSpec(module.Dependencies),
                module.Features,
                module.NoDefaultFeatures)).ToList());
        string summaryJson = JsonSerializer.Serialize(summary, ModuleManifestJson.Options) + "\n";
        string summaryPath = Path.Combine(outputDirectory, "module-manifest.json");
        string embeddedSummaryPath = Path.Combine(sourceDirectory, "module-manifest.json");
        await File.WriteAllTextAsync(
            summaryPath,
            summaryJson,
            new UTF8Encoding(false),
            cancellationToken);
        await File.WriteAllTextAsync(
            embeddedSummaryPath,
            summaryJson,
            new UTF8Encoding(false),
            cancellationToken);
        string manifestPath = Path.Combine(crateDirectory, "Cargo.toml");
        string sourceName = spec.Kind == RustEntryKind.Bin ? "main.rs" : "lib.rs";
        await File.WriteAllTextAsync(
            manifestPath,
            GenerateEntryManifest(spec, modules),
            new UTF8Encoding(false),
            cancellationToken);
        await File.WriteAllTextAsync(
            Path.Combine(sourceDirectory, sourceName),
            GenerateEntrySource(spec, modules),
            new UTF8Encoding(false),
            cancellationToken);

        string cargo = string.IsNullOrWhiteSpace(context.Options.CargoExecutable)
            ? "cargo"
            : context.Options.CargoExecutable;
        string targetDirectory = Path.Combine(context.PackageRoot, ".build", "rust-target");
        List<string> args =
        [
            "build",
            "--manifest-path",
            manifestPath,
            "--message-format=json",
            "--target-dir",
            targetDirectory,
        ];
        AddProfileAndTarget(args, spec.Profile, spec.Target);
        Dictionary<string, string> environment = new(StringComparer.Ordinal)
        {
            ["CARGO_TERM_COLOR"] = "never",
        };
        foreach ((string key, string value) in spec.Environment)
        {
            environment[key] = value;
        }
        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                cargo,
                args,
                context.PackageRoot,
                environment,
                Timeout: context.Options.CommandTimeout),
            cancellationToken);
        CargoOutput cargoOutput = ParseCargoMessages(result.StandardOutput, context.Package.Name);
        RequireCargoSuccess(context, result, cargoOutput.Rendered);
        List<string> candidates = cargoOutput.Artifacts
            .Where(artifact => string.Equals(artifact.TargetName, spec.CrateName, StringComparison.Ordinal)
                && artifact.TargetKinds.Contains(kind))
            .SelectMany(artifact => artifact.Filenames)
            .Select(Path.GetFullPath)
            .Distinct(StringComparer.Ordinal)
            .OrderBy(path => path, StringComparer.Ordinal)
            .ToList();
        string selected = SelectEntryArtifact(candidates, spec, context.Package.Name);
        if (!File.Exists(selected))
        {
            throw new BuilderException(
                "rust.artifact-missing",
                $"package '{context.Package.Name}': cargo reported missing entry artifact '{selected}'");
        }
        string destination = Path.Combine(outputDirectory, Path.GetFileName(selected));
        File.Copy(selected, destination, overwrite: true);
        string relative = PackageArtifactUtilities.NormalizeRelativePath(
            Path.GetRelativePath(context.PackageRoot, destination));
        if (!string.Equals(relative, predictedArtifactRelative, StringComparison.OrdinalIgnoreCase))
        {
            throw new BuilderException(
                "rust.entry-artifact-unexpected",
                $"package '{context.Package.Name}': cargo produced '{relative}', expected '{predictedArtifactRelative}'");
        }
        SortedDictionary<string, PackageArtifact> artifacts = new(StringComparer.Ordinal)
        {
            [relative] = PackageArtifactUtilities.DescribeFile(
                context.PackageRoot,
                destination,
                relative),
        };
        string summaryRelative = PackageArtifactUtilities.NormalizeRelativePath(
            Path.GetRelativePath(context.PackageRoot, summaryPath));
        artifacts[summaryRelative] = PackageArtifactUtilities.DescribeFile(
            context.PackageRoot,
            summaryPath,
            summaryRelative);
        return new PackageBuildOutput(artifacts.Values.ToList(), cargoOutput.Diagnostics);
    }

    private static string ResolveManifestPath(PackageBuildContext context, RustBuildSpec spec)
    {
        string packageRoot = Path.GetFullPath(context.PackageRoot);
        string prefix = packageRoot.TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        string full = Path.GetFullPath(Path.Combine(
            packageRoot,
            spec.Manifest.Replace('/', Path.DirectorySeparatorChar)));
        if (!full.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
        {
            throw new BuilderException(
                "rust.manifest-outside-package",
                $"package '{context.Package.Name}': build.rust.manifest '{spec.Manifest}' escapes the package root");
        }
        return full;
    }

    private static void AddProfileAndTarget(List<string> args, string profile, string? target)
    {
        if (profile == "release")
        {
            args.Add("--release");
        }
        else if (profile != "dev")
        {
            args.Add("--profile");
            args.Add(profile);
        }
        if (target is not null)
        {
            args.Add("--target");
            args.Add(target);
        }
    }

    private static void RequireCargoSuccess(
        PackageBuildContext context,
        ProcessResult result,
        IReadOnlyList<string> rendered)
    {
        if (result.Cancelled)
        {
            throw new BuilderException(
                "rust.cancelled",
                $"package '{context.Package.Name}': cargo build was cancelled");
        }
        if (result.TimedOut)
        {
            throw new BuilderException(
                "rust.timeout",
                $"package '{context.Package.Name}': cargo build timed out");
        }
        if (result.Succeeded)
        {
            return;
        }
        StringBuilder detail = new();
        if (rendered.Count > 0)
        {
            detail.AppendJoin('\n', rendered);
        }
        else
        {
            detail.Append(result.StandardError);
        }
        string combined = Tail(detail.ToString(), MaxOutputTail);
        if (!string.IsNullOrWhiteSpace(result.StandardError)
            && !detail.ToString().Contains(result.StandardError, StringComparison.Ordinal))
        {
            combined = Tail(combined + "\n" + result.StandardError, MaxOutputTail);
        }
        throw new BuilderException(
            "rust.build-failed",
            $"package '{context.Package.Name}': cargo build failed with exit code {result.ExitCode}\n{combined}");
    }

    private static async Task<List<RustModuleLink>> CollectModulesAsync(
        PackageBuildContext context,
        CancellationToken cancellationToken)
    {
        List<RustModuleLink> modules = [];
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
            if (!context.DependencyResults.TryGetValue(dependencyName, out PackageBuildResult? dependency)
                || !dependency.Succeeded)
            {
                throw new BuilderException(
                    "rust.dependency-unavailable",
                    $"package '{context.Package.Name}' dependency '{dependencyName}' is not built");
            }
            PackageManifest manifest = dependency.Manifest;
            if (manifest.Build?.Rust is { } rust && manifest.Module is { } module)
            {
                modules.Add(await ResolveModuleLinkAsync(context, manifest, rust, module, cancellationToken));
            }
            foreach (string transitive in manifest.Dependencies)
            {
                pending.Enqueue(transitive);
            }
        }
        modules.Sort((left, right) => string.CompareOrdinal(left.ModuleId, right.ModuleId));
        return modules;
    }

    private static async Task<RustModuleLink> ResolveModuleLinkAsync(
        PackageBuildContext context,
        PackageManifest manifest,
        RustBuildSpec rust,
        PackageModuleSpec module,
        CancellationToken cancellationToken)
    {
        string packageRoot = PackageArtifactUtilities.ResolvePackageRoot(
            context.Project.RootDirectory,
            manifest.Path);
        string manifestPath = Path.Combine(
            packageRoot,
            rust.Manifest.Replace('/', Path.DirectorySeparatorChar));
        if (!File.Exists(manifestPath))
        {
            throw new BuilderException(
                "rust.module-manifest-missing",
                $"Rust module package '{manifest.Name}': Cargo manifest '{manifestPath}' does not exist");
        }
        CargoModuleMetadata metadata = await ReadCargoModuleMetadataAsync(
            context,
            manifest,
            manifestPath,
            rust.PackageName,
            cancellationToken);
        return new RustModuleLink(
            module.Id,
            module.Version,
            module.Registration,
            manifest.Name,
            metadata.PackageName,
            metadata.CrateName,
            metadata.Directory,
            module.Contributions,
            module.Dependencies,
            rust.Features.OrderBy(feature => feature, StringComparer.Ordinal).ToList(),
            rust.NoDefaultFeatures);
    }

    private static async Task<CargoModuleMetadata> ReadCargoModuleMetadataAsync(
        PackageBuildContext context,
        PackageManifest manifest,
        string manifestPath,
        string? selectedPackage,
        CancellationToken cancellationToken)
    {
        string cargo = string.IsNullOrWhiteSpace(context.Options.CargoExecutable)
            ? "cargo"
            : context.Options.CargoExecutable;
        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                cargo,
                ["metadata", "--no-deps", "--format-version", "1", "--manifest-path", manifestPath],
                context.PackageRoot,
                new Dictionary<string, string>(StringComparer.Ordinal)
                {
                    ["CARGO_TERM_COLOR"] = "never",
                },
                Timeout: context.Options.CommandTimeout),
            cancellationToken);
        if (result.Cancelled)
        {
            throw new BuilderException(
                "rust.cancelled",
                $"package '{context.Package.Name}': cargo metadata was cancelled");
        }
        if (result.TimedOut)
        {
            throw new BuilderException(
                "rust.timeout",
                $"package '{context.Package.Name}': cargo metadata timed out");
        }
        if (!result.Succeeded)
        {
            string detail = Tail(
                (result.StandardError + "\n" + result.StandardOutput).Trim(),
                MaxOutputTail);
            throw new BuilderException(
                "rust.module-metadata-failed",
                $"Rust module package '{manifest.Name}': cargo metadata failed with exit code {result.ExitCode}\n{detail}");
        }
        try
        {
            using JsonDocument document = JsonDocument.Parse(result.StandardOutput);
            if (document.RootElement.ValueKind != JsonValueKind.Object
                || !document.RootElement.TryGetProperty("packages", out JsonElement packages)
                || packages.ValueKind != JsonValueKind.Array)
            {
                throw new BuilderException(
                    "rust.module-metadata-invalid",
                    $"Rust module package '{manifest.Name}': cargo metadata did not contain packages");
            }
            List<JsonElement> candidates = [];
            foreach (JsonElement package in packages.EnumerateArray())
            {
                if (package.ValueKind == JsonValueKind.Object
                    && package.TryGetProperty("name", out JsonElement nameElement)
                    && nameElement.GetString() is { } candidateName)
                {
                    if (selectedPackage is null || string.Equals(candidateName, selectedPackage, StringComparison.Ordinal))
                    {
                        candidates.Add(package);
                    }
                }
            }
            if (selectedPackage is null && candidates.Count != 1)
            {
                throw new BuilderException(
                    "rust.module-manifest-invalid",
                    $"Rust module package '{manifest.Name}': {manifestPath} declares multiple packages; set [build.rust].package");
            }
            if (candidates.Count != 1)
            {
                throw new BuilderException(
                    "rust.module-manifest-invalid",
                    $"Rust module package '{manifest.Name}': package '{selectedPackage}' was not found in cargo metadata for '{manifestPath}'");
            }
            JsonElement selected = candidates[0];
            string packageName = selected.GetProperty("name").GetString()!;
            string packageManifest = selected.GetProperty("manifest_path").GetString()
                ?? throw new BuilderException(
                    "rust.module-metadata-invalid",
                    $"Rust module package '{manifest.Name}': package '{packageName}' has no manifest_path");
            string directory = Path.GetDirectoryName(Path.GetFullPath(packageManifest))
                ?? throw new BuilderException(
                    "rust.module-metadata-invalid",
                    $"Rust module package '{manifest.Name}': cannot resolve package directory");
            if (!selected.TryGetProperty("targets", out JsonElement targets)
                || targets.ValueKind != JsonValueKind.Array)
            {
                throw new BuilderException(
                    "rust.module-metadata-invalid",
                    $"Rust module package '{manifest.Name}': package '{packageName}' has no targets");
            }
            string? crateName = null;
            foreach (JsonElement target in targets.EnumerateArray())
            {
                if (target.ValueKind != JsonValueKind.Object
                    || !target.TryGetProperty("kind", out JsonElement kinds)
                    || kinds.ValueKind != JsonValueKind.Array
                    || !target.TryGetProperty("name", out JsonElement targetNameElement)
                    || targetNameElement.GetString() is not { } targetName)
                {
                    continue;
                }
                bool isLibrary = kinds.EnumerateArray().Any(kind =>
                    kind.GetString() is "lib" or "rlib" or "proc-macro");
                if (isLibrary && IsRustIdentifier(targetName))
                {
                    crateName = targetName;
                    break;
                }
            }
            if (crateName is null)
            {
                throw new BuilderException(
                    "rust.module-manifest-invalid",
                    $"Rust module package '{manifest.Name}': package '{packageName}' has no Rust library target");
            }
            return new CargoModuleMetadata(packageName, crateName, directory);
        }
        catch (JsonException exception)
        {
            throw new BuilderException(
                "rust.module-metadata-invalid",
                $"Rust module package '{manifest.Name}': invalid cargo metadata JSON: {exception.Message}",
                exception);
        }
    }

    private static string GenerateEntryManifest(
        RustEntryBuildSpec spec,
        IReadOnlyList<RustModuleLink> modules)
    {
        StringBuilder builder = new();
        builder.Append("# @generated by Resonate Builder. Do not edit.\n");
        builder.Append("[package]\n");
        builder.Append("name = \"").Append(EscapeTomlString(spec.CrateName)).Append("\"\n");
        builder.Append("version = \"0.1.0\"\n");
        builder.Append("edition = \"2021\"\n\n");
        builder.Append("[workspace]\n\n");
        switch (spec.Kind)
        {
            case RustEntryKind.Cdylib:
            case RustEntryKind.Staticlib:
                builder.Append("[lib]\n");
                builder.Append("path = \"src/lib.rs\"\n");
                builder.Append("crate-type = [\"")
                    .Append(RustEntryKindName(spec.Kind))
                    .Append("\"]\n\n");
                break;
            case RustEntryKind.Bin:
                builder.Append("[[bin]]\n");
                builder.Append("name = \"").Append(EscapeTomlString(spec.CrateName)).Append("\"\n");
                builder.Append("path = \"src/main.rs\"\n\n");
                break;
        }
        builder.Append("[dependencies]\n");
        foreach (RustModuleLink module in modules
            .OrderBy(module => module.CrateName, StringComparer.Ordinal))
        {
            string path = EscapeTomlString(module.Directory.Replace('\\', '/'));
            builder.Append(module.CrateName).Append(" = { path = \"").Append(path).Append('"');
            if (!string.Equals(module.CargoPackageName, module.CrateName, StringComparison.Ordinal))
            {
                builder.Append(", package = \"")
                    .Append(EscapeTomlString(module.CargoPackageName))
                    .Append('"');
            }
            if (module.NoDefaultFeatures)
            {
                builder.Append(", default-features = false");
            }
            if (module.Features.Count > 0)
            {
                builder.Append(", features = [")
                    .Append(string.Join(
                        ", ",
                        module.Features.Select(feature => $"\"{EscapeTomlString(feature)}\"")))
                    .Append(']');
            }
            builder.Append(" }\n");
        }
        return builder.ToString();
    }

    private static string GenerateEntrySource(
        RustEntryBuildSpec spec,
        IReadOnlyList<RustModuleLink> modules)
    {
        StringBuilder builder = new();
        builder.Append("// @generated by Resonate Builder. Do not edit.\n");
        builder.Append("#![allow(unused_extern_crates)]\n\n");
        builder.Append("pub const RESONATE_MODULE_MANIFEST_JSON: &str = include_str!(\"module-manifest.json\");\n\n");
        foreach (RustModuleLink module in modules
            .OrderBy(module => module.CrateName, StringComparer.Ordinal))
        {
            builder.Append("extern crate ").Append(module.CrateName).Append(";\n");
        }
        builder.Append("\npub const RESONATE_MODULES: &[(&str, &str, &str)] = &[\n");
        foreach (RustModuleLink module in modules)
        {
            builder.Append("    (\"")
                .Append(EscapeRustString(module.ModuleId))
                .Append("\", \"")
                .Append(EscapeRustString(module.ModuleVersion))
                .Append("\", \"")
                .Append(module.CrateName)
                .Append("\"),\n");
        }
        builder.Append("];\n\n");
        builder.Append("pub fn resonate_register_modules() {\n");
        foreach (RustModuleLink module in modules)
        {
            if (module.Registration is { } registration)
            {
                builder.Append("    ")
                    .Append(module.CrateName)
                    .Append("::")
                    .Append(registration)
                    .Append("();\n");
            }
        }
        builder.Append("}\n");
        if (spec.Kind == RustEntryKind.Bin)
        {
            builder.Append("\nfn main() {\n");
            builder.Append("    resonate_register_modules();\n");
            builder.Append("    let _ = RESONATE_MODULES;\n");
            builder.Append("    let _ = RESONATE_MODULE_MANIFEST_JSON;\n");
            builder.Append("}\n");
        }
        else
        {
            builder.Append("\n#[no_mangle]\n");
            builder.Append("pub extern \"C\" fn resonate_module_count() -> usize {\n");
            builder.Append("    RESONATE_MODULES.len()\n");
            builder.Append("}\n");
            builder.Append("\n#[no_mangle]\n");
            builder.Append("pub extern \"C\" fn resonate_module_manifest_ptr() -> *const u8 {\n");
            builder.Append("    RESONATE_MODULE_MANIFEST_JSON.as_ptr()\n");
            builder.Append("}\n");
            builder.Append("\n#[no_mangle]\n");
            builder.Append("pub extern \"C\" fn resonate_module_manifest_len() -> usize {\n");
            builder.Append("    RESONATE_MODULE_MANIFEST_JSON.len()\n");
            builder.Append("}\n");
        }
        return builder.ToString();
    }

    private static string EntryArtifactFilename(RustEntryBuildSpec spec)
    {
        bool windows = spec.Target is null
            ? OperatingSystem.IsWindows()
            : spec.Target.Contains("windows", StringComparison.OrdinalIgnoreCase);
        bool apple = spec.Target is null
            ? OperatingSystem.IsMacOS()
            : spec.Target.Contains("apple", StringComparison.OrdinalIgnoreCase)
                || spec.Target.Contains("darwin", StringComparison.OrdinalIgnoreCase);
        bool gnu = spec.Target?.Contains("gnu", StringComparison.OrdinalIgnoreCase) == true;
        return spec.Kind switch
        {
            RustEntryKind.Cdylib => windows
                ? $"{spec.CrateName}.dll"
                : apple
                    ? $"lib{spec.CrateName}.dylib"
                    : $"lib{spec.CrateName}.so",
            RustEntryKind.Staticlib => windows && !gnu
                ? $"{spec.CrateName}.lib"
                : $"lib{spec.CrateName}.a",
            RustEntryKind.Bin => windows ? $"{spec.CrateName}.exe" : spec.CrateName,
            _ => throw new ArgumentOutOfRangeException(nameof(spec)),
        };
    }

    private static string SelectEntryArtifact(
        IReadOnlyList<string> candidates,
        RustEntryBuildSpec spec,
        string builderPackageName)
    {
        if (candidates.Count == 0)
        {
            throw new BuilderException(
                "rust.no-artifacts",
                $"package '{builderPackageName}': cargo build produced no {RustEntryKindName(spec.Kind)} artifact for crate '{spec.CrateName}'");
        }
        foreach (string extension in PreferredEntryExtensions(spec.Kind, spec.Target))
        {
            string? match = candidates.FirstOrDefault(path => MatchesEntryExtension(path, spec.CrateName, extension));
            if (match is not null)
            {
                return match;
            }
        }
        if (candidates.Count == 1)
        {
            return candidates[0];
        }
        throw new BuilderException(
            "rust.no-artifacts",
            $"package '{builderPackageName}': cargo artifacts do not contain a {RustEntryKindName(spec.Kind)} for crate '{spec.CrateName}'");
    }

    private static bool MatchesEntryExtension(string path, string crateName, string extension)
    {
        if (extension.Length == 0)
        {
            string fileName = Path.GetFileName(path);
            return string.Equals(fileName, crateName, StringComparison.Ordinal);
        }
        return string.Equals(Path.GetExtension(path), extension, StringComparison.OrdinalIgnoreCase);
    }

    private static IReadOnlyList<string> PreferredEntryExtensions(RustEntryKind kind, string? target)
    {
        bool windows = target is null
            ? OperatingSystem.IsWindows()
            : target.Contains("windows", StringComparison.OrdinalIgnoreCase);
        bool apple = target is null
            ? OperatingSystem.IsMacOS()
            : target.Contains("apple", StringComparison.OrdinalIgnoreCase)
                || target.Contains("darwin", StringComparison.OrdinalIgnoreCase);
        bool gnu = target?.Contains("gnu", StringComparison.OrdinalIgnoreCase) == true;
        return kind switch
        {
            RustEntryKind.Cdylib => windows
                ? [".dll", ".so", ".dylib"]
                : apple
                    ? [".dylib", ".so", ".dll"]
                    : [".so", ".dylib", ".dll"],
            RustEntryKind.Staticlib => windows && !gnu
                ? [".lib", ".a"]
                : [".a", ".lib"],
            RustEntryKind.Bin => windows ? [".exe", ""] : ["", ".exe"],
            _ => [],
        };
    }

    private static string RustEntryKindName(RustEntryKind kind) => kind switch
    {
        RustEntryKind.Cdylib => "cdylib",
        RustEntryKind.Staticlib => "staticlib",
        RustEntryKind.Bin => "bin",
        _ => throw new ArgumentOutOfRangeException(nameof(kind)),
    };

    private static string EscapeTomlString(string value)
    {
        return value
            .Replace("\\", "\\\\", StringComparison.Ordinal)
            .Replace("\"", "\\\"", StringComparison.Ordinal)
            .Replace("\r", "\\r", StringComparison.Ordinal)
            .Replace("\n", "\\n", StringComparison.Ordinal);
    }

    private static string EscapeRustString(string value)
    {
        return value
            .Replace("\\", "\\\\", StringComparison.Ordinal)
            .Replace("\"", "\\\"", StringComparison.Ordinal)
            .Replace("\r", "\\r", StringComparison.Ordinal)
            .Replace("\n", "\\n", StringComparison.Ordinal);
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

    private static string? ReadCargoPackageName(string manifestPath)
    {
        try
        {
            TomlTable? table = TomlSerializer.Deserialize<TomlTable>(File.ReadAllText(manifestPath));
            if (table is not null
                && table.TryGetValue("package", out object? packageValue)
                && packageValue is TomlTable packageTable
                && packageTable.TryGetValue("name", out object? nameValue)
                && nameValue is string name
                && !string.IsNullOrWhiteSpace(name))
            {
                return name;
            }
            return null;
        }
        catch (TomlException exception)
        {
            throw new BuilderException(
                "rust.cargo-manifest-parse",
                $"{manifestPath}: {exception.Message}",
                exception);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or ArgumentException)
        {
            throw new BuilderException(
                "rust.cargo-manifest-io",
                $"{manifestPath}: {exception.Message}",
                exception);
        }
    }

    private static (List<string> Rlibs, IReadOnlyList<BuilderDiagnostic> Diagnostics, IReadOnlyList<string> Rendered)
        ParseCargoOutput(string standardOutput, string packageName, string builderPackageName)
    {
        CargoOutput output = ParseCargoMessages(standardOutput, builderPackageName);
        List<string> rlibs = output.Artifacts
            .Where(artifact => string.Equals(artifact.PackageName, packageName, StringComparison.Ordinal))
            .SelectMany(artifact => artifact.Filenames)
            .Where(path => path.EndsWith(".rlib", StringComparison.OrdinalIgnoreCase))
            .ToList();
        return (rlibs, output.Diagnostics, output.Rendered);
    }

    private static CargoOutput ParseCargoMessages(string standardOutput, string builderPackageName)
    {
        List<CargoArtifact> artifacts = [];
        List<BuilderDiagnostic> diagnostics = [];
        List<string> rendered = [];
        foreach (string rawLine in standardOutput.Split('\n'))
        {
            string line = rawLine.Trim();
            if (line.Length == 0 || !line.StartsWith('{'))
            {
                continue;
            }
            JsonDocument document;
            try
            {
                document = JsonDocument.Parse(line);
            }
            catch (JsonException exception)
            {
                throw new BuilderException(
                    "rust.cargo-message-invalid",
                    $"package '{builderPackageName}': invalid cargo JSON message: {exception.Message}",
                    exception);
            }
            using (document)
            {
                JsonElement root = document.RootElement;
                if (root.ValueKind != JsonValueKind.Object
                    || !root.TryGetProperty("reason", out JsonElement reasonElement)
                    || reasonElement.GetString() is not { } reason)
                {
                    continue;
                }
                if (reason == "compiler-artifact")
                {
                    string packageName = root.TryGetProperty("package_id", out JsonElement packageId)
                        ? CargoPackageName(packageId.GetString()) ?? string.Empty
                        : string.Empty;
                    string targetName = string.Empty;
                    List<string> targetKinds = [];
                    if (root.TryGetProperty("target", out JsonElement target)
                        && target.ValueKind == JsonValueKind.Object)
                    {
                        if (target.TryGetProperty("name", out JsonElement targetNameElement)
                            && targetNameElement.GetString() is { } name)
                        {
                            targetName = name;
                        }
                        if (target.TryGetProperty("kind", out JsonElement kindElement)
                            && kindElement.ValueKind == JsonValueKind.Array)
                        {
                            foreach (JsonElement entry in kindElement.EnumerateArray())
                            {
                                if (entry.GetString() is { } kind)
                                {
                                    targetKinds.Add(kind);
                                }
                            }
                        }
                    }
                    List<string> filenames = [];
                    if (root.TryGetProperty("filenames", out JsonElement filenamesElement)
                        && filenamesElement.ValueKind == JsonValueKind.Array)
                    {
                        foreach (JsonElement filename in filenamesElement.EnumerateArray())
                        {
                            if (filename.GetString() is { } path)
                            {
                                filenames.Add(Path.GetFullPath(path));
                            }
                        }
                    }
                    artifacts.Add(new CargoArtifact(packageName, targetName, targetKinds, filenames));
                }
                else if (reason == "compiler-message"
                    && root.TryGetProperty("message", out JsonElement message)
                    && message.ValueKind == JsonValueKind.Object)
                {
                    string level = message.TryGetProperty("level", out JsonElement levelElement)
                        ? levelElement.GetString() ?? string.Empty
                        : string.Empty;
                    string text = message.TryGetProperty("rendered", out JsonElement renderedElement)
                        ? renderedElement.GetString() ?? string.Empty
                        : string.Empty;
                    if (string.IsNullOrWhiteSpace(text))
                    {
                        continue;
                    }
                    if (level is "error" or "warning")
                    {
                        rendered.Add(text);
                        diagnostics.Add(new BuilderDiagnostic(
                            "rust.compiler-message",
                            level == "error" ? DiagnosticSeverity.Error : DiagnosticSeverity.Warning,
                            text.TrimEnd(),
                            builderPackageName));
                    }
                }
            }
        }
        diagnostics.Sort((left, right) => string.CompareOrdinal(left.Message, right.Message));
        return new CargoOutput(artifacts, diagnostics, rendered);
    }

    private static string? CargoPackageName(string? packageId)
    {
        if (string.IsNullOrEmpty(packageId))
        {
            return null;
        }
        int hash = packageId.LastIndexOf('#');
        if (hash >= 0)
        {
            string before = packageId[..hash];
            string tail = packageId[(hash + 1)..];
            int at = tail.IndexOf('@');
            if (at >= 0)
            {
                return tail[..at];
            }
            // Cargo omits the package name from path package IDs when it matches
            // the package directory name: path+file:///.../foo#0.1.0.
            if (before.StartsWith("path+", StringComparison.Ordinal))
            {
                string path = before["path+".Length..];
                int scheme = path.IndexOf("://", StringComparison.Ordinal);
                if (scheme >= 0)
                {
                    path = path[(scheme + 3)..];
                }
                path = path.TrimEnd('/');
                int slash = path.LastIndexOf('/');
                if (slash >= 0 && slash + 1 < path.Length)
                {
                    return Uri.UnescapeDataString(path[(slash + 1)..]);
                }
            }
            return tail;
        }
        int space = packageId.IndexOf(' ');
        return space > 0 ? packageId[..space] : packageId;
    }

    private static string SanitizeDirectoryName(string name)
    {
        StringBuilder builder = new(name.Length);
        foreach (char character in name)
        {
            builder.Append(character is '/' or '\\' or ':' or '*' or '?' or '"' or '<' or '>' or '|'
                ? '_'
                : character);
        }
        return builder.ToString();
    }

    private static string Tail(string text, int maxLength)
    {
        return text.Length <= maxLength ? text : text[^maxLength..];
    }

    private sealed record CargoArtifact(
        string PackageName,
        string TargetName,
        IReadOnlyList<string> TargetKinds,
        IReadOnlyList<string> Filenames);

    private sealed record CargoOutput(
        IReadOnlyList<CargoArtifact> Artifacts,
        IReadOnlyList<BuilderDiagnostic> Diagnostics,
        IReadOnlyList<string> Rendered);

    private sealed record CargoModuleMetadata(string PackageName, string CrateName, string Directory);

    private sealed record RustModuleLink(
        string ModuleId,
        string ModuleVersion,
        string? Registration,
        string BuilderPackageName,
        string CargoPackageName,
        string CrateName,
        string Directory,
        PackageModuleContributionsSpec? Contributions,
        IReadOnlyList<PackageModuleDependencySpec>? Dependencies,
        IReadOnlyList<string> Features,
        bool NoDefaultFeatures);
}
