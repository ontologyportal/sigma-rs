package org.ontologyportal.sigmakee

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding

class MainActivity : TauriActivity() {
  /** The work the page reports in flight (`SigmaAndroid.setBusy`), or null. */
  private var busy: String? = null
  private var onScreen = false
  private var askedForNotifications = false

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Edge-to-edge windows no longer resize for the keyboard; the system pans
    // the whole window instead, pushing the app bar off screen. Shrink the
    // content above the keyboard, and hand the page the insets left over.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val ime = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      view.updatePadding(bottom = ime)
      insets.inset(0, 0, 0, ime)
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    // The page drives proofs and audits, so its renderer must keep the app's
    // priority off screen, not drop to a cached process's.
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      webView.setRendererPriorityPolicy(WebView.RENDERER_PRIORITY_IMPORTANT, false)
    }
    webView.addJavascriptInterface(Bridge(), "SigmaAndroid")
    // An app's screens, not a page: no pinch or double-tap zoom. The system
    // font size still applies (textZoom).
    webView.settings.apply {
      setSupportZoom(false)
      builtInZoomControls = false
      displayZoomControls = false
    }
  }

  /** What the page may tell the app, as `window.SigmaAndroid`. */
  inner class Bridge {
    /** Whether long work (`label`, e.g. "Proving") is in flight. */
    @JavascriptInterface
    fun setBusy(isBusy: Boolean, label: String) {
      runOnUiThread { onBusy(if (isBusy) label else null) }
    }

    /** The page's theme, which the system bar icons must contrast with. */
    @JavascriptInterface
    fun setDarkTheme(dark: Boolean) {
      runOnUiThread {
        WindowCompat.getInsetsController(window, window.decorView).apply {
          isAppearanceLightStatusBars = !dark
          isAppearanceLightNavigationBars = !dark
        }
      }
    }
  }

  private fun onBusy(label: String?) {
    val was = busy
    busy = label
    if (label != null) askForNotifications()
    if (onScreen) return
    when {
      label != null -> BackgroundWorkService.start(this, label)
      was != null -> BackgroundWorkService.finished(this, was)
    }
  }

  /** Once per launch: notifications show the background work and its end. */
  private fun askForNotifications() {
    if (askedForNotifications || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
    askedForNotifications = true
    val permission = Manifest.permission.POST_NOTIFICATIONS
    if (ContextCompat.checkSelfPermission(this, permission) != PackageManager.PERMISSION_GRANTED) {
      ActivityCompat.requestPermissions(this, arrayOf(permission), 0)
    }
  }

  override fun onResume() {
    super.onResume()
    onScreen = true
    BackgroundWorkService.stop(this)
  }

  override fun onPause() {
    super.onPause()
    onScreen = false
    busy?.let { BackgroundWorkService.start(this, it) }
  }
}
