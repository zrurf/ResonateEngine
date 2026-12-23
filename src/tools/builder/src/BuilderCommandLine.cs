using System.CommandLine;
using System.CommandLine.Invocation;

namespace Resonate.Builder;

internal sealed record CommandLineOptions(
    string Project,
    bool Json,
    bool Events,
    PackageBuildOptions? BuildOptions);

internal sealed record CacheCommandLine(
    string Action,
    string Project,
    string? CacheDirectory,
    string? NamespacePath,
    long? MaxBytes,
    TimeSpan? MaxAge,
    bool Json,
    bool Events);

internal sealed record BundleCommandLine(
    string Action,
    string? Directory,
    string? RuntimePack,
    string? Managed,
    string? Destination,
    string? Rid,
    string? Tfm,
    string? Entry,
    string? RuntimeConfig,
    string? Content,
    bool Overwrite,
    bool Json,
    bool Events);

internal sealed record DepsCommandLine(
    string Action,
    string Project,
    bool Force,
    bool Json,
    bool Events);

internal sealed record AssetCookCommandLine(
    string Project,
    string Manifest,
    string? OutputDirectory,
    string? CacheDirectory,
    string? ContentDirectory,
    string? CatalogPath,
    bool NoCache,
    string? Worker,
    string? Timeout,
    bool Json,
    bool Events);

internal sealed record AssetCookBatchCommandLine(
    string Project,
    IReadOnlyList<string> Manifests,
    string? OutputDirectory,
    string? CacheDirectory,
    string? ContentDirectory,
    bool NoCache,
    string? Worker,
    string? Timeout,
    bool Json,
    bool Events);

internal sealed record AssetEmbedCommandLine(
    string Project,
    IReadOnlyList<string> Manifests,
    IReadOnlyList<string> Jobs,
    string? OutputDirectory,
    string? ContentDirectory,
    string? Worker,
    string? Timeout,
    bool Json,
    bool Events);

/// <summary>
/// System.CommandLine command tree for the Builder CLI. Help, version,
/// option aliases, recursive common options, required options, and parse
/// diagnostics are handled by the library; command execution stays in
/// <see cref="BuilderCli"/>.
/// </summary>
internal sealed class BuilderCommandLine
{
    private readonly RootCommand _root;
    private readonly Option<bool> _json;
    private readonly Option<bool> _events;
    private readonly Option<string> _checkProject;
    private readonly Option<string?> _checkPlatform;
    private readonly Option<string?> _checkArchitecture;
    private readonly BuildOptionSet _planOptions;
    private readonly BuildOptionSet _buildOptions;
    private readonly Dictionary<string, CacheOptionSet> _cacheOptions = new(StringComparer.Ordinal);
    private readonly BundleVerifyOptionSet _bundleVerifyOptions;
    private readonly BundleStageOptionSet _bundleStageOptions;
    private readonly Option<string> _depsProject;
    private readonly Option<bool> _depsForce;
    private readonly Option<string> _assetCookProject;
    private readonly Option<string> _assetCookManifest;
    private readonly Option<string?> _assetCookOutput;
    private readonly Option<string?> _assetCookCache;
    private readonly Option<string?> _assetCookContent;
    private readonly Option<string?> _assetCookCatalog;
    private readonly Option<bool> _assetCookNoCache;
    private readonly Option<string?> _assetCookWorker;
    private readonly Option<string?> _assetCookTimeout;
    private readonly Option<string> _assetCookAllProject;
    private readonly Option<string[]?> _assetCookAllManifests;
    private readonly Option<string?> _assetCookAllOutput;
    private readonly Option<string?> _assetCookAllCache;
    private readonly Option<string?> _assetCookAllContent;
    private readonly Option<bool> _assetCookAllNoCache;
    private readonly Option<string?> _assetCookAllWorker;
    private readonly Option<string?> _assetCookAllTimeout;
    private readonly Option<string> _assetEmbedProject;
    private readonly Option<string[]?> _assetEmbedManifests;
    private readonly Option<string[]?> _assetEmbedJobs;
    private readonly Option<string?> _assetEmbedOutput;
    private readonly Option<string?> _assetEmbedContent;
    private readonly Option<string?> _assetEmbedWorker;
    private readonly Option<string?> _assetEmbedTimeout;

