package dev.resonate.wrapper

import android.content.Context
import java.io.File
import java.io.FileOutputStream

/** Platform helpers for exposing bundled APK assets to the native runtime. */
object ResonateAssets {
    /**
     * Recursively copy an APK asset directory into [destination]. This is a
     * transitional platform content-source bridge; packaged content remains
     * addressed by its catalog/chunk layout.
     */
    @JvmStatic
    fun stageDirectory(context: Context, assetPath: String, destination: File) {
        destination.mkdirs()
        val children = context.assets.list(assetPath).orEmpty()
        if (children.isEmpty()) {
            try {
                copyFile(context, assetPath, destination)
            } catch (_: java.io.FileNotFoundException) {
                // Empty directory.
            }
            return
        }
        for (child in children) {
            val childAssetPath = if (assetPath.isEmpty()) child else "$assetPath/$child"
            val childDestination = File(destination, child)
            val nested = context.assets.list(childAssetPath).orEmpty()
            if (nested.isNotEmpty()) {
                stageDirectory(context, childAssetPath, childDestination)
            } else {
                childDestination.parentFile?.mkdirs()
                try {
                    copyFile(context, childAssetPath, childDestination)
                } catch (_: java.io.FileNotFoundException) {
                    childDestination.mkdirs()
                }
            }
        }
    }

    private fun copyFile(context: Context, assetPath: String, destination: File) {
        destination.parentFile?.mkdirs()
        context.assets.open(assetPath).use { input ->
            FileOutputStream(destination).use { output ->
                input.copyTo(output)
            }
        }
    }
}
