import CResonateEmbedding
import Foundation

public enum ResonateEmbeddingError: Error, CustomStringConvertible {
    case abiMismatch(expected: UInt32, actual: UInt32)

    public var description: String {
        switch self {
        case let .abiMismatch(expected, actual):
            return "Resonate embedding ABI mismatch: wrapper expects \(expected), runtime reports \(actual)"
        }
    }
}

/// Lifecycle handle owned independently from a view controller so rotation or
/// scene recreation can detach and reattach surfaces without replacing the
/// logical engine identity.
public final class ResonateEngine {
    public let config: ResonateConfig

    public init(config: ResonateConfig) throws {
        let actual = resonate_embedding_abi_version()
        guard actual == RESONATE_EMBEDDING_ABI_VERSION else {
            throw ResonateEmbeddingError.abiMismatch(
                expected: RESONATE_EMBEDDING_ABI_VERSION,
                actual: actual
            )
        }
        self.config = config
    }
}