    public BuilderCommandLine()
    {
        _root = new RootCommand("resonate-builder - Resonate Engine build orchestrator")
        {
            HelpName = "resonate-builder",
        };
        VersionOption version = _root.Options.OfType<VersionOption>().Single();
        version.Action = new FixedTextAction(BuilderCli.CliVersion);

        _json = new Option<bool>("--json")
        {
            Description = "Emit machine-readable JSON on stdout",
            Recursive = true,
        };
        _events = new Option<bool>("--events")
        {
            Description = "Emit JSON-line subprocess protocol events on stdout",
            Recursive = true,
        };
        _root.Options.Add(_json);
        _root.Options.Add(_events);

        Command check = new("check", "Validate project manifests and package graph");
        _checkProject = CreateProjectOption();
        _checkPlatform = new("--platform")
        {
            Description = "Target platform override used for module filtering",
        };
        _checkArchitecture = new("--architecture")
        {
            Description = "Target architecture override used for module filtering",
        };
        check.Options.Add(_checkProject);
        check.Options.Add(_checkPlatform);
        check.Options.Add(_checkArchitecture);
        _root.Subcommands.Add(check);

        Command plan = new("plan", "Plan package builds and cache predictions");
        _planOptions = AddBuildOptions(plan);
        _root.Subcommands.Add(plan);

        Command build = new("build", "Build project packages");
        _buildOptions = AddBuildOptions(build);
        _root.Subcommands.Add(build);

        Command cache = new("cache", "Inspect and maintain caches");
        Command stats = new("stats", "Show cache statistics");
        _cacheOptions.Add("stats", AddCacheOptions(stats, includePruneOptions: false));
        cache.Subcommands.Add(stats);
        Command prune = new("prune", "Remove cache entries by age or size");
        _cacheOptions.Add("prune", AddCacheOptions(prune, includePruneOptions: true));
        cache.Subcommands.Add(prune);
        Command clear = new("clear", "Remove all cache entries");
        _cacheOptions.Add("clear", AddCacheOptions(clear, includePruneOptions: false));
        cache.Subcommands.Add(clear);
        _root.Subcommands.Add(cache);

        Command bundle = new("bundle", "Verify or stage an application bundle");
        Command verify = new("verify", "Verify an application bundle");
        _bundleVerifyOptions = AddBundleVerifyOptions(verify);
        bundle.Subcommands.Add(verify);
        Command stage = new("stage", "Stage an application bundle");
        _bundleStageOptions = AddBundleStageOptions(stage);
        bundle.Subcommands.Add(stage);
        _root.Subcommands.Add(bundle);

        Command deps = new("deps", "Fetch pinned third-party source checkouts");
        Command fetch = new("fetch", "Fetch pinned third-party sources into .build/third_party");
        _depsProject = CreateProjectOption();
        _depsForce = new Option<bool>("--force")
        {
            Description = "Re-fetch checkouts even when the cached marker matches",
        };
        fetch.Options.Add(_depsProject);
        fetch.Options.Add(_depsForce);
        deps.Subcommands.Add(fetch);
        _root.Subcommands.Add(deps);

        Command assets = new("assets", "Cook project assets into .rasset artifacts");
        Command cook = new("cook", "Cook asset manifest jobs with the unified asset cook worker");
        _assetCookProject = CreateProjectOption();
        _assetCookManifest = new("--manifest")
        {
            Description = "Asset cook manifest JSON path relative to the project root",
            Required = true,
        };
        _assetCookOutput = new("--out")
        {
            Description = "Cooked output directory (default: .build/cooked)",
        };
        _assetCookCache = new("--cache-dir")
        {
            Description = "Cooked asset cache directory",
        };
        _assetCookContent = new("--content-dir")
        {
            Description = "Content root directory containing blobs/ (default: <out>/content)",
        };
        _assetCookCatalog = new("--catalog")
        {
            Description = "Explicit catalog output path (default: <content-dir>/<manifest-stem>.rscat)",
        };
        _assetCookNoCache = new("--no-cache")
        {
            Description = "Disable cooked asset cache reads and writes",
        };
        _assetCookWorker = new("--worker")
        {
            Description = "resonate-cook worker executable path",
        };
        _assetCookTimeout = new("--timeout")
        {
            Description = "Worker command timeout in seconds",
        };
        cook.Options.Add(_assetCookProject);
        cook.Options.Add(_assetCookManifest);
        cook.Options.Add(_assetCookOutput);
        cook.Options.Add(_assetCookCache);
        cook.Options.Add(_assetCookContent);
        cook.Options.Add(_assetCookCatalog);
        cook.Options.Add(_assetCookNoCache);
        cook.Options.Add(_assetCookWorker);
        cook.Options.Add(_assetCookTimeout);
        assets.Subcommands.Add(cook);

        Command cookAll = new(
            "cook-all",
            "Cook every asset manifest discovered under assets/ into one shared content root");
        _assetCookAllProject = CreateProjectOption();
        _assetCookAllManifests = new("--manifest")
        {
            Description = "Restrict cooking to these manifest paths (repeatable)",
        };
        _assetCookAllOutput = new("--out")
        {
            Description = "Cooked output directory (default: .build/cooked)",
        };
        _assetCookAllCache = new("--cache-dir")
        {
            Description = "Cooked asset cache directory",
        };
        _assetCookAllContent = new("--content-dir")
        {
            Description = "Content and blob root shared by every catalog (default: <out>/content)",
        };
        _assetCookAllNoCache = new("--no-cache")
        {
            Description = "Disable cooked asset cache reads and writes",
        };
        _assetCookAllWorker = new("--worker")
        {
            Description = "resonate-cook worker executable path",
        };
        _assetCookAllTimeout = new("--timeout")
        {
            Description = "Worker command timeout in seconds",
        };
        cookAll.Options.Add(_assetCookAllProject);
        cookAll.Options.Add(_assetCookAllManifests);
        cookAll.Options.Add(_assetCookAllOutput);
        cookAll.Options.Add(_assetCookAllCache);
        cookAll.Options.Add(_assetCookAllContent);
        cookAll.Options.Add(_assetCookAllNoCache);
        cookAll.Options.Add(_assetCookAllWorker);
        cookAll.Options.Add(_assetCookAllTimeout);
        assets.Subcommands.Add(cookAll);

        Command embed = new(
            "embed",
            "Cook the minimal built-in fallback subset (jobs marked \"embedded\": true)");
        _assetEmbedProject = CreateProjectOption();
        _assetEmbedManifests = new("--manifest")
        {
            Description = "Restrict cooking to these manifest paths (repeatable)",
        };
        _assetEmbedJobs = new("--job")
        {
            Description = "Explicit job ids to embed instead of manifest \"embedded\" flags (repeatable)",
        };
        _assetEmbedOutput = new("--out")
        {
            Description = "Embedded content output directory (default: .build/embedded)",
        };
        _assetEmbedContent = new("--content-dir")
        {
            Description = "Content and blob root (default: <out>/content)",
        };
        _assetEmbedWorker = new("--worker")
        {
            Description = "resonate-cook worker executable path",
        };
        _assetEmbedTimeout = new("--timeout")
        {
            Description = "Worker command timeout in seconds",
        };
        embed.Options.Add(_assetEmbedProject);
        embed.Options.Add(_assetEmbedManifests);
        embed.Options.Add(_assetEmbedJobs);
        embed.Options.Add(_assetEmbedOutput);
        embed.Options.Add(_assetEmbedContent);
        embed.Options.Add(_assetEmbedWorker);
        embed.Options.Add(_assetEmbedTimeout);
        assets.Subcommands.Add(embed);
        _root.Subcommands.Add(assets);

        Command versionCommand = new("version", "Show Builder version");
        versionCommand.SetAction((Func<ParseResult, int>)(parseResult =>
        {
            parseResult.InvocationConfiguration.Output.WriteLine(BuilderCli.CliVersion);
            return BuilderCli.ExitSuccess;
        }));
        _root.Subcommands.Add(versionCommand);
    }

