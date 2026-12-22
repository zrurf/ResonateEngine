import Foundation

/// Configuration supplied by an iOS application embedding Resonate.
public struct ResonateConfig: Sendable {
    /// Application-owned content root passed to the native runtime.
    public var contentRoot: URL
    /// Optional main-bundle directory copied under `contentRoot` before start.
    public var bundledContentDirectory: String?
    /// Log subsystem tag.
    public var logTag: String

    public init(
        contentRoot: URL,
        bundledContentDirectory: String? = nil,
        logTag: String = "Resonate"
    ) {
        self.contentRoot = contentRoot
        self.bundledContentDirectory = bundledContentDirectory
        self.logTag = logTag
    }
}
