namespace Resonate.Builder;

/// <summary>
/// Pipeline pass that stages an app-local bundle from blackboard config keys
/// and publishes the resulting manifest and summary values.
/// </summary>
public sealed class AppBundlePass : IPass
{
    public const string RuntimePackRootKey = "runtimePackRoot";
    public const string RidKey = "rid";
    public const string TfmKey = "tfm";
    public const string ManagedAppDirectoryKey = "managedAppDirectory";
    public const string DestinationDirectoryKey = "destinationDirectory";
    public const string EntryAssemblyKey = "entryAssembly";
    public const string RuntimeConfigKey = "runtimeConfig";
    public const string ContentDirectoryKey = "contentDirectory";
    public const string OverwriteKey = "overwrite";
    public const string ManifestKey = "appBundleManifest";
    public const string FileCountKey = "appBundleFileCount";
    public const string TotalBytesKey = "appBundleTotalBytes";

    private static readonly HashSet<string> ReadKeys = new(StringComparer.Ordinal)
    {
        RuntimePackRootKey,
        RidKey,
        TfmKey,
        ManagedAppDirectoryKey,
        DestinationDirectoryKey,
        EntryAssemblyKey,
        RuntimeConfigKey,
        ContentDirectoryKey,
        OverwriteKey,
    };

    private static readonly HashSet<string> WriteKeys = new(StringComparer.Ordinal)
    {
        ManifestKey,
        FileCountKey,
        TotalBytesKey,
    };

    public AppBundlePass(string id = "app-bundle-stage", IEnumerable<string>? dependsOn = null)
    {
        if (string.IsNullOrWhiteSpace(id))
        {
            throw new BuilderException("pipeline.invalid-pass", "pass id must not be empty");
        }
        Id = id;
        DependsOn = dependsOn?.ToList() ?? [];
    }

    public string Id { get; }

    public PassScope Scope => PassScope.Global;

    public IReadOnlySet<string> Reads => ReadKeys;

    public IReadOnlySet<string> Writes => WriteKeys;

    public IReadOnlyList<string> DependsOn { get; }

    public ValueTask ExecuteAsync(PassContext context, CancellationToken cancellationToken)
    {
        ArgumentNullException.ThrowIfNull(context);
        cancellationToken.ThrowIfCancellationRequested();
        PassBlackboard blackboard = context.Blackboard;
        AppBundleOptions options = new()
        {
            RuntimePackRoot = blackboard.Get<string>(RuntimePackRootKey),
            Rid = blackboard.Get<string>(RidKey),
            Tfm = blackboard.Get<string>(TfmKey),
            ManagedAppDirectory = blackboard.Get<string>(ManagedAppDirectoryKey),
            DestinationDirectory = blackboard.Get<string>(DestinationDirectoryKey),
            EntryAssembly = blackboard.Get<string>(EntryAssemblyKey),
            RuntimeConfig = OptionalString(blackboard, RuntimeConfigKey),
            ContentDirectory = OptionalString(blackboard, ContentDirectoryKey),
            Overwrite = OptionalBool(blackboard, OverwriteKey, fallback: true),
        };
        AppBundleManifest manifest = AppBundleStager.Stage(options);
        blackboard.Set(ManifestKey, manifest);
        blackboard.Set(FileCountKey, manifest.Files.Count);
        blackboard.Set(TotalBytesKey, manifest.Files.Sum(file => file.Size));
        return ValueTask.CompletedTask;
    }

    private static string? OptionalString(PassBlackboard blackboard, string key)
    {
        if (!blackboard.TryGet<string>(key, out string? value) || string.IsNullOrWhiteSpace(value))
        {
            return null;
        }
        return value;
    }

    private static bool OptionalBool(PassBlackboard blackboard, string key, bool fallback)
    {
        if (!blackboard.TryGet<object>(key, out object? value) || value is null)
        {
            return fallback;
        }
        if (value is bool boolean)
        {
            return boolean;
        }
        if (value is string text && bool.TryParse(text, out bool parsed))
        {
            return parsed;
        }
        throw new BuilderException(
            "bundle.invalid-overwrite",
            $"blackboard key '{key}' must be a boolean or boolean string");
    }
}
