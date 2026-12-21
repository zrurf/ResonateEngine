using System.Runtime.InteropServices;

namespace Resonate.Math;

[StructLayout(LayoutKind.Sequential)]
public struct Vec2
{
    public float x;
    public float y;

    public Vec2(float x, float y)
    {
        this.x = x;
        this.y = y;
    }
}

[StructLayout(LayoutKind.Sequential)]
public struct Vec3
{
    public float x;
    public float y;
    public float z;

    public Vec3(float x, float y, float z)
    {
        this.x = x;
        this.y = y;
        this.z = z;
    }
}

[StructLayout(LayoutKind.Sequential)]
public struct Vec4
{
    public float x;
    public float y;
    public float z;
    public float w;

    public Vec4(float x, float y, float z, float w)
    {
        this.x = x;
        this.y = y;
        this.z = z;
        this.w = w;
    }
}

[StructLayout(LayoutKind.Sequential)]
public struct Quat
{
    public float x;
    public float y;
    public float z;
    public float w;

    public Quat(float x, float y, float z, float w)
    {
        this.x = x;
        this.y = y;
        this.z = z;
        this.w = w;
    }
}

/// <summary>Column-major 4x4 matrix matching the Rust storage layout.</summary>
[StructLayout(LayoutKind.Sequential)]
public struct Mat4
{
    public Vec4 c0;
    public Vec4 c1;
    public Vec4 c2;
    public Vec4 c3;

    public Mat4(Vec4 c0, Vec4 c1, Vec4 c2, Vec4 c3)
    {
        this.c0 = c0;
        this.c1 = c1;
        this.c2 = c2;
        this.c3 = c3;
    }
}