    public ParseResult Parse(string[] args)
    {
        return _root.Parse(args);
    }

    public CommandLineOptions GetCheckCommand(ParseResult parseResult)
    {
        string? platform = parseResult.GetValue(_checkPlatform);
        string? architecture = parseResult.GetValue(_checkArchitecture);
        PackageBuildOptions? buildOptions = platform is null && architecture is null
            ? null
            : new PackageBuildOptions
            {
                Platform = platform,
                Architecture = architecture,
            };
        return new CommandLineOptions(
            parseResult.GetValue(_checkProject) ?? ".",
            JsonEnabled(parseResult),
            EventsEnabled(parseResult),
            buildOptions);
    }

    public CommandLineOptions GetPlanCommand(ParseResult parseResult)
    {
        return GetBuildCommand(parseResult, _planOptions);
    }

    public CommandLineOptions GetBuildCommand(ParseResult parseResult)
    {
        return GetBuildCommand(parseResult, _buildOptions);
    }

    public DepsCommandLine GetDepsCommand(ParseResult parseResult, string action)
    {
        return new DepsCommandLine(
            action,
            parseResult.GetValue(_depsProject) ?? ".",
            parseResult.GetValue(_depsForce),
            JsonEnabled(parseResult),
            EventsEnabled(parseResult));
    }

