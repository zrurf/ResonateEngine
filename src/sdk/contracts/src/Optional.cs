using System.Runtime.InteropServices;

namespace Resonate.Contracts;

/// <summary>
/// Layout matches the schema optional-field encoding: a one-byte presence flag
/// followed by the naturally aligned value.
/// </summary>
[StructLayout(LayoutKind.Sequential)]
public struct Optional<T> where T : unmanaged
{
    public byte Present;
    public T Value;

    public readonly bool IsPresent => Present != 0;

    public static Optional<T> None => default;

    public static Optional<T> Some(T value)
    {
        Optional<T> result = default;
        result.Present = 1;
        result.Value = value;
        return result;
    }
}
