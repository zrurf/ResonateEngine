using System.Reflection;
using System.Runtime.Loader;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Xml.Linq;

namespace Resonate.Builder;

/// <summary>Builder plugin API compatibility metadata.</summary>
public static class BuilderPluginApi
{
    public const string Version = "0.1.0";

    /// <summary>
    /// Plugins declare the minimum Builder API version they require; major/minor
    /// must match and the required patch must not exceed the host patch.
    /// </summary>
    public static bool IsCompatible(string requiredVersion)
    {
        if (!TryParseVersion(requiredVersion, out (int Major, int Minor, int Patch) required)
            || !TryParseVersion(Version, out (int Major, int Minor, int Patch) current))
        {
            return false;
        }
        return required.Major == current.Major
            && required.Minor == current.Minor
            && required.Patch <= current.Patch;
    }

    private static bool TryParseVersion(string text, out (int Major, int Minor, int Patch) version)
    {
        version = default;
        if (string.IsNullOrWhiteSpace(text))
        {
            return false;
        }
        string[] parts = text.Trim().Split('.');
        if (parts.Length is < 2 or > 3)
        {
            return false;
        }
        if (!int.TryParse(parts[0], System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int major)
            || !int.TryParse(parts[1], System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int minor))
        {
            return false;
        }
        int patch = 0;
        if (parts.Length == 3
            && !int.TryParse(parts[2], System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out patch))
        {
            return false;
        }
        version = (major, minor, patch);
        return true;
    }
}

/// <summary>Declarative metadata exposed by a Builder plugin.</summary>
public sealed record BuilderPluginMetadata(
    string Id,
    string Version,
    string BuilderVersion,
    IReadOnlyList<string>? Capabilities = null,
    IReadOnlyList<string>? Permissions = null,
    ConfigSchema? ConfigSchema = null);

/// <summary>Entry point implemented by Builder compile-time plugins.</summary>
public interface IBuilderPlugin
{
    BuilderPluginMetadata Metadata { get; }

    void Register(BuilderPluginContext context);
}

/// <summary>Registration surface handed to each plugin instance.</summary>
public sealed class BuilderPluginContext
{
    internal BuilderPluginContext(
        string pluginName,
        string projectRoot,
        TaskRegistry tasks,
        ConfigMap config,
        ConfigSchema? configSchema = null)
    {
        PluginName = pluginName;
        ProjectRoot = projectRoot;
        Tasks = tasks;
        Config = config;
        ConfigSchema = configSchema;
    }

    public string PluginName { get; }

    public string ProjectRoot { get; }

    public TaskRegistry Tasks { get; }

    public ConfigMap Config { get; }

    /// <summary>Plugin-wide configuration schema declared in metadata.</summary>
    public ConfigSchema? ConfigSchema { get; }

    /// <summary>
    /// Register a task, inheriting the plugin metadata configuration schema
    /// when the task does not declare its own schema and merging both
    /// otherwise.
    /// </summary>
    public void RegisterTask(BuilderTask task)
    {
        ArgumentNullException.ThrowIfNull(task);
        if (ConfigSchema is null)
        {
            Tasks.Register(task);
            return;
        }
        ConfigSchema effectiveSchema = task.ConfigSchema is null
            ? ConfigSchema
            : ConfigSchema.Merge(task.ConfigSchema);
        Tasks.Register(new BuilderTask(
            task.Uri,
            task.Pipeline,
            task.DependsOn,
            effectiveSchema));
    }

    public void RegisterAlias(string alias, ResourceUri taskUri)
    {
        ArgumentNullException.ThrowIfNull(taskUri);
        Tasks.RegisterAlias(alias, taskUri);
    }
}

/// <summary>Metadata describing one loaded plugin assembly entry.</summary>
public sealed record LoadedBuilderPlugin(
    string Name,
    BuilderPluginMetadata Metadata,
    string AssemblyPath,
    string? SourceProjectPath,
    bool FromCache);

