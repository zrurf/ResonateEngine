using System;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Resonate.Contracts;
using Resonate.Contracts.Interop;

namespace Resonate.GameAssembly;

/// <summary>
/// Generated-dispatch-bridge prototype for managed systems. Native schedulers
/// call one fixed entry per managed system kind; implementations are expected
/// to wrap borrowed spans in ref struct views and never retain native pointers.
/// </summary>
public static unsafe class ManagedSystems
{
    public const ulong SystemIncrementHealth = 1;
    public const ulong SystemThrowForTest = 2;
    public const ulong SystemDespawnAll = 3;
    public const ulong SystemSetHealthCommand = 4;
    public const ulong SystemPublishPing = 5;
    public const ulong SystemSpawnHealth = 6;
    public const ulong SystemHealthUnitSlotFirst = 101;
    public const ulong SystemHealthUnitSlotLast = 103;
    public const ulong TestPingEventTypeId = 0x00000000000A11CEUL;

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateInvokeSystem(ManagedSystemInvocation* invocation)
    {
        try
        {
            if (invocation == null)
            {
                return NativeAbi.StatusInvalidArgument;
            }
            ManagedSystemInvocation request = *invocation;
            if (request.AbiVersion != NativeAbi.Version)
            {
                return NativeAbi.StatusUnsupportedVersion;
            }
            if (request.EntityCount > int.MaxValue || request.ColumnCount > int.MaxValue)
            {
                return NativeAbi.StatusInvalidArgument;
            }
            if (request.SystemId == SystemThrowForTest)
            {
                throw new InvalidOperationException("intentional managed failure");
            }
            if (request.EntityCount > 0 && request.Entities == null)
            {
                return NativeAbi.StatusInvalidArgument;
            }
            int entityCount = (int)request.EntityCount;
            ReadOnlySpan<EntityHandle> entities = entityCount == 0
                ? ReadOnlySpan<EntityHandle>.Empty
                : new ReadOnlySpan<EntityHandle>(request.Entities, entityCount);

            if (request.SystemId == SystemPublishPing)
            {
                if (request.Events == null)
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
                NativeEventWriter writer = new(request.Events);
                for (int index = 0; index < entityCount; index++)
                {
                    int status = writer.Publish<int>(TestPingEventTypeId, index);
                    if (status != NativeAbi.StatusOk)
                    {
                        return status;
                    }
                }
                return NativeAbi.StatusOk;
            }

            if (request.SystemId == SystemDespawnAll)
            {
                if (request.Commands == null)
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
                NativeCommandWriter writer = new(request.Commands);
                for (int index = 0; index < entityCount; index++)
                {
                    int status = writer.Despawn(entities[index]);
                    if (status != NativeAbi.StatusOk)
                    {
                        return status;
                    }
                }
                return NativeAbi.StatusOk;
            }

            if (request.SystemId == SystemSetHealthCommand)
            {
                if (request.ColumnCount != 1 || request.Columns == null || request.Commands == null)
                {
                    return NativeAbi.StatusInvalidArgument;
                }
                ComponentColumnView columnView = request.Columns[0];
                if (columnView.ElementSize != sizeof(int) || columnView.Stride < sizeof(int) || columnView.Stride > int.MaxValue)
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
                NativeCommandWriter writer = new(request.Commands);
                for (int index = 0; index < entityCount; index++)
                {
                    int status = writer.SetComponent<int>(entities[index], columnView.TypeId, 77);
                    if (status != NativeAbi.StatusOk)
                    {
                        return status;
                    }
                }
                return NativeAbi.StatusOk;
            }

            if (request.SystemId == SystemSpawnHealth)
            {
                if (request.ColumnCount != 1 || request.Columns == null || request.Commands == null)
                {
                    return NativeAbi.StatusInvalidArgument;
                }
                ComponentColumnView columnView = request.Columns[0];
                if (columnView.ElementSize != sizeof(int)
                    || columnView.Stride < sizeof(int) || columnView.Stride > int.MaxValue
                    || (entityCount > 0 && columnView.Data == null))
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
                ComponentColumn<int> health = new(
                    columnView.Data,
                    entityCount,
                    (int)columnView.Stride);
                NativeCommandWriter writer = new(request.Commands);
                for (int index = 0; index < health.Length; index++)
                {
                    int status = writer.Spawn(out EntityHandle spawned);
                    if (status != NativeAbi.StatusOk)
                    {
                        return status;
                    }
                    status = writer.AddComponent<int>(
                        spawned,
                        columnView.TypeId,
                        health[index] + 10);
                    if (status != NativeAbi.StatusOk)
                    {
                        return status;
                    }
                }
                return NativeAbi.StatusOk;
            }

            if (request.SystemId == SystemIncrementHealth)
            {
                return UpdateUnitDispatch.Invoke(
                    SystemIncrementHealth,
                    invocation,
                    IncrementHealthUnit.Instance);
            }
            if (request.SystemId >= SystemHealthUnitSlotFirst
                && request.SystemId <= SystemHealthUnitSlotLast)
            {
                return UpdateUnitDispatch.Invoke(
                    request.SystemId,
                    invocation,
                    IncrementHealthUnit.Instance);
            }

            return NativeAbi.StatusUnknownSystem;
        }
        catch (Exception)
        {
            return NativeAbi.StatusManagedException;
        }
    }
}
