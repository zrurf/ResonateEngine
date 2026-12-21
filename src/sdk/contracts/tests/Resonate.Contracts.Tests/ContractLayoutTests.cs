using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Resonate.Contracts;
using Resonate.Contracts.Interop;
using Resonate.Math;
using Xunit;

namespace Resonate.Contracts.Tests;

public class LayoutTests
{
    [Fact]
    public void HandlesAreEightBytesWithIndexThenGeneration()
    {
        Assert.Equal(8, Unsafe.SizeOf<EntityHandle>());
        Assert.Equal(8, Unsafe.SizeOf<AssetHandle>());
        Assert.Equal(8, Unsafe.SizeOf<StringHandle>());
        Assert.Equal(8, Unsafe.SizeOf<BlobHandle>());
        Assert.Equal(0, Marshal.OffsetOf<EntityHandle>(nameof(EntityHandle.Index)).ToInt32());
        Assert.Equal(4, Marshal.OffsetOf<EntityHandle>(nameof(EntityHandle.Generation)).ToInt32());
        Assert.Equal(0, Marshal.OffsetOf<AssetHandle>(nameof(AssetHandle.Index)).ToInt32());
        Assert.Equal(4, Marshal.OffsetOf<BlobHandle>(nameof(BlobHandle.Generation)).ToInt32());
    }

    [Fact]
    public void HandleIdentityAndValidityMatchNativeSemantics()
    {
        EntityHandle invalid = EntityHandle.Invalid;
        Assert.False(invalid.IsValid);
        EntityHandle handle = new(7, 3);
        Assert.True(handle.IsValid);
        Assert.Equal(handle, EntityHandle.FromParts(7, 3));
        Assert.NotEqual(handle, EntityHandle.FromParts(7, 4));
        Assert.Equal(handle.GetHashCode(), EntityHandle.FromParts(7, 3).GetHashCode());
        EntityHandle zeroGeneration = new(7, 0);
        Assert.True(zeroGeneration.IsValid);
    }

    [Fact]
    public void OptionalMatchesSchemaPresenceAndAlignmentLayout()
    {
        Assert.Equal(12, Unsafe.SizeOf<Optional<EntityHandle>>());
        Assert.Equal(0, Marshal.OffsetOf<Optional<EntityHandle>>(nameof(Optional<EntityHandle>.Present)).ToInt32());
        Assert.Equal(4, Marshal.OffsetOf<Optional<EntityHandle>>(nameof(Optional<EntityHandle>.Value)).ToInt32());
        Assert.Equal(16, Unsafe.SizeOf<Optional<Vec3>>());
        Assert.Equal(4, Marshal.OffsetOf<Optional<Vec3>>(nameof(Optional<Vec3>.Value)).ToInt32());
        Assert.Equal(16, Unsafe.SizeOf<Optional<ulong>>());
        Assert.Equal(8, Marshal.OffsetOf<Optional<ulong>>(nameof(Optional<ulong>.Value)).ToInt32());
        Assert.Equal(2, Unsafe.SizeOf<Optional<byte>>());
        Assert.Equal(1, Marshal.OffsetOf<Optional<byte>>(nameof(Optional<byte>.Value)).ToInt32());
    }

    [Fact]
    public void OptionalPreservesValueAndPresence()
    {
        Optional<EntityHandle> none = Optional<EntityHandle>.None;
        Assert.False(none.IsPresent);
        Optional<EntityHandle> some = Optional<EntityHandle>.Some(new EntityHandle(9, 2));
        Assert.True(some.IsPresent);
        Assert.Equal(new EntityHandle(9, 2), some.Value);
        Assert.Equal(1, some.Present);
    }

