using System.Reflection;
using System.Runtime.Loader;
using Resonate.Contracts;

namespace Resonate.GameAssembly;

/// <summary>Collectible load context sharing the default Contracts assembly identity.</summary>
internal sealed class UpdateUnitLoadContext : AssemblyLoadContext
{
    private readonly string _directory;

    public UpdateUnitLoadContext(string name, string assemblyPath)
        : base(name, isCollectible: true)
    {
        _directory = Path.GetDirectoryName(assemblyPath)
            ?? throw new ArgumentException("assembly path has no directory", nameof(assemblyPath));
    }

    protected override Assembly? Load(AssemblyName assemblyName)
    {
        Assembly contracts = typeof(IManagedUpdateUnit).Assembly;
        if (string.Equals(
                assemblyName.Name,
                contracts.GetName().Name,
                StringComparison.Ordinal))
        {
            return contracts;
        }
        if (assemblyName.Name is null)
        {
            return null;
        }
        string candidate = Path.Combine(_directory, assemblyName.Name + ".dll");
        return File.Exists(candidate) ? LoadFromAssemblyPath(candidate) : null;
    }
}

internal sealed record LoadedUpdateUnit(UpdateUnitLoadContext Context, IManagedUpdateUnit Unit);

/// <summary>Loads/unloads differential update-unit assemblies in collectible ALCs.</summary>
public static class UpdateUnitLoader
{
    private static readonly object Gate = new();
    private static readonly Dictionary<ulong, LoadedUpdateUnit> Loaded = new();

    public static void Load(ulong unitId, string assemblyPath, string? typeName)
    {
        string fullPath = Path.GetFullPath(assemblyPath);
        if (!File.Exists(fullPath))
        {
            throw new FileNotFoundException("update-unit assembly not found", fullPath);
        }
        UpdateUnitLoadContext context = new($"resonate.update-unit.{unitId}.{Guid.NewGuid():N}", fullPath);
        try
        {
            Assembly assembly = context.LoadFromAssemblyPath(fullPath);
            Type? type = string.IsNullOrWhiteSpace(typeName)
                ? FindSingleUnitType(assembly)
                : assembly.GetType(typeName, throwOnError: true, ignoreCase: false);
            if (type is null
                || type.IsAbstract
                || type.IsInterface
                || !typeof(IManagedUpdateUnit).IsAssignableFrom(type))
            {
                throw new InvalidOperationException(
                    $"type '{typeName ?? "<auto>"}' is not a concrete IManagedUpdateUnit");
            }
            if (type.GetConstructor(Type.EmptyTypes) is null)
            {
                throw new InvalidOperationException(
                    $"update unit type '{type.FullName}' requires a public parameterless constructor");
            }
            if (Activator.CreateInstance(type) is not IManagedUpdateUnit unit)
            {
                throw new InvalidOperationException(
                    $"failed to create update unit '{type.FullName}'");
            }
            lock (Gate)
            {
                Loaded.Remove(unitId, out LoadedUpdateUnit? previous);
                UpdateUnitDispatch.SetOverride(unitId, unit);
                Loaded[unitId] = new LoadedUpdateUnit(context, unit);
                previous?.Context.Unload();
            }
        }
        catch
        {
            try
            {
                context.Unload();
            }
            catch (InvalidOperationException)
            {
                // Load context was never used or already unloading; nothing else to release.
            }
            throw;
        }
    }

    public static bool Unload(ulong unitId)
    {
        lock (Gate)
        {
            UpdateUnitDispatch.ClearOverride(unitId);
            if (!Loaded.Remove(unitId, out LoadedUpdateUnit? loaded))
            {
                return false;
            }
            loaded.Context.Unload();
            return true;
        }
    }

    public static bool IsLoaded(ulong unitId)
    {
        lock (Gate)
        {
            return Loaded.ContainsKey(unitId);
        }
    }

    private static Type? FindSingleUnitType(Assembly assembly)
    {
        Type? found = null;
        foreach (Type type in assembly.GetExportedTypes())
        {
            if (type.IsAbstract
                || type.IsInterface
                || !typeof(IManagedUpdateUnit).IsAssignableFrom(type))
            {
                continue;
            }
            if (found is not null)
            {
                throw new InvalidOperationException(
                    "multiple IManagedUpdateUnit types found; specify a type name");
            }
            found = type;
        }
        return found;
    }
}
