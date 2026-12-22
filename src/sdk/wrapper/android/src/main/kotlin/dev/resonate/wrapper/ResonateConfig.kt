package dev.resonate.wrapper

import java.io.File

/**
 * Configuration supplied by an embedding application to [ResonateEngine].
 *
 * @property nativeLibrary name passed to `System.loadLibrary`; the library
 * must export the embedding JNI entry points and register its engine runner.
 * @property contentRoot application-owned content directory passed to the
 * native runtime.
 * @property bundledAssetDirectory optional APK asset directory staged under
 * [contentRoot] before engine creation (for example `"content"`).
 * @property logTag tag used for wrapper logging.
 */
data class ResonateConfig(
    val nativeLibrary: String = "resonate",
    val contentRoot: File,
    val bundledAssetDirectory: String? = null,
    val logTag: String = "Resonate",
)