    public AssetCookCommandLine GetAssetCookCommand(ParseResult parseResult)
    {
        return new AssetCookCommandLine(
            parseResult.GetValue(_assetCookProject) ?? ".",
            parseResult.GetValue(_assetCookManifest) ?? string.Empty,
            parseResult.GetValue(_assetCookOutput),
            parseResult.GetValue(_assetCookCache),
            parseResult.GetValue(_assetCookContent),
            parseResult.GetValue(_assetCookCatalog),
            parseResult.GetValue(_assetCookNoCache),
            parseResult.GetValue(_assetCookWorker),
            parseResult.GetValue(_assetCookTimeout),
            JsonEnabled(parseResult),
            EventsEnabled(parseResult));
    }

    public AssetCookBatchCommandLine GetAssetCookAllCommand(ParseResult parseResult)
    {
        return new AssetCookBatchCommandLine(
            parseResult.GetValue(_assetCookAllProject) ?? ".",
            parseResult.GetValue(_assetCookAllManifests) ?? [],
            parseResult.GetValue(_assetCookAllOutput),
            parseResult.GetValue(_assetCookAllCache),
            parseResult.GetValue(_assetCookAllContent),
            parseResult.GetValue(_assetCookAllNoCache),
            parseResult.GetValue(_assetCookAllWorker),
            parseResult.GetValue(_assetCookAllTimeout),
            JsonEnabled(parseResult),
            EventsEnabled(parseResult));
    }

    public AssetEmbedCommandLine GetAssetEmbedCommand(ParseResult parseResult)
    {
        return new AssetEmbedCommandLine(
            parseResult.GetValue(_assetEmbedProject) ?? ".",
            parseResult.GetValue(_assetEmbedManifests) ?? [],
            parseResult.GetValue(_assetEmbedJobs) ?? [],
            parseResult.GetValue(_assetEmbedOutput),
            parseResult.GetValue(_assetEmbedContent),
            parseResult.GetValue(_assetEmbedWorker),
            parseResult.GetValue(_assetEmbedTimeout),
            JsonEnabled(parseResult),
            EventsEnabled(parseResult));
    }

    public CacheCommandLine GetCacheCommand(ParseResult parseResult, string action)
    {
        CacheOptionSet options = _cacheOptions[action];
        string? maxBytesText = options.MaxBytes is null ? null : parseResult.GetValue(options.MaxBytes);
        string? maxAgeText = options.MaxAgeDays is null ? null : parseResult.GetValue(options.MaxAgeDays);
        return new CacheCommandLine(
            action,
            parseResult.GetValue(options.Project) ?? ".",
            parseResult.GetValue(options.CacheDirectory),
            parseResult.GetValue(options.NamespacePath),
            maxBytesText is null ? null : ParseNonNegativeLong(maxBytesText, "--max-bytes"),
            maxAgeText is null ? null : ParseNonNegativeDays(maxAgeText, "--max-age-days"),
            JsonEnabled(parseResult),
            EventsEnabled(parseResult));
    }

