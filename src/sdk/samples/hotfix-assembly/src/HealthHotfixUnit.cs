using Resonate.Contracts;
using Resonate.Contracts.Interop;

namespace Resonate.Hotfix;

/// <summary>Differential-assembly override for the sample health update unit.</summary>
public sealed unsafe class HealthHotfixUnit : IManagedUpdateUnit
{
    public int Invoke(ManagedSystemInvocation* invocation)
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
        if (request.ColumnCount != 1 || request.Columns == null || request.EntityCount > int.MaxValue)
        {
            return NativeAbi.StatusInvalidArgument;
        }
        int entityCount = (int)request.EntityCount;
        if (entityCount > 0 && request.Entities == null)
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
            if (!request.Entities[index].IsValid)
            {
                return NativeAbi.StatusInvalidEntity;
            }
        }
        ComponentColumn<int> health = new(columnView.Data, entityCount, (int)columnView.Stride);
        for (int index = 0; index < health.Length; index++)
        {
            health[index] += 1000;
        }
        return NativeAbi.StatusOk;
    }
}
