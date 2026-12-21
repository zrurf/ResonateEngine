using System;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Resonate.Contracts;
using Resonate.Contracts.Interop;

namespace Resonate.GameAssembly;

/// <summary>
/// Minimal base GameAssembly entry points. Native callers invoke these
/// stable dispatcher entries; every managed exception is converted to a
/// status code inside the export and never escapes into native code.
/// </summary>
public static class NativeExports
{
    public const int StatusOk = NativeAbi.StatusOk;
    public const int StatusInvalidArgument = NativeAbi.StatusInvalidArgument;
    public const int StatusInvalidEntity = NativeAbi.StatusInvalidEntity;
    public const int StatusManagedException = NativeAbi.StatusManagedException;

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateAdd(int a, int b) => a + b;

    /// <summary>
    /// Zero-copy borrowed view: mutate a component column in place using the
    /// entity handle array and byte stride supplied by the native scheduler.
    /// </summary>
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static unsafe int ResonateIncrementHealth(
        EntityHandle* entities,
        int count,
        int* health,
        int healthStrideBytes,
        int* outCount)
    {
        if (entities == null || health == null || outCount == null || count < 0 || healthStrideBytes != sizeof(int))
        {
            return StatusInvalidArgument;
        }
        for (int index = 0; index < count; index++)
        {
            if (!entities[index].IsValid)
            {
                return StatusInvalidEntity;
            }
        }
        for (int index = 0; index < count; index++)
        {
            health[index] += 1;
        }
        *outCount = count;
        return StatusOk;
    }

    /// <summary>Managed exception boundary converted to a status code.</summary>
    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static unsafe int ResonateSafeDivide(int a, int b, int* outResult)
    {
        if (outResult == null)
        {
            return StatusInvalidArgument;
        }
        try
        {
            if (b == 0)
            {
                throw new DivideByZeroException("division by zero");
            }
            *outResult = a / b;
            return StatusOk;
        }
        catch (Exception)
        {
            return StatusManagedException;
        }
    }

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateGameAssemblyVersion() => 1;

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateUseHealthOverride(ulong unitId)
    {
        try
        {
            UpdateUnitDispatch.SetOverride(unitId, HealthBoostOverrideUnit.Instance);
            return StatusOk;
        }
        catch (Exception)
        {
            return StatusManagedException;
        }
    }

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateClearHealthOverride(ulong unitId)
    {
        try
        {
            UpdateUnitDispatch.ClearOverride(unitId);
            return StatusOk;
        }
        catch (Exception)
        {
            return StatusManagedException;
        }
    }

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static unsafe int ResonateLoadUpdateUnit(
        byte* pathUtf8,
        int pathLength,
        ulong unitId,
        byte* typeNameUtf8,
        int typeNameLength)
    {
        try
        {
            if (pathUtf8 == null || pathLength <= 0 || typeNameLength < 0
                || (typeNameLength > 0 && typeNameUtf8 == null))
            {
                return StatusInvalidArgument;
            }
            string path = Encoding.UTF8.GetString(new ReadOnlySpan<byte>(pathUtf8, pathLength));
            string? typeName = typeNameLength > 0
                ? Encoding.UTF8.GetString(new ReadOnlySpan<byte>(typeNameUtf8, typeNameLength))
                : null;
            UpdateUnitLoader.Load(unitId, path, typeName);
            return StatusOk;
        }
        catch (Exception)
        {
            return StatusManagedException;
        }
    }

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    public static int ResonateUnloadUpdateUnit(ulong unitId)
    {
        try
        {
            UpdateUnitLoader.Unload(unitId);
            return StatusOk;
        }
        catch (Exception)
        {
            return StatusManagedException;
        }
    }
}
