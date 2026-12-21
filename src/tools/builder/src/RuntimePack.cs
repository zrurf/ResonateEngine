namespace Resonate.Builder;

/// <summary>
/// Stages an extracted <c>Microsoft.NETCore.App.Runtime.&lt;rid&gt;</c> runtime pack
/// into the flattened app-local layout expected by the CoreCLR host.
/// </summary>
public static class RuntimePackStager
{
    /// <summary>
    /// Copy native and managed runtime files from a runtime pack package root
    /// into <paramref name="destinationDirectory"/> and return the copied file
    /// names in deterministic order.
    /// </summary>
    public static IReadOnlyList<string> Stage(
        string runtimePackRoot,
        string rid,
        string tfm,
        string destinationDirectory,
        bool overwrite = true)
    {
        if (string.IsNullOrWhiteSpace(runtimePackRoot))
        {
            throw new BuilderException("runtime.invalid-pack-root", "runtime pack root must not be empty");
        }
        if (string.IsNullOrWhiteSpace(rid))
        {
            throw new BuilderException("runtime.invalid-rid", "runtime identifier must not be empty");
        }
        if (string.IsNullOrWhiteSpace(tfm))
        {
            throw new BuilderException("runtime.invalid-tfm", "target framework must not be empty");
        }
        if (string.IsNullOrWhiteSpace(destinationDirectory))
        {
            throw new BuilderException("runtime.invalid-destination", "destination directory must not be empty");
        }

        ValidatePathSegment(rid, "runtime.invalid-rid", "runtime identifier");
        ValidatePathSegment(tfm, "runtime.invalid-tfm", "target framework");
        string packRoot = Path.GetFullPath(runtimePackRoot);
        string ridRoot = Path.Combine(packRoot, "runtimes", rid);
        string nativeDirectory = Path.Combine(ridRoot, "native");
        string managedDirectory = Path.Combine(ridRoot, "lib", tfm);
        if (!Directory.Exists(nativeDirectory))
        {
            throw new BuilderException(
                "runtime.pack-missing-native",
                $"runtime pack '{runtimePackRoot}' has no native directory for '{rid}'");
        }
        if (!Directory.Exists(managedDirectory))
        {
            throw new BuilderException(
                "runtime.pack-missing-managed",
                $"runtime pack '{runtimePackRoot}' has no managed directory for '{rid}'/{tfm}");
        }

        string destination = Path.GetFullPath(destinationDirectory);
        Directory.CreateDirectory(destination);
        List<string> copied = [];
        CopyDirectory(nativeDirectory, destination, overwrite, copied);
        CopyDirectory(managedDirectory, destination, overwrite, copied);
        copied.Sort(StringComparer.Ordinal);
        return copied;
    }

    /// <summary>
    /// Verify that a flattened bundle directory contains the minimum CoreCLR
    /// native files for the given runtime identifier.
    /// </summary>
    public static void ValidateBundledRuntime(string directory, string rid)
    {
        if (string.IsNullOrWhiteSpace(directory))
        {
            throw new BuilderException("runtime.invalid-bundle", "bundle directory must not be empty");
        }
        if (string.IsNullOrWhiteSpace(rid))
        {
            throw new BuilderException("runtime.invalid-rid", "runtime identifier must not be empty");
        }
        foreach (string file in RequiredNativeFiles(rid))
        {
            string path = Path.Combine(directory, file);
            if (!File.Exists(path))
            {
                throw new BuilderException(
                    "runtime.bundle-incomplete",
                    $"bundled runtime '{directory}' is missing required file '{file}'");
            }
        }
    }

    private static void CopyDirectory(
        string sourceDirectory,
        string destinationDirectory,
        bool overwrite,
        List<string> copied)
    {
        IEnumerable<string> files = Directory
            .EnumerateFiles(sourceDirectory, "*", SearchOption.TopDirectoryOnly)
            .OrderBy(path => Path.GetFileName(path), StringComparer.Ordinal);
        foreach (string source in files)
        {
            string fileName = Path.GetFileName(source);
            File.Copy(source, Path.Combine(destinationDirectory, fileName), overwrite);
            copied.Add(fileName);
        }
    }

    private static void ValidatePathSegment(string value, string code, string label)
    {
        if (string.IsNullOrWhiteSpace(value) || value == "." || value == ".." ||
            value.Contains('/') || value.Contains('\\') || value.Contains(':') || Path.IsPathRooted(value))
        {
            throw new BuilderException(code, $"{label} '{value}' must be a single safe path segment");
        }
    }

    private static string[] RequiredNativeFiles(string rid)
    {
        if (rid.StartsWith("win", StringComparison.OrdinalIgnoreCase))
        {
            return ["hostfxr.dll", "hostpolicy.dll", "coreclr.dll", "clrjit.dll"];
        }
        if (rid.StartsWith("osx", StringComparison.OrdinalIgnoreCase))
        {
            return ["libhostfxr.dylib", "libhostpolicy.dylib", "libcoreclr.dylib", "libclrjit.dylib"];
        }
        return ["libhostfxr.so", "libhostpolicy.so", "libcoreclr.so", "libclrjit.so"];
    }
}
