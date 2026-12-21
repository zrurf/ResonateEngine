using System.Collections.Concurrent;
using Resonate.Contracts;
using Resonate.Contracts.Interop;

namespace Resonate.GameAssembly;

/// <summary>Managed update-unit dispatch slots with copy-free override lookup.</summary>
public static unsafe class UpdateUnitDispatch
{
    private static readonly ConcurrentDictionary<ulong, IManagedUpdateUnit> Overrides = new();

    public static void SetOverride(ulong unitId, IManagedUpdateUnit implementation)
    {
        ArgumentNullException.ThrowIfNull(implementation);
        Overrides[unitId] = implementation;
    }

    public static bool ClearOverride(ulong unitId) => Overrides.TryRemove(unitId, out _);

    public static bool HasOverride(ulong unitId) => Overrides.ContainsKey(unitId);

    public static int Invoke(
        ulong unitId,
        ManagedSystemInvocation* invocation,
        IManagedUpdateUnit baseline)
    {
        IManagedUpdateUnit unit = Overrides.TryGetValue(unitId, out IManagedUpdateUnit? replacement)
            ? replacement
            : baseline;
        return unit.Invoke(invocation);
    }
}

/// <summary>Baseline AOT implementation of the increment-health update unit.</summary>
internal sealed unsafe class IncrementHealthUnit : IManagedUpdateUnit
{
    public static readonly IncrementHealthUnit Instance = new();

    public int Invoke(ManagedSystemInvocation* invocation)
    {
        if (!TryGetHealthColumn(invocation, out int entityCount, out ComponentColumnView columnView, out ReadOnlySpan<EntityHandle> entities))
        {
            return NativeAbi.StatusInvalidArgument;
        }
        for (int index = 0; index < entityCount; index++)
        {
            if (!entities[index].IsValid)
            {
                return NativeAbi.StatusInvalidEntity;
            }
        }
        ComponentColumn<int> health = new(columnView.Data, entityCount, (int)columnView.Stride);
        for (int index = 0; index < health.Length; index++)
        {
            health[index] += 1;
        }
        return NativeAbi.StatusOk;
    }

    internal static bool TryGetHealthColumn(
        ManagedSystemInvocation* invocation,
        out int entityCount,
        out ComponentColumnView columnView,
        out ReadOnlySpan<EntityHandle> entities)
    {
        entityCount = 0;
        columnView = default;
        entities = ReadOnlySpan<EntityHandle>.Empty;
        if (invocation == null)
        {
            return false;
        }
        ManagedSystemInvocation request = *invocation;
        if (request.AbiVersion != NativeAbi.Version)
        {
            return false;
        }
        if (request.EntityCount > int.MaxValue || request.ColumnCount != 1 || request.Columns == null)
        {
            return false;
        }
        entityCount = (int)request.EntityCount;
        if (entityCount > 0 && request.Entities == null)
        {
            return false;
        }
        columnView = request.Columns[0];
        if (columnView.ElementSize != sizeof(int)
            || columnView.Stride < sizeof(int) || columnView.Stride > int.MaxValue
            || (entityCount > 0 && columnView.Data == null))
        {
            return false;
        }
        entities = entityCount == 0
            ? ReadOnlySpan<EntityHandle>.Empty
            : new ReadOnlySpan<EntityHandle>(request.Entities, entityCount);
        return true;
    }
}

/// <summary>Test override for verifying managed dispatch slot switching.</summary>
internal sealed unsafe class HealthBoostOverrideUnit : IManagedUpdateUnit
{
    public static readonly HealthBoostOverrideUnit Instance = new();

    public int Invoke(ManagedSystemInvocation* invocation)
    {
        if (!IncrementHealthUnit.TryGetHealthColumn(
                invocation,
                out int entityCount,
                out ComponentColumnView columnView,
                out ReadOnlySpan<EntityHandle> entities))
        {
            return NativeAbi.StatusInvalidArgument;
        }
        for (int index = 0; index < entityCount; index++)
        {
            if (!entities[index].IsValid)
            {
                return NativeAbi.StatusInvalidEntity;
            }
        }
        ComponentColumn<int> health = new(columnView.Data, entityCount, (int)columnView.Stride);
        for (int index = 0; index < health.Length; index++)
        {
            health[index] += 100;
        }
        return NativeAbi.StatusOk;
    }
}
