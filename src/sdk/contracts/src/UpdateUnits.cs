using Resonate.Contracts.Interop;

namespace Resonate.Contracts;

/// <summary>
/// Stable managed dispatch unit contract. Base GameAssembly implementations and
/// differential assemblies implement this shared interface; callers never hold
/// raw native pointers to differential methods.
/// </summary>
public unsafe interface IManagedUpdateUnit
{
    int Invoke(ManagedSystemInvocation* invocation);
}
