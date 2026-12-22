package dev.resonate.smoke

import dev.resonate.wrapper.ResonateActivity
import dev.resonate.wrapper.ResonateConfig
import java.io.File

/**
 * Thin smoke sample host: chooses the preview native library and content
 * directory; lifecycle, surface, and engine hosting live in the wrapper.
 */
class ResonateActivity : ResonateActivity() {
    override fun createConfig(): ResonateConfig {
        val contentRoot = File(filesDir, "preview-content")
        return ResonateConfig(
            nativeLibrary = "resonate_smoke",
            contentRoot = contentRoot,
            bundledAssetDirectory = "content",
            logTag = "ResonateSmoke",
        )
    }
}
