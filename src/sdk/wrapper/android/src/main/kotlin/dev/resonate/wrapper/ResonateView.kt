package dev.resonate.wrapper

import android.content.Context
import android.util.AttributeSet
import android.view.SurfaceHolder
import android.view.SurfaceView

/**
 * SurfaceView host that can be embedded in any Activity, Fragment, or
 * GameActivity. The view owns only the surface/input view boundary; the
 * engine lifecycle can be shared or scoped to this view.
 */
class ResonateView private constructor(
    context: Context,
    attrs: AttributeSet?,
    val engine: ResonateEngine,
    private val ownsEngine: Boolean,
) : SurfaceView(context, attrs), SurfaceHolder.Callback {
    constructor(
        context: Context,
        engine: ResonateEngine,
        attrs: AttributeSet? = null,
    ) : this(context, attrs, engine, false)

    constructor(
        context: Context,
        config: ResonateConfig,
        attrs: AttributeSet? = null,
    ) : this(context, attrs, ResonateEngine(context, config), true)

    init {
        holder.addCallback(this)
        keepScreenOn = true
    }

    override fun surfaceCreated(holder: SurfaceHolder) = Unit

    override fun surfaceChanged(
        holder: SurfaceHolder,
        format: Int,
        width: Int,
        height: Int,
    ) {
        val surface = holder.surface
        if (surface == null || !surface.isValid || width <= 0 || height <= 0) return
        engine.surfaceChanged(
            surface,
            width,
            height,
            resources.displayMetrics.density,
        )
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        engine.surfaceDestroyed()
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        engine.resume()
    }

    override fun onDetachedFromWindow() {
        engine.pause()
        super.onDetachedFromWindow()
    }

    /** Forward host pause; safe to call explicitly from custom Activity hosts. */
    fun onHostPause() {
        engine.pause()
    }

    /** Forward host resume; safe to call explicitly from custom Activity hosts. */
    fun onHostResume() {
        engine.resume()
    }

    /** Release the engine when this view owns it. */
    fun close() {
        if (ownsEngine) {
            engine.close()
        }
    }
}