    [Fact]
    public void MathStorageTypesMatchSchemaLayouts()
    {
        Assert.Equal(8, Unsafe.SizeOf<Vec2>());
        Assert.Equal(12, Unsafe.SizeOf<Vec3>());
        Assert.Equal(16, Unsafe.SizeOf<Vec4>());
        Assert.Equal(16, Unsafe.SizeOf<Quat>());
        Assert.Equal(64, Unsafe.SizeOf<Mat4>());
        Assert.Equal(4, Marshal.OffsetOf<Vec3>(nameof(Vec3.y)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<Vec3>(nameof(Vec3.z)).ToInt32());
        Assert.Equal(12, Marshal.OffsetOf<Quat>(nameof(Quat.w)).ToInt32());
        Assert.Equal(0, Marshal.OffsetOf<Mat4>(nameof(Mat4.c0)).ToInt32());
        Assert.Equal(16, Marshal.OffsetOf<Mat4>(nameof(Mat4.c1)).ToInt32());
        Assert.Equal(48, Marshal.OffsetOf<Mat4>(nameof(Mat4.c3)).ToInt32());
    }

    [Fact]
    public void NativeAbiV1LayoutMatchesRust()
    {
        Assert.Equal(1u, NativeAbi.Version);
        Assert.Equal(24, Unsafe.SizeOf<ComponentColumnView>());
        Assert.Equal(0, Marshal.OffsetOf<ComponentColumnView>(nameof(ComponentColumnView.TypeId)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<ComponentColumnView>(nameof(ComponentColumnView.Data)).ToInt32());
        Assert.Equal(16, Marshal.OffsetOf<ComponentColumnView>(nameof(ComponentColumnView.Stride)).ToInt32());
        Assert.Equal(20, Marshal.OffsetOf<ComponentColumnView>(nameof(ComponentColumnView.ElementSize)).ToInt32());
        Assert.Equal(24, Unsafe.SizeOf<NativeEvent>());
        Assert.Equal(0, Marshal.OffsetOf<NativeEvent>(nameof(NativeEvent.EventType)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<NativeEvent>(nameof(NativeEvent.Data)).ToInt32());
        Assert.Equal(16, Marshal.OffsetOf<NativeEvent>(nameof(NativeEvent.DataLength)).ToInt32());
        Assert.Equal(16, Unsafe.SizeOf<NativeEventSink>());
        Assert.Equal(0, Marshal.OffsetOf<NativeEventSink>(nameof(NativeEventSink.Context)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<NativeEventSink>(nameof(NativeEventSink.Push)).ToInt32());
        Assert.Equal(40, Unsafe.SizeOf<NativeCommand>());
        Assert.Equal(0, Marshal.OffsetOf<NativeCommand>(nameof(NativeCommand.Kind)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<NativeCommand>(nameof(NativeCommand.Entity)).ToInt32());
        Assert.Equal(16, Marshal.OffsetOf<NativeCommand>(nameof(NativeCommand.TypeId)).ToInt32());
        Assert.Equal(24, Marshal.OffsetOf<NativeCommand>(nameof(NativeCommand.Data)).ToInt32());
        Assert.Equal(32, Marshal.OffsetOf<NativeCommand>(nameof(NativeCommand.DataLength)).ToInt32());
        Assert.Equal(16, Unsafe.SizeOf<NativeCommandSink>());
        Assert.Equal(0, Marshal.OffsetOf<NativeCommandSink>(nameof(NativeCommandSink.Context)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<NativeCommandSink>(nameof(NativeCommandSink.Push)).ToInt32());
        Assert.Equal(72, Unsafe.SizeOf<ManagedSystemInvocation>());
        Assert.Equal(0, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.AbiVersion)).ToInt32());
        Assert.Equal(4, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.Phase)).ToInt32());
        Assert.Equal(8, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.ColumnCount)).ToInt32());
        Assert.Equal(12, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.EntityCount)).ToInt32());
        Assert.Equal(16, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.SystemId)).ToInt32());
        Assert.Equal(24, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.FrameNumber)).ToInt32());
        Assert.Equal(32, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.TickId)).ToInt32());
        Assert.Equal(40, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.Entities)).ToInt32());
        Assert.Equal(48, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.Columns)).ToInt32());
        Assert.Equal(56, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.Commands)).ToInt32());
        Assert.Equal(64, Marshal.OffsetOf<ManagedSystemInvocation>(nameof(ManagedSystemInvocation.Events)).ToInt32());
    }

    [Fact]
    public unsafe void ComponentColumnViewSupportsStridedAndContiguousAccess()
    {
        byte* buffer = stackalloc byte[32];
        new Span<byte>(buffer, 32).Clear();
        int* values = (int*)buffer;
        values[0] = 10;
        values[2] = 20;
        values[4] = 30;
        values[6] = 40;
        ComponentColumn<int> strided = new(buffer, 4, 8);
        Assert.Equal(4, strided.Length);
        Assert.Equal(10, strided[0]);
        Assert.Equal(30, strided[2]);
        strided[1] = 25;
        Assert.Equal(25, values[2]);
        Assert.Equal(40, strided[3]);
        bool indexThrew = false;
        try
        {
            _ = strided[4];
        }
        catch (IndexOutOfRangeException)
        {
            indexThrew = true;
        }
        Assert.True(indexThrew);
        bool strideThrew = false;
        try
        {
            _ = new ComponentColumn<int>(buffer, 4, 2);
        }
        catch (ArgumentOutOfRangeException)
        {
            strideThrew = true;
        }
        Assert.True(strideThrew);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct CommandCapture
    {
        public int Count;
        public uint FirstKind;
        public EntityHandle FirstEntity;
        public EntityHandle SecondEntity;
        public EntityHandle PayloadEntity;
        public ulong PayloadType;
        public int Payload;
    }

    [UnmanagedCallersOnly(CallConvs = new[] { typeof(CallConvCdecl) })]
    private static unsafe int CapturePush(void* context, NativeCommand* command)
    {
        CommandCapture* capture = (CommandCapture*)context;
        capture->Count++;
        switch (capture->Count)
        {
            case 1:
                capture->FirstKind = command->Kind;
                capture->FirstEntity = command->Entity;
                break;
            case 2:
                capture->SecondEntity = command->Entity;
                break;
            case 3:
                capture->PayloadEntity = command->Entity;
                capture->PayloadType = command->TypeId;
                capture->Payload = *(int*)command->Data;
                break;
        }
        return NativeAbi.StatusOk;
    }

    [Fact]
    public unsafe void NativeCommandWriterSpawnAssignsPlaceholdersAndQueuesFollowupCommands()
    {
        CommandCapture* capture = stackalloc CommandCapture[1];
        *capture = default;
        NativeCommandSink* sink = stackalloc NativeCommandSink[1];
        sink->Context = capture;
        sink->Push = &CapturePush;
        NativeCommandWriter writer = new(sink);
        Assert.Equal(NativeAbi.StatusOk, writer.Spawn(out EntityHandle first));
        Assert.Equal(NativeAbi.StatusOk, writer.Spawn(out EntityHandle second));
        Assert.NotEqual(0u, first.Index & NativeAbi.PlaceholderIndexBit);
        Assert.Equal(0u, first.Generation);
        Assert.NotEqual(first, second);
        Assert.Equal(NativeAbi.StatusOk, writer.AddComponent(first, 7, 42));
        Assert.Equal(3, capture->Count);
        Assert.Equal((uint)NativeCommandKind.Spawn, capture->FirstKind);
        Assert.Equal(first, capture->FirstEntity);
        Assert.Equal(second, capture->SecondEntity);
        Assert.Equal(first, capture->PayloadEntity);
        Assert.Equal(7ul, capture->PayloadType);
        Assert.Equal(42, capture->Payload);
    }
}
