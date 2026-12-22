package dev.resonate.wrapper

import android.content.Context
import android.view.Surface
import java.io.File

/**
 * Reusable engine lifecycle handle owned independently from any Activity or
 * View so configuration changes can detach and reattach surfaces safely.
 */
class ResonateEngine(context: Context, val config: ResonateConfig) : AutoCloseable {
    private var handle: Long = 0L
    private val appContext = context.applicationContext

    init {
        System.loadLibrary(config.nativeLibrary)
        config.contentRoot.mkdirs()
        config.bundledAssetDirectory?.let { assetDirectory ->
            ResonateAssets.stageDirectory(
                appContext,
                assetDirectory,
                File(config.contentRoot, assetDirectory),
            )
        }
        handle = nativeCreate(config.contentRoot.absolutePath)
        if (handle == 0L) {
            throw IllegalStateException("failed to create Resonate engine")
        }
    }

    @Synchronized
    fun surfaceChanged(surface: Surface, width: Int, height: Int, density: Float) {
        if (handle == 0L) return
        if (!surface.isValid || width <= 0 || height <= 0) return
        nativeSurfaceChanged(handle, surface, width, height, density)
    }

    @Synchronized
    fun surfaceDestroyed() {
        if (handle != 0L) {
            nativeSurfaceDestroyed(handle)
        }
    }

    @Synchronized
    fun pause() {
        if (handle != 0L) {
            nativePause(handle)
        }
    }

    @Synchronized
    fun resume() {
        if (handle != 0L) {
            nativeResume(handle)
        }
    }

    @Synchronized
    override fun close() {
        if (handle != 0L) {
            nativeDestroy(handle)
            handle = 0L
        }
    }

    private external fun nativeCreate(contentRoot: String): Long
    private external fun nativeSurfaceChanged(
        handle: Long,
        surface: Surface,
        width: Int,
        height: Int,
        density: Float,
    )
    private external fun nativeSurfaceDestroyed(handle: Long)
    private external fun nativePause(handle: Long)
    private external fun nativeResume(handle: Long)
    private external fun nativeDestroy(handle: Long)
}