    public BundleCommandLine GetBundleCommand(ParseResult parseResult, string action)
    {
        bool json = JsonEnabled(parseResult);
        bool events = EventsEnabled(parseResult);
        if (action == "verify")
        {
            return new BundleCommandLine(
                action,
                parseResult.GetValue(_bundleVerifyOptions.Directory),
                null,
                null,
                null,
                null,
                null,
                null,
                null,
                null,
                true,
                json,
                events);
        }
        return new BundleCommandLine(
            action,
            null,
            parseResult.GetValue(_bundleStageOptions.RuntimePack),
            parseResult.GetValue(_bundleStageOptions.Managed),
            parseResult.GetValue(_bundleStageOptions.Destination),
            parseResult.GetValue(_bundleStageOptions.Rid),
            parseResult.GetValue(_bundleStageOptions.Tfm),
            parseResult.GetValue(_bundleStageOptions.Entry),
            parseResult.GetValue(_bundleStageOptions.RuntimeConfig),
            parseResult.GetValue(_bundleStageOptions.Content),
            !parseResult.GetValue(_bundleStageOptions.NoOverwrite),
            json,
            events);
    }

    private bool JsonEnabled(ParseResult parseResult) => parseResult.GetValue(_json);

    private bool EventsEnabled(ParseResult parseResult) => parseResult.GetValue(_events);

    private CommandLineOptions GetBuildCommand(ParseResult parseResult, BuildOptionSet options)
    {
        PackageBuildOptions buildOptions = new();
        string? profile = parseResult.GetValue(options.Profile);
        if (profile is not null)
        {
            buildOptions = buildOptions with { Profile = profile };
        }
        string? configuration = parseResult.GetValue(options.Configuration);
        if (configuration is not null)
        {
            buildOptions = buildOptions with { Configuration = configuration };
        }
        string? targetFramework = parseResult.GetValue(options.TargetFramework);
        if (targetFramework is not null)
        {
            buildOptions = buildOptions with { TargetFramework = targetFramework };
        }
        string? runtime = parseResult.GetValue(options.Runtime);
        if (runtime is not null)
        {
            buildOptions = buildOptions with { Runtime = runtime };
        }
        string? platform = parseResult.GetValue(options.Platform);
        if (platform is not null)
        {
            buildOptions = buildOptions with { Platform = platform };
        }
        string? architecture = parseResult.GetValue(options.Architecture);
        if (architecture is not null)
        {
            buildOptions = buildOptions with { Architecture = architecture };
        }
        string? cacheDirectory = parseResult.GetValue(options.CacheDirectory);
        if (cacheDirectory is not null)
        {
            buildOptions = buildOptions with { CacheDirectory = cacheDirectory };
        }
        string? generatedDirectory = parseResult.GetValue(options.GeneratedDirectory);
        if (generatedDirectory is not null)
        {
            buildOptions = buildOptions with { GeneratedDirectory = generatedDirectory };
        }
        if (parseResult.GetValue(options.NoCache))
        {
            buildOptions = buildOptions with { EnableCache = false };
        }
        string? maxParallel = parseResult.GetValue(options.MaxParallel);
        if (maxParallel is not null)
        {
            buildOptions = buildOptions with
            {
                MaxParallelism = ParsePositiveInt(maxParallel, "--max-parallel"),
            };
        }
        string? dotnet = parseResult.GetValue(options.Dotnet);
        if (dotnet is not null)
        {
            buildOptions = buildOptions with { DotnetExecutable = dotnet };
        }
        string? cargo = parseResult.GetValue(options.Cargo);
        if (cargo is not null)
        {
            buildOptions = buildOptions with { CargoExecutable = cargo };
        }
        string? rustc = parseResult.GetValue(options.Rustc);
        if (rustc is not null)
        {
            buildOptions = buildOptions with { RustcExecutable = rustc };
        }
        string? timeout = parseResult.GetValue(options.Timeout);
        if (timeout is not null)
        {
            buildOptions = buildOptions with
            {
                CommandTimeout = TimeSpan.FromSeconds(ParsePositiveInt(timeout, "--timeout")),
            };
        }
        return new CommandLineOptions(
            parseResult.GetValue(options.Project) ?? ".",
            JsonEnabled(parseResult),
            EventsEnabled(parseResult),
            buildOptions);
    }

