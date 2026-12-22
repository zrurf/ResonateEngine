package dev.resonate.wrapper

import android.app.Activity
import android.os.Bundle
import android.view.Window
import android.view.WindowManager
import java.io.File

/**
 * Convenience full-window standalone host. Embedding applications that need a
 * custom Activity, Fragment, or GameActivity host should use [ResonateView]
 * and [ResonateEngine] directly.
 */
open class ResonateActivity : Activity() {
    private var resonateView: ResonateView? = null

    protected open fun createConfig(): ResonateConfig =
        ResonateConfig(contentRoot = File(filesDir, "resonate"))

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestWindowFeature(Window.FEATURE_NO_TITLE)
        window.addFlags(
            WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON or
                WindowManager.LayoutParams.FLAG_FULLSCREEN,
        )
        val view = ResonateView(this, createConfig())
        resonateView = view
        setContentView(view)
    }

    override fun onResume() {
        super.onResume()
        resonateView?.onHostResume()
    }

    override fun onPause() {
        resonateView?.onHostPause()
        super.onPause()
    }

    override fun onDestroy() {
        resonateView?.close()
        resonateView = null
        super.onDestroy()
    }
}
