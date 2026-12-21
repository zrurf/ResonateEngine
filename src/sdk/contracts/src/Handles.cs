using System.Runtime.InteropServices;

namespace Resonate.Contracts;

[StructLayout(LayoutKind.Sequential)]
public struct EntityHandle : IEquatable<EntityHandle>
{
    public uint Index;
    public uint Generation;

    public EntityHandle(uint index, uint generation)
    {
        Index = index;
        Generation = generation;
    }

    public static EntityHandle Invalid => default;

    public readonly bool IsValid => Index != 0 || Generation != 0;

    public static EntityHandle FromParts(uint index, uint generation) => new(index, generation);

    public readonly bool Equals(EntityHandle other) => Index == other.Index && Generation == other.Generation;
    public override readonly bool Equals(object? obj) => obj is EntityHandle other && Equals(other);
    public override readonly int GetHashCode() => HashCode.Combine(Index, Generation);
    public static bool operator ==(EntityHandle left, EntityHandle right) => left.Equals(right);
    public static bool operator !=(EntityHandle left, EntityHandle right) => !left.Equals(right);
}

[StructLayout(LayoutKind.Sequential)]
public struct AssetHandle : IEquatable<AssetHandle>
{
    public uint Index;
    public uint Generation;

    public AssetHandle(uint index, uint generation)
    {
        Index = index;
        Generation = generation;
    }

    public static AssetHandle Invalid => default;

    public readonly bool IsValid => Index != 0 || Generation != 0;

    public static AssetHandle FromParts(uint index, uint generation) => new(index, generation);

    public readonly bool Equals(AssetHandle other) => Index == other.Index && Generation == other.Generation;
    public override readonly bool Equals(object? obj) => obj is AssetHandle other && Equals(other);
    public override readonly int GetHashCode() => HashCode.Combine(Index, Generation);
    public static bool operator ==(AssetHandle left, AssetHandle right) => left.Equals(right);
    public static bool operator !=(AssetHandle left, AssetHandle right) => !left.Equals(right);
}

[StructLayout(LayoutKind.Sequential)]
public struct StringHandle : IEquatable<StringHandle>
{
    public uint Index;
    public uint Generation;

    public StringHandle(uint index, uint generation)
    {
        Index = index;
        Generation = generation;
    }

    public static StringHandle Invalid => default;

    public readonly bool IsValid => Index != 0 || Generation != 0;

    public static StringHandle FromParts(uint index, uint generation) => new(index, generation);

    public readonly bool Equals(StringHandle other) => Index == other.Index && Generation == other.Generation;
    public override readonly bool Equals(object? obj) => obj is StringHandle other && Equals(other);
    public override readonly int GetHashCode() => HashCode.Combine(Index, Generation);
    public static bool operator ==(StringHandle left, StringHandle right) => left.Equals(right);
    public static bool operator !=(StringHandle left, StringHandle right) => !left.Equals(right);
}

[StructLayout(LayoutKind.Sequential)]
public struct BlobHandle : IEquatable<BlobHandle>
{
    public uint Index;
    public uint Generation;

    public BlobHandle(uint index, uint generation)
    {
        Index = index;
        Generation = generation;
    }

    public static BlobHandle Invalid => default;

    public readonly bool IsValid => Index != 0 || Generation != 0;

    public static BlobHandle FromParts(uint index, uint generation) => new(index, generation);

    public readonly bool Equals(BlobHandle other) => Index == other.Index && Generation == other.Generation;
    public override readonly bool Equals(object? obj) => obj is BlobHandle other && Equals(other);
    public override readonly int GetHashCode() => HashCode.Combine(Index, Generation);
    public static bool operator ==(BlobHandle left, BlobHandle right) => left.Equals(right);
    public static bool operator !=(BlobHandle left, BlobHandle right) => !left.Equals(right);
}
