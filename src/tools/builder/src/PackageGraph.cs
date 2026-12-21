namespace Resonate.Builder;

public sealed record PackageManifest(
    string Name,
    string Path,
    IReadOnlyList<string> Dependencies)
{
    /// <summary>Absolute path to the manifest file on disk when loaded from a workspace.</summary>
    public string ManifestPath { get; init; } = string.Empty;

    /// <summary>Optional package description.</summary>
    public string Description { get; init; } = string.Empty;

    /// <summary>Organization-layer build declaration.</summary>
    public PackageBuildSpec? Build { get; init; }

    /// <summary>Cache policy and tracked input patterns.</summary>
    public PackageCacheSpec Cache { get; init; } = PackageCacheSpec.Default;

    /// <summary>Optional explicit artifact filter.</summary>
    public PackageArtifactSpec? Artifacts { get; init; }

    /// <summary>Optional runtime module declaration (required for C# game modules).</summary>
    public PackageModuleSpec? Module { get; init; }
}

public sealed class PackagePlan
{
    internal PackagePlan(IReadOnlyList<IReadOnlyList<string>> waves)
    {
        Waves = waves;
        OrderedNames = waves.SelectMany(wave => wave).ToList();
    }

    public IReadOnlyList<IReadOnlyList<string>> Waves { get; }

    public IReadOnlyList<string> OrderedNames { get; }
}

/// <summary>Package dependency graph producing deterministic build waves.</summary>
public sealed class PackageGraph
{
    private readonly SortedDictionary<string, PackageManifest> _packages = new(StringComparer.Ordinal);

    private PackageGraph()
    {
    }

    public IEnumerable<string> PackageNames => _packages.Keys;

    public static PackageGraph Create(IEnumerable<PackageManifest> packages)
    {
        ArgumentNullException.ThrowIfNull(packages);
        PackageGraph graph = new();
        foreach (PackageManifest manifest in packages)
        {
            ArgumentNullException.ThrowIfNull(manifest);
            if (string.IsNullOrWhiteSpace(manifest.Name) || manifest.Name.Any(char.IsWhiteSpace))
            {
                throw new BuilderException(
                    "package.invalid-name",
                    $"invalid package name '{manifest.Name}'");
            }
            ValidateRelativePath(manifest.Path);
            ArgumentNullException.ThrowIfNull(manifest.Dependencies);
            if (!graph._packages.TryAdd(manifest.Name, manifest))
            {
                throw new BuilderException(
                    "package.duplicate-name",
                    $"package '{manifest.Name}' is declared more than once");
            }
        }
        return graph;
    }

    public PackagePlan CreatePlan()
    {
        Dictionary<string, List<string>> dependents = new(StringComparer.Ordinal);
        Dictionary<string, int> indegree = new(StringComparer.Ordinal);
        foreach (string name in _packages.Keys)
        {
            dependents[name] = [];
            indegree[name] = 0;
        }
        foreach (PackageManifest manifest in _packages.Values)
        {
            HashSet<string> seen = new(StringComparer.Ordinal);
            foreach (string dependency in manifest.Dependencies)
            {
                if (!seen.Add(dependency))
                {
                    continue;
                }
                if (!_packages.ContainsKey(dependency))
                {
                    throw new BuilderException(
                        "package.unknown-dependency",
                        $"package '{manifest.Name}' depends on unknown package '{dependency}'");
                }
                if (string.Equals(dependency, manifest.Name, StringComparison.Ordinal))
                {
                    throw new BuilderException(
                        "package.cycle",
                        $"package '{manifest.Name}' depends on itself");
                }
                dependents[dependency].Add(manifest.Name);
                indegree[manifest.Name]++;
            }
        }

        List<IReadOnlyList<string>> waves = [];
        SortedSet<string> ready = new(StringComparer.Ordinal);
        foreach ((string name, int degree) in indegree)
        {
            if (degree == 0)
            {
                ready.Add(name);
            }
        }
        int processed = 0;
        while (ready.Count > 0)
        {
            List<string> wave = ready.Take(ready.Count).ToList();
            waves.Add(wave);
            SortedSet<string> next = new(StringComparer.Ordinal);
            foreach (string name in wave)
            {
                processed++;
                foreach (string dependent in dependents[name])
                {
                    indegree[dependent]--;
                    if (indegree[dependent] == 0)
                    {
                        next.Add(dependent);
                    }
                }
            }
            ready = next;
        }
        if (processed != _packages.Count)
        {
            throw new BuilderException("package.cycle", "package dependency graph contains a cycle");
        }
        return new PackagePlan(waves);
    }

    internal static void ValidateRelativePath(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || System.IO.Path.IsPathRooted(path))
        {
            throw new BuilderException("package.invalid-path", $"package path '{path}' must be relative");
        }
        string normalized = path.Replace('\\', '/');
        if (normalized == ".")
        {
            return;
        }
        foreach (string segment in normalized.Split('/'))
        {
            if (segment.Length == 0 || segment == ".." || segment == ".")
            {
                throw new BuilderException(
                    "package.invalid-path",
                    $"package path '{path}' contains an invalid segment");
            }
        }
    }
}