/// <summary>Options controlling Builder plugin compilation and toolchain selection.</summary>
public sealed record BuilderPluginHostOptions
{
    public string? GeneratedDirectory { get; init; }
    public string DotnetExecutable { get; init; } = "dotnet";
    public TimeSpan? CommandTimeout { get; init; }
}

/// <summary>
/// Compiles or loads plugins declared in <c>resonate.toml</c>, validates their
/// metadata, and registers their tasks and aliases into a shared task registry.
/// </summary>
public sealed class BuilderPluginHost : IDisposable
{
    private static readonly JsonSerializerOptions ManifestJsonOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private static readonly HashSet<string> IgnoredSourceDirectories = new(StringComparer.OrdinalIgnoreCase)
    {
        ".git",
        ".build",
        "bin",
        "obj",
        "target",
        "node_modules",
    };

    private readonly List<PluginLoadContext> _contexts = [];
    private readonly List<LoadedBuilderPlugin> _plugins = [];

    private BuilderPluginHost()
    {
        Tasks = new TaskRegistry();
    }

    public TaskRegistry Tasks { get; }

    public IReadOnlyList<LoadedBuilderPlugin> Plugins => _plugins;

    public static async Task<BuilderPluginHost> LoadAsync(
        string projectManifestOrRoot,
        ConfigMap? config = null,
        BuilderPluginHostOptions? options = null,
        CancellationToken cancellationToken = default)
    {
        string manifestPath = Directory.Exists(projectManifestOrRoot)
            ? Path.Combine(projectManifestOrRoot, ManifestFileNames.Project)
            : projectManifestOrRoot;
        ProjectManifest project = ManifestLoader.LoadProject(manifestPath);
        BuilderPluginHost host = new();
        if (project.Plugins.Count == 0)
        {
            return host;
        }
        options ??= new BuilderPluginHostOptions();
        ConfigMap sharedConfig = config ?? new ConfigMap();
        string generatedRoot = Path.GetFullPath(
            options.GeneratedDirectory ?? Path.Combine(project.RootDirectory, ".build", "gen"));
        string pluginRoot = Path.Combine(generatedRoot, "builder", "plugins");
        string? dotnetVersion = null;
        if (project.Plugins.Any(plugin => plugin.Project is not null))
        {
            dotnetVersion = await QueryDotnetVersionAsync(
                project.RootDirectory,
                options,
                cancellationToken).ConfigureAwait(false);
        }

        HashSet<string> pluginIds = new(StringComparer.Ordinal);
        try
        {
            foreach (BuilderPluginSpec spec in project.Plugins.OrderBy(plugin => plugin.Name, StringComparer.Ordinal))
            {
                string assemblyPath;
                string? sourceProjectPath = null;
                bool fromCache = false;
                if (spec.Project is not null)
                {
                    string projectPath = ResolveInsideRoot(
                        project.RootDirectory,
                        spec.Project,
                        "plugin.invalid-project",
                        "plugin project");
                    if (!File.Exists(projectPath))
                    {
                        throw new BuilderException(
                            "plugin.project-missing",
                            $"plugin '{spec.Name}' project '{spec.Project}' does not exist");
                    }
                    PluginCompileResult compiled = await CompilePluginAsync(
                        spec,
                        projectPath,
                        pluginRoot,
                        project.RootDirectory,
                        dotnetVersion ?? string.Empty,
                        options,
                        cancellationToken).ConfigureAwait(false);
                    assemblyPath = compiled.AssemblyPath;
                    sourceProjectPath = projectPath;
                    fromCache = compiled.FromCache;
                }
                else
                {
                    assemblyPath = ResolveInsideRoot(
                        project.RootDirectory,
                        spec.Assembly!,
                        "plugin.invalid-assembly",
                        "plugin assembly");
                    if (!File.Exists(assemblyPath))
                    {
                        throw new BuilderException(
                            "plugin.assembly-missing",
                            $"plugin '{spec.Name}' assembly '{spec.Assembly}' does not exist");
                    }
                }

                PluginLoadContext context = new(assemblyPath);
                host._contexts.Add(context);
                Assembly assembly;
                try
                {
                    assembly = context.LoadPluginAssembly(assemblyPath);
                }
                catch (Exception exception) when (exception is not BuilderException)
                {
                    throw new BuilderException(
                        "plugin.load-failed",
                        $"failed to load plugin '{spec.Name}' assembly '{assemblyPath}': {exception.Message}",
                        exception);
                }
                List<Type> pluginTypes = FindPluginTypes(assembly);
                if (pluginTypes.Count == 0)
                {
                    throw new BuilderException(
                        "plugin.no-entry",
                        $"plugin assembly '{assemblyPath}' contains no public IBuilderPlugin implementation");
                }
                foreach (Type type in pluginTypes)
                {
                    IBuilderPlugin plugin;
                    try
                    {
                        plugin = (IBuilderPlugin)(Activator.CreateInstance(type)
                            ?? throw new BuilderException(
                                "plugin.load-failed",
                                $"failed to construct plugin type '{type.FullName}'"));
                    }
                    catch (Exception exception) when (exception is not BuilderException)
                    {
                        throw new BuilderException(
                            "plugin.load-failed",
                            $"failed to construct plugin type '{type.FullName}': {exception.Message}",
                            exception);
                    }
                    BuilderPluginMetadata metadata = plugin.Metadata
                        ?? throw new BuilderException(
                            "plugin.invalid-metadata",
                            $"plugin type '{type.FullName}' returned null metadata");
                    ValidateMetadata(metadata, spec.Name, pluginIds);
                    BuilderPluginContext pluginContext = new(
                        spec.Name,
                        project.RootDirectory,
                        host.Tasks,
                        sharedConfig,
                        metadata.ConfigSchema);
                    try
                    {
                        plugin.Register(pluginContext);
                    }
                    catch (Exception exception) when (exception is not BuilderException)
                    {
                        throw new BuilderException(
                            "plugin.register-failed",
                            $"plugin '{metadata.Id}' failed to register: {exception.Message}",
                            exception);
                    }
                    host._plugins.Add(new LoadedBuilderPlugin(
                        spec.Name,
                        metadata,
                        assemblyPath,
                        sourceProjectPath,
                        fromCache));
                }
            }
            return host;
        }
        catch
        {
            host.Dispose();
            throw;
        }
    }