    private static Option<string> CreateProjectOption()
    {
        return new Option<string>("--project", "-p")
        {
            Description = "Project root or resonate.toml path (default: .)",
            DefaultValueFactory = _ => ".",
        };
    }

    private static BuildOptionSet AddBuildOptions(Command command)
    {
        Option<string> project = CreateProjectOption();
        Option<string?> profile = new("--profile") { Description = "Build profile override" };
        Option<string?> configuration = new("--configuration") { Description = "Build configuration override" };
        Option<string?> targetFramework = new("--target-framework") { Description = "Target framework override" };
        Option<string?> runtime = new("--runtime") { Description = ".NET runtime identifier override" };
        Option<string?> platform = new("--platform") { Description = "Target platform override" };
        Option<string?> architecture = new("--architecture") { Description = "Target architecture override" };
        Option<string?> cacheDirectory = new("--cache-dir") { Description = "Artifact cache directory" };
        Option<string?> generatedDirectory = new("--gen-dir") { Description = "Generated output directory" };
        Option<bool> noCache = new("--no-cache") { Description = "Disable artifact cache reads and writes" };
        Option<string?> maxParallel = new("--max-parallel") { Description = "Maximum concurrent package builds" };
        Option<string?> dotnet = new("--dotnet") { Description = "dotnet executable used for C# builds" };
        Option<string?> cargo = new("--cargo") { Description = "cargo executable used for Rust builds" };
        Option<string?> rustc = new("--rustc") { Description = "rustc executable used for Rust version queries" };
        Option<string?> timeout = new("--timeout") { Description = "External command timeout in seconds" };
        command.Options.Add(project);
        command.Options.Add(profile);
        command.Options.Add(configuration);
        command.Options.Add(targetFramework);
        command.Options.Add(runtime);
        command.Options.Add(platform);
        command.Options.Add(architecture);
        command.Options.Add(cacheDirectory);
        command.Options.Add(generatedDirectory);
        command.Options.Add(noCache);
        command.Options.Add(maxParallel);
        command.Options.Add(dotnet);
        command.Options.Add(cargo);
        command.Options.Add(rustc);
        command.Options.Add(timeout);
        return new BuildOptionSet(
            project,
            profile,
            configuration,
            targetFramework,
            runtime,
            platform,
            architecture,
            cacheDirectory,
            generatedDirectory,
            noCache,
            maxParallel,
            dotnet,
            cargo,
            rustc,
            timeout);
    }

    private static CacheOptionSet AddCacheOptions(Command command, bool includePruneOptions)
    {
        Option<string> project = CreateProjectOption();
        Option<string?> cacheDirectory = new("--cache-dir") { Description = "Artifact cache directory" };
        Option<string?> namespacePath = new("--namespace") { Description = "Cache namespace path or cache:// URI" };
        command.Options.Add(project);
        command.Options.Add(cacheDirectory);
        command.Options.Add(namespacePath);
        Option<string?>? maxBytes = null;
        Option<string?>? maxAgeDays = null;
        if (includePruneOptions)
        {
            maxBytes = new Option<string?>("--max-bytes") { Description = "Maximum cache size in bytes" };
            maxAgeDays = new Option<string?>("--max-age-days") { Description = "Maximum cache entry age in days" };
            command.Options.Add(maxBytes);
            command.Options.Add(maxAgeDays);
        }
        return new CacheOptionSet(project, cacheDirectory, namespacePath, maxBytes, maxAgeDays);
    }

    private static BundleVerifyOptionSet AddBundleVerifyOptions(Command command)
    {
        Option<string> directory = new("--directory", "-d")
        {
            Description = "Bundle directory to verify",
            Required = true,
        };
        command.Options.Add(directory);
        return new BundleVerifyOptionSet(directory);
    }

