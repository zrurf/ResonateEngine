using System;
using System.Runtime.InteropServices;

namespace Resonate.Contracts.Interop;

/// <summary>Stable C ABI v1 constants shared with Rust <c>resonate-abi</c>.</summary>
public static class NativeAbi
{
    public const uint Version = 1;
    public const uint PlaceholderIndexBit = 0x8000_0000;

    public const int StatusOk = 0;
    public const int StatusInvalidArgument = -1;
    public const int StatusUnsupportedVersion = -2;
    public const int StatusManagedException = -3;
    public const int StatusUnknownSystem = -4;
    public const int StatusInvalidEntity = -5;
    public const int StatusInvalidCommand = -6;
    public const int StatusInvalidEvent = -7;
}

public enum NativeCommandKind : uint
{
    Despawn = 0,
    AddComponent = 1,
    RemoveComponent = 2,
    SetComponent = 3,
    AddToGroup = 4,
    RemoveFromGroup = 5,
    Spawn = 6,
}

/// <summary>One structural command pushed from managed code.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct NativeCommand
{
    public uint Kind;
    public uint Reserved;
    public EntityHandle Entity;
    public ulong TypeId;
    public byte* Data;
    public uint DataLength;
    public uint Reserved2;
}

/// <summary>One event pushed from managed code to the delayed event queue.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct NativeEvent
{
    public ulong EventType;
    public byte* Data;
    public uint DataLength;
    public uint Reserved;
}

/// <summary>Opaque event sink; native copies event payloads immediately.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct NativeEventSink
{
    public void* Context;
    public delegate* unmanaged[Cdecl]<void*, NativeEvent*, int> Push;
}

/// <summary>Opaque command sink; native copies command payloads immediately.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct NativeCommandSink
{
    public void* Context;
    public delegate* unmanaged[Cdecl]<void*, NativeCommand*, int> Push;
}

/// <summary>Borrowed view of one native component column.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct ComponentColumnView
{
    public ulong TypeId;
    public byte* Data;
    public uint Stride;
    public uint ElementSize;
}

/// <summary>Invocation record passed to a managed system entry point.</summary>
[StructLayout(LayoutKind.Sequential)]
public unsafe struct ManagedSystemInvocation
{
    public uint AbiVersion;
    public uint Phase;
    public uint ColumnCount;
    public uint EntityCount;
    public ulong SystemId;
    public ulong FrameNumber;
    public ulong TickId;
    public EntityHandle* Entities;
    public ComponentColumnView* Columns;
    public NativeCommandSink* Commands;
    public NativeEventSink* Events;
}

/// <summary>
/// Validated borrowed view over a strided native component column. The view is
/// only valid while the native callback is executing; never store it.
/// </summary>
public unsafe ref struct ComponentColumn<T>
    where T : unmanaged
{
    private readonly byte* _data;
    private readonly int _stride;
    private readonly int _count;

    public ComponentColumn(byte* data, int count, int strideBytes)
    {
        if (count < 0)
        {
            throw new ArgumentOutOfRangeException(nameof(count));
        }
        if (strideBytes < sizeof(T))
        {
            throw new ArgumentOutOfRangeException(nameof(strideBytes));
        }
        if (count > 0 && data == null)
        {
            throw new ArgumentNullException(nameof(data));
        }
        _data = data;
        _stride = strideBytes;
        _count = count;
    }

    public int Length => _count;

    public ref T this[int index]
    {
        get
        {
            if ((uint)index >= (uint)_count)
            {
                throw new IndexOutOfRangeException();
            }
            return ref *(T*)(_data + (long)index * _stride);
        }
    }
}

/// <summary>Helper for pushing structural commands from a managed system.</summary>
public unsafe ref struct NativeCommandWriter
{
    private readonly NativeCommandSink* _sink;
    private uint _nextPlaceholder;

    public NativeCommandWriter(NativeCommandSink* sink)
    {
        _sink = sink;
        _nextPlaceholder = 0;
    }

    /// <summary>
    /// Queue an empty-entity spawn and return a provisional placeholder handle.
    /// Later commands pushed by this writer may reference the placeholder; it
    /// resolves at the native commit point and is never a real entity handle.
    /// </summary>
    public int Spawn(out EntityHandle entity)
    {
        entity = EntityHandle.Invalid;
        uint slot = _nextPlaceholder + 1;
        if (slot == 0 || slot >= NativeAbi.PlaceholderIndexBit)
        {
            return NativeAbi.StatusInvalidEntity;
        }
        EntityHandle placeholder = new(NativeAbi.PlaceholderIndexBit | slot, 0);
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.Spawn;
        command.Entity = placeholder;
        int status = Push(&command);
        if (status != NativeAbi.StatusOk)
        {
            return status;
        }
        _nextPlaceholder = slot;
        entity = placeholder;
        return NativeAbi.StatusOk;
    }

    public int Despawn(EntityHandle entity)
    {
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.Despawn;
        command.Entity = entity;
        return Push(&command);
    }

    public int AddComponent<T>(EntityHandle entity, ulong typeId, T value)
        where T : unmanaged
    {
        T local = value;
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.AddComponent;
        command.Entity = entity;
        command.TypeId = typeId;
        command.Data = (byte*)&local;
        command.DataLength = (uint)sizeof(T);
        return Push(&command);
    }

    public int SetComponent<T>(EntityHandle entity, ulong typeId, T value)
        where T : unmanaged
    {
        T local = value;
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.SetComponent;
        command.Entity = entity;
        command.TypeId = typeId;
        command.Data = (byte*)&local;
        command.DataLength = (uint)sizeof(T);
        return Push(&command);
    }

    public int RemoveComponent(EntityHandle entity, ulong typeId)
    {
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.RemoveComponent;
        command.Entity = entity;
        command.TypeId = typeId;
        return Push(&command);
    }

    public int AddToGroup(EntityHandle entity, uint groupId)
    {
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.AddToGroup;
        command.Entity = entity;
        command.TypeId = groupId;
        return Push(&command);
    }

    public int RemoveFromGroup(EntityHandle entity, uint groupId)
    {
        NativeCommand command = default;
        command.Kind = (uint)NativeCommandKind.RemoveFromGroup;
        command.Entity = entity;
        command.TypeId = groupId;
        return Push(&command);
    }

    private int Push(NativeCommand* command)
    {
        if (_sink == null || _sink->Push == null)
        {
            return NativeAbi.StatusInvalidArgument;
        }
        return _sink->Push(_sink->Context, command);
    }
}

/// <summary>Helper for publishing events from a managed system.</summary>
public readonly unsafe ref struct NativeEventWriter
{
    private readonly NativeEventSink* _sink;

    public NativeEventWriter(NativeEventSink* sink)
    {
        _sink = sink;
    }

    public int Publish<T>(ulong eventTypeId, T value)
        where T : unmanaged
    {
        T local = value;
        NativeEvent nativeEvent = default;
        nativeEvent.EventType = eventTypeId;
        nativeEvent.Data = (byte*)&local;
        nativeEvent.DataLength = (uint)sizeof(T);
        if (_sink == null || _sink->Push == null)
        {
            return NativeAbi.StatusInvalidArgument;
        }
        return _sink->Push(_sink->Context, &nativeEvent);
    }
}