    public void Dispose()
    {
        foreach (PluginLoadContext context in _contexts)
        {
            context.Unload();
        }
        _contexts.Clear();
    }

    private static List<Type> FindPluginTypes(Assembly assembly)
    {
        Type[] types;
        try
        {
            types = assembly.GetTypes();
        }
        catch (ReflectionTypeLoadException exception)
        {
            types = exception.Types.Where(type => type is not null).Cast<Type>().ToArray();
        }
        return types
            .Where(type => type is { IsAbstract: false, IsInterface: false }
                && typeof(IBuilderPlugin).IsAssignableFrom(type)
                && type.GetConstructor(Type.EmptyTypes) is not null)
            .OrderBy(type => type.FullName, StringComparer.Ordinal)
            .ToList();
    }

    private static void ValidateMetadata(
        BuilderPluginMetadata metadata,
        string specName,
        HashSet<string> pluginIds)
    {
        if (string.IsNullOrWhiteSpace(metadata.Id) || metadata.Id.Any(char.IsWhiteSpace))
        {
            throw new BuilderException(
                "plugin.invalid-metadata",
                $"plugin '{specName}' metadata id must be a non-empty token");
        }
        if (string.IsNullOrWhiteSpace(metadata.Version) || metadata.Version.Any(char.IsWhiteSpace))
        {
            throw new BuilderException(
                "plugin.invalid-metadata",
                $"plugin '{metadata.Id}' metadata version must be a non-empty token");
        }
        if (!BuilderPluginApi.IsCompatible(metadata.BuilderVersion))
        {
            throw new BuilderException(
                "plugin.incompatible-version",
                $"plugin '{metadata.Id}' requires Builder API '{metadata.BuilderVersion}', host API is '{BuilderPluginApi.Version}'");
        }
        ValidateStringList(metadata.Capabilities, metadata.Id, "capabilities");
        ValidateStringList(metadata.Permissions, metadata.Id, "permissions");
        if (!pluginIds.Add(metadata.Id))
        {
            throw new BuilderException(
                "plugin.duplicate-id",
                $"plugin id '{metadata.Id}' is declared more than once");
        }
    }