    private static BundleStageOptionSet AddBundleStageOptions(Command command)
    {
        Option<string> runtimePack = new("--runtime-pack")
        {
            Description = "Runtime pack directory",
            Required = true,
        };
        Option<string> managed = new("--managed")
        {
            Description = "Managed application directory",
            Required = true,
        };
        Option<string> destination = new("--destination", "-d")
        {
            Description = "Destination bundle directory",
            Required = true,
        };
        Option<string> rid = new("--rid")
        {
            Description = "Runtime identifier",
            Required = true,
        };
        Option<string> tfm = new("--tfm")
        {
            Description = "Target framework moniker",
            Required = true,
        };
        Option<string> entry = new("--entry")
        {
            Description = "Entry assembly file name",
            Required = true,
        };
        Option<string?> runtimeConfig = new("--runtime-config") { Description = "Runtime config file name override" };
        Option<string?> content = new("--content") { Description = "Optional content directory" };
        Option<bool> noOverwrite = new("--no-overwrite") { Description = "Fail if destination already exists" };
        command.Options.Add(runtimePack);
        command.Options.Add(managed);
        command.Options.Add(destination);
        command.Options.Add(rid);
        command.Options.Add(tfm);
        command.Options.Add(entry);
        command.Options.Add(runtimeConfig);
        command.Options.Add(content);
        command.Options.Add(noOverwrite);
        return new BundleStageOptionSet(
            runtimePack,
            managed,
            destination,
            rid,
            tfm,
            entry,
            runtimeConfig,
            content,
            noOverwrite);
    }

    private static int ParsePositiveInt(string value, string option)
    {
        if (!int.TryParse(
            value,
            System.Globalization.NumberStyles.None,
            System.Globalization.CultureInfo.InvariantCulture,
            out int parsed)
            || parsed <= 0)
        {
            throw new BuilderCli.CliUsageException(
                $"option '{option}' requires a positive integer, got '{value}'");
        }
        return parsed;
    }

    private static long ParseNonNegativeLong(string value, string option)
    {
        if (!long.TryParse(
            value,
            System.Globalization.NumberStyles.None,
            System.Globalization.CultureInfo.InvariantCulture,
            out long parsed)
            || parsed < 0)
        {
            throw new BuilderCli.CliUsageException(
                $"option '{option}' requires a non-negative integer, got '{value}'");
        }
        return parsed;
    }

    private static TimeSpan ParseNonNegativeDays(string value, string option)
    {
        if (!double.TryParse(
            value,
            System.Globalization.NumberStyles.Float,
            System.Globalization.CultureInfo.InvariantCulture,
            out double days)
            || !double.IsFinite(days)
            || days < 0
            || days > 365000)
        {
            throw new BuilderCli.CliUsageException(
                $"option '{option}' requires a non-negative day count, got '{value}'");
        }
        return TimeSpan.FromDays(days);
    }

    private sealed record BuildOptionSet(
        Option<string> Project,
        Option<string?> Profile,
        Option<string?> Configuration,
        Option<string?> TargetFramework,
        Option<string?> Runtime,
        Option<string?> Platform,
        Option<string?> Architecture,
        Option<string?> CacheDirectory,
        Option<string?> GeneratedDirectory,
        Option<bool> NoCache,
        Option<string?> MaxParallel,
        Option<string?> Dotnet,
        Option<string?> Cargo,
        Option<string?> Rustc,
        Option<string?> Timeout);

    private sealed record CacheOptionSet(
        Option<string> Project,
        Option<string?> CacheDirectory,
        Option<string?> NamespacePath,
        Option<string?>? MaxBytes,
        Option<string?>? MaxAgeDays);

    private sealed record BundleVerifyOptionSet(Option<string> Directory);

    private sealed record BundleStageOptionSet(
        Option<string> RuntimePack,
        Option<string> Managed,
        Option<string> Destination,
        Option<string> Rid,
        Option<string> Tfm,
        Option<string> Entry,
        Option<string?> RuntimeConfig,
        Option<string?> Content,
        Option<bool> NoOverwrite);

    private sealed class FixedTextAction(string text) : SynchronousCommandLineAction
    {
        public override int Invoke(ParseResult parseResult)
        {
            parseResult.InvocationConfiguration.Output.WriteLine(text);
            return BuilderCli.ExitSuccess;
        }
    }
}