    private static void ValidateStringList(IReadOnlyList<string>? values, string pluginId, string label)
    {
        if (values is null)
        {
            return;
        }
        HashSet<string> seen = new(StringComparer.Ordinal);
        foreach (string value in values)
        {
            if (string.IsNullOrWhiteSpace(value) || value.Any(char.IsWhiteSpace))
            {
                throw new BuilderException(
                    "plugin.invalid-metadata",
                    $"plugin '{pluginId}' {label} entries must be non-empty tokens");
            }
            if (!seen.Add(value))
            {
                throw new BuilderException(
                    "plugin.invalid-metadata",
                    $"plugin '{pluginId}' {label} contains duplicate entry '{value}'");
            }
        }
    }

    private static async Task<PluginCompileResult> CompilePluginAsync(
        BuilderPluginSpec spec,
        string projectPath,
        string pluginRoot,
        string projectRootDirectory,
        string dotnetVersion,
        BuilderPluginHostOptions options,
        CancellationToken cancellationToken)
    {
        string projectDirectory = Path.GetDirectoryName(projectPath)
            ?? throw new BuilderException(
                "plugin.invalid-project",
                $"cannot resolve directory of plugin project '{projectPath}'");
        string assemblyName = ReadAssemblyName(projectPath);
        string key = ComputePluginInputHash(
            projectPath,
            projectDirectory,
            projectRootDirectory,
            dotnetVersion);
        string outputDirectory = Path.Combine(
            pluginRoot,
            $"{SanitizePathSegment(spec.Name)}-{key[..16]}");
        string assemblyPath = Path.Combine(outputDirectory, assemblyName + ".dll");
        string manifestPath = Path.Combine(outputDirectory, "plugin.json");
        string assemblyFile = assemblyName + ".dll";
        Directory.CreateDirectory(pluginRoot);
        string lockPath = outputDirectory + ".lock";
        using FileStream lockStream = await AcquirePluginLockAsync(lockPath, cancellationToken)
            .ConfigureAwait(false);
        if (File.Exists(assemblyPath)
            && IsValidPluginManifest(manifestPath, key, assemblyFile))
        {
            return new PluginCompileResult(assemblyPath, FromCache: true);
        }
        string stagingDirectory = Path.Combine(
            pluginRoot,
            $".staging-{SanitizePathSegment(spec.Name)}-{Guid.NewGuid():N}");
        Directory.CreateDirectory(stagingDirectory);
        try
        {
            ProcessRequest request = new(
                options.DotnetExecutable,
                [
                    "build",
                    projectPath,
                    "-c",
                    "Release",
                    "-o",
                    stagingDirectory,
                    "--nologo",
                    "-v:minimal",
                    "-p:UseSharedCompilation=false",
                    "-p:Deterministic=true",
                ],
                projectDirectory,
                PluginBuildEnvironment(),
                Timeout: options.CommandTimeout);
            ProcessResult result = await ProcessRunner.RunAsync(request, cancellationToken).ConfigureAwait(false);
            if (result.Cancelled)
            {
                cancellationToken.ThrowIfCancellationRequested();
                throw new BuilderException(
                    "plugin.build-cancelled",
                    $"compiling plugin '{spec.Name}' was cancelled");
            }
            if (result.TimedOut)
            {
                throw new BuilderException(
                    "plugin.build-timeout",
                    $"compiling plugin '{spec.Name}' timed out after {options.CommandTimeout}");
            }
            if (!result.Succeeded)
            {
                string details = FormatProcessOutput(result);
                throw new BuilderException(
                    "plugin.build-failed",
                    $"compiling plugin '{spec.Name}' failed with exit code {result.ExitCode}: {details}");
            }
            string stagingAssembly = Path.Combine(stagingDirectory, assemblyFile);
            if (!File.Exists(stagingAssembly))
            {
                throw new BuilderException(
                    "plugin.build-output-missing",
                    $"plugin '{spec.Name}' build did not produce '{assemblyFile}' in '{stagingDirectory}'");
            }
            string stagingManifest = Path.Combine(stagingDirectory, "plugin.json");
            string temporary = $"{stagingManifest}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(
                temporary,
                JsonSerializer.Serialize(
                    new PluginCompileManifest(1, key, assemblyFile),
                    ManifestJsonOptions) + "\n");
            File.Move(temporary, stagingManifest, overwrite: true);
            if (File.Exists(manifestPath)
                && File.Exists(assemblyPath)
                && IsValidPluginManifest(manifestPath, key, assemblyFile))
            {
                return new PluginCompileResult(assemblyPath, FromCache: true);
            }
            if (Directory.Exists(outputDirectory))
            {
                Directory.Delete(outputDirectory, recursive: true);
            }
            Directory.Move(stagingDirectory, outputDirectory);
            stagingDirectory = string.Empty;
            return new PluginCompileResult(assemblyPath, FromCache: false);
        }
        finally
        {
            if (stagingDirectory.Length > 0 && Directory.Exists(stagingDirectory))
            {
                try
                {
                    Directory.Delete(stagingDirectory, recursive: true);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                }
            }
        }
    }

    private static async Task<FileStream> AcquirePluginLockAsync(
        string lockPath,
        CancellationToken cancellationToken)
    {
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            try
            {
                return new FileStream(
                    lockPath,
                    FileMode.OpenOrCreate,
                    FileAccess.ReadWrite,
                    FileShare.None,
                    bufferSize: 1,
                    FileOptions.DeleteOnClose);
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                await Task.Delay(50, cancellationToken).ConfigureAwait(false);
            }
        }
    }

    private static string ReadAssemblyName(string projectPath)
    {
        XDocument document;
        try
        {
            document = XDocument.Load(projectPath);
        }
        catch (Exception exception) when (exception is System.Xml.XmlException or IOException)
        {
            throw new BuilderException(
                "plugin.invalid-project",
                $"failed to read plugin project '{projectPath}': {exception.Message}",
                exception);
        }
        string? assemblyName = document
            .Descendants()
            .FirstOrDefault(element => element.Name.LocalName == "AssemblyName")
            ?.Value
            .Trim();
        if (string.IsNullOrEmpty(assemblyName))
        {
            assemblyName = Path.GetFileNameWithoutExtension(projectPath);
        }
        if (string.IsNullOrWhiteSpace(assemblyName)
            || assemblyName is "." or ".."
            || assemblyName.IndexOfAny(['/', '\\', ':']) >= 0)
        {
            throw new BuilderException(
                "plugin.invalid-project",
                $"plugin project '{projectPath}' has invalid assembly name '{assemblyName}'");
        }
        return assemblyName;
    }

    private static string ComputePluginInputHash(
        string projectPath,
        string projectDirectory,
        string projectRootDirectory,
        string dotnetVersion)
    {
        StringBuilder builder = new();
        builder.Append("resonate-builder-plugin-v1\n");
        builder.Append("builder-api\t").Append(BuilderPluginApi.Version).Append('\n');
        builder.Append("dotnet\t").Append(dotnetVersion).Append('\n');
        List<string> files = [];
        Stack<string> pending = new();
        pending.Push(projectDirectory);
        while (pending.Count > 0)
        {
            string directory = pending.Pop();
            foreach (string child in Directory.EnumerateDirectories(directory))
            {
                DirectoryInfo info = new(child);
                if (info.Attributes.HasFlag(FileAttributes.ReparsePoint)
                    || IgnoredSourceDirectories.Contains(info.Name))
                {
                    continue;
                }
                pending.Push(child);
            }
            foreach (string file in Directory.EnumerateFiles(directory))
            {
                files.Add(file);
            }
        }
        List<(string Relative, string Full)> ordered = files
            .Select(file => (
                Relative: Path.GetRelativePath(projectDirectory, file).Replace('\\', '/'),
                Full: file))
            .OrderBy(item => item.Relative, StringComparer.Ordinal)
            .ToList();
        foreach ((string relative, string full) in ordered)
        {
            if (string.Equals(Path.GetFullPath(full), Path.GetFullPath(projectPath), StringComparison.OrdinalIgnoreCase))
            {
                builder.Append("project\t");
            }
            else
            {
                builder.Append("file\t");
            }
            builder.Append(relative)
                .Append('\t')
                .Append(new FileInfo(full).Length)
                .Append('\t')
                .Append(Sha256File(full))
                .Append('\n');
        }
        HashSet<string> configNames = new(StringComparer.OrdinalIgnoreCase)
        {
            "Directory.Build.props",
            "Directory.Build.targets",
            "Directory.Packages.props",
            "global.json",
            "NuGet.config",
        };
        SortedSet<string> configFiles = new(StringComparer.Ordinal);
        DirectoryInfo? current = new(projectDirectory);
        DirectoryInfo root = new(projectRootDirectory);
        while (current is not null)
        {
            foreach (string name in configNames)
            {
                string candidate = Path.Combine(current.FullName, name);
                if (File.Exists(candidate))
                {
                    configFiles.Add(Path.GetFullPath(candidate));
                }
            }
            if (string.Equals(
                current.FullName.TrimEnd(Path.DirectorySeparatorChar),
                root.FullName.TrimEnd(Path.DirectorySeparatorChar),
                StringComparison.OrdinalIgnoreCase))
            {
                break;
            }
            current = current.Parent;
        }
        foreach (string configFile in configFiles)
        {
            string relative = Path.GetRelativePath(projectRootDirectory, configFile).Replace('\\', '/');
            builder.Append("workspace-config\t")
                .Append(relative)
                .Append('\t')
                .Append(new FileInfo(configFile).Length)
                .Append('\t')
                .Append(Sha256File(configFile))
                .Append('\n');
        }
        return PackageArtifactUtilities.Sha256Hex(Encoding.UTF8.GetBytes(builder.ToString()));
    }

    private static bool IsValidPluginManifest(
        string manifestPath,
        string expectedKey,
        string expectedAssemblyFile)
    {
        if (!File.Exists(manifestPath))
        {
            return false;
        }
        try
        {
            PluginCompileManifest? manifest = JsonSerializer.Deserialize<PluginCompileManifest>(
                File.ReadAllText(manifestPath),
                new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
            return manifest is
            {
                FormatVersion: 1,
                Key: var key,
                AssemblyFile: var assemblyFile,
            }
                && string.Equals(key, expectedKey, StringComparison.Ordinal)
                && string.Equals(assemblyFile, expectedAssemblyFile, StringComparison.Ordinal);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException or JsonException)
        {
            return false;
        }
    }

    private static string ResolveInsideRoot(
        string rootDirectory,
        string relativePath,
        string errorCode,
        string label)
    {
        if (string.IsNullOrWhiteSpace(relativePath) || Path.IsPathRooted(relativePath))
        {
            throw new BuilderException(errorCode, $"{label} path must be a relative path");
        }
        string root = Path.GetFullPath(rootDirectory);
        string full = Path.GetFullPath(Path.Combine(root, relativePath.Replace('/', Path.DirectorySeparatorChar)));
        string relative = Path.GetRelativePath(root, full);
        if (relative == ".."
            || relative.StartsWith(".." + Path.DirectorySeparatorChar, StringComparison.Ordinal)
            || Path.IsPathRooted(relative))
        {
            throw new BuilderException(errorCode, $"{label} path '{relativePath}' escapes the project root");
        }
        return full;
    }

    private static async Task<string> QueryDotnetVersionAsync(
        string workingDirectory,
        BuilderPluginHostOptions options,
        CancellationToken cancellationToken)
    {
        ProcessResult result = await ProcessRunner.RunAsync(
            new ProcessRequest(
                options.DotnetExecutable,
                ["--version"],
                workingDirectory,
                PluginBuildEnvironment(),
                Timeout: options.CommandTimeout),
            cancellationToken).ConfigureAwait(false);
        if (!result.Succeeded)
        {
            string details = result.TimedOut ? "timed out" : FormatProcessOutput(result);
            throw new BuilderException(
                "plugin.dotnet-failed",
                $"failed to query .NET SDK version with '{options.DotnetExecutable}': {details}");
        }
        return result.StandardOutput.Trim();
    }

    private static Dictionary<string, string> PluginBuildEnvironment() => new(StringComparer.Ordinal)
    {
        ["DOTNET_CLI_TELEMETRY_OPTOUT"] = "1",
        ["DOTNET_NOLOGO"] = "1",
        ["DOTNET_SKIP_FIRST_TIME_EXPERIENCE"] = "1",
        ["DOTNET_CLI_DO_NOT_USE_MSBUILD_SERVER"] = "1",
        ["MSBUILDDISABLENODEREUSE"] = "1",
    };

    private static string FormatProcessOutput(ProcessResult result)
    {
        string combined = string.Join(
            "\n",
            new[] { result.StandardOutput, result.StandardError }
                .Where(text => !string.IsNullOrWhiteSpace(text))
                .Select(text => text.Trim()));
        if (combined.Length == 0)
        {
            return result.ExitCode == 0 ? "no output" : $"exit code {result.ExitCode}";
        }
        return combined.Length <= 4096 ? combined : combined[..4096] + "...";
    }

    private static string Sha256File(string path)
    {
        using FileStream stream = File.OpenRead(path);
        return Convert.ToHexString(SHA256.HashData(stream)).ToLowerInvariant();
    }

    private static string SanitizePathSegment(string value)
    {
        StringBuilder builder = new(value.Length);
        foreach (char ch in value)
        {
            builder.Append(char.IsAsciiLetterOrDigit(ch) || ch is '-' or '_' or '.' ? ch : '_');
        }
        string result = builder.ToString();
        return result is "" or "." or ".." ? "plugin" : result;
    }

    private sealed record PluginCompileResult(string AssemblyPath, bool FromCache);

    private sealed record PluginCompileManifest(int FormatVersion, string Key, string AssemblyFile);

    private sealed class PluginLoadContext : AssemblyLoadContext
    {
        private readonly AssemblyDependencyResolver _resolver;
        private readonly string _baseDirectory;

        public PluginLoadContext(string mainAssemblyPath)
            : base($"ResonateBuilderPlugin:{Path.GetFileName(mainAssemblyPath)}", isCollectible: true)
        {
            _resolver = new AssemblyDependencyResolver(mainAssemblyPath);
            _baseDirectory = Path.GetDirectoryName(mainAssemblyPath)
                ?? throw new BuilderException(
                    "plugin.load-failed",
                    $"cannot resolve directory of plugin assembly '{mainAssemblyPath}'");
        }

        public Assembly LoadPluginAssembly(string path)
        {
            // Loading from bytes avoids keeping the plugin cache file locked on Windows.
            using FileStream stream = File.OpenRead(path);
            return LoadFromStream(stream);
        }

        protected override Assembly? Load(AssemblyName assemblyName)
        {
            if (string.IsNullOrEmpty(assemblyName.Name))
            {
                return null;
            }
            if (string.Equals(
                assemblyName.Name,
                typeof(IBuilderPlugin).Assembly.GetName().Name,
                StringComparison.Ordinal)
                || AssemblyLoadContext.Default.Assemblies.Any(loaded =>
                    string.Equals(loaded.GetName().Name, assemblyName.Name, StringComparison.Ordinal)))
            {
                return null;
            }
            string? path = _resolver.ResolveAssemblyToPath(assemblyName);
            if (path is null)
            {
                string candidate = Path.Combine(_baseDirectory, assemblyName.Name + ".dll");
                if (File.Exists(candidate))
                {
                    path = candidate;
                }
            }
            return path is null ? null : LoadPluginAssembly(path);
        }

        protected override nint LoadUnmanagedDll(string unmanagedDllName)
        {
            string? path = _resolver.ResolveUnmanagedDllToPath(unmanagedDllName);
            return path is null ? 0 : LoadUnmanagedDllFromPath(path);
        }
    }
}
