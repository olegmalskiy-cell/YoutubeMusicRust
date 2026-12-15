package com.ytmdesktop.app

import android.app.Dialog
import android.app.UiModeManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.PorterDuff
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.drawable.ColorDrawable
import android.media.AudioAttributes
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.media.PlaybackParams
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Choreographer
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.enableEdgeToEdge
import androidx.annotation.RequiresApi
import androidx.core.content.FileProvider
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.sin

class MainActivity : TauriActivity() {
  private var tauriWebView: WebView? = null
  private var loginDialog: Dialog? = null
  private var loginWebView: WebView? = null
  private var nativeAudioBridge: YtmAndroidAudio? = null
  private var nativeSnowBridge: YtmAndroidSnowBridge? = null
  private var tvSnowView: TvSnowView? = null
  private var isTvDevice: Boolean = false
  @Volatile private var safeTopDp: Int = 0
  @Volatile private var safeBottomDp: Int = 0
  @Volatile private var safeLeftDp: Int = 0
  @Volatile private var safeRightDp: Int = 0
  @Volatile private var loginDelivered: Boolean = false

  private fun detectTvDevice(): Boolean {
    return try {
      val uiModeManager = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
      val isUiModeTv = uiModeManager?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
      val hasLeanback = packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)
      isUiModeTv || hasLeanback
    } catch (_: Throwable) {
      false
    }
  }

  private fun buildSafeInsetsJson(): String {
    return "{\"top\":$safeTopDp,\"bottom\":$safeBottomDp,\"left\":$safeLeftDp,\"right\":$safeRightDp}"
  }

  private fun dispatchSafeInsetsToWebView() {
    val wv = tauriWebView ?: return
    val json = buildSafeInsetsJson()
    wv.post {
      try {
        wv.evaluateJavascript("window.__ytmOnSafeInsets && window.__ytmOnSafeInsets($json);", null)
      } catch (_: Throwable) {}
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    isTvDevice = detectTvDevice()
    requestedOrientation = if (isTvDevice) {
      ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
    } else {
      ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
    }
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Opaque dark window background so SurfaceFlinger skips alpha blending WebView against wallpaper.
    window.setBackgroundDrawable(ColorDrawable(Color.parseColor("#07070A")))
    // Keep display awake during active playback & lyrics, and lock hardware pipeline ON.
    window.addFlags(
      WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON or
        WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
    )
    // Capture system bars safe-area insets in dp so Phone UI avoids status bar & gesture nav overlap.
    ViewCompat.setOnApplyWindowInsetsListener(window.decorView) { _, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
      val density = resources.displayMetrics.density.coerceAtLeast(1f)
      val nextTop = kotlin.math.ceil(bars.top / density).toInt().coerceAtLeast(0)
      val nextBottom = kotlin.math.ceil(bars.bottom / density).toInt().coerceAtLeast(0)
      val nextLeft = kotlin.math.ceil(bars.left / density).toInt().coerceAtLeast(0)
      val nextRight = kotlin.math.ceil(bars.right / density).toInt().coerceAtLeast(0)
      if (
        nextTop != safeTopDp ||
        nextBottom != safeBottomDp ||
        nextLeft != safeLeftDp ||
        nextRight != safeRightDp
      ) {
        safeTopDp = nextTop
        safeBottomDp = nextBottom
        safeLeftDp = nextLeft
        safeRightDp = nextRight
        dispatchSafeInsetsToWebView()
      }
      insets
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    tauriWebView = webView
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      // Keep Chromium's renderer process at top priority under low-RAM scheduling.
      webView.setRendererPriorityPolicy(WebView.RENDERER_PRIORITY_IMPORTANT, false)
    }
    // Leave layerType at default LAYER_TYPE_NONE so WebView draws directly via DrawGLFunctor.
    webView.setBackgroundColor(Color.parseColor("#07070A"))
    webView.overScrollMode = View.OVER_SCROLL_NEVER
    webView.isVerticalScrollBarEnabled = false
    webView.isHorizontalScrollBarEnabled = false
    webView.settings.apply {
      mediaPlaybackRequiresUserGesture = false
      domStorageEnabled = true
      javaScriptEnabled = true
      cacheMode = WebSettings.LOAD_DEFAULT
      mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
    }
    webView.addJavascriptInterface(YtmAndroidPlatformBridge(), "YtmAndroidPlatform")
    webView.addJavascriptInterface(YtmAndroidAuthBridge(), "YtmAndroidAuth")
    val audioBridge = nativeAudioBridge ?: YtmAndroidAudio().also { nativeAudioBridge = it }
    webView.addJavascriptInterface(audioBridge, "YtmAndroidAudio")
    if (isTvDevice) {
      val snowBridge = nativeSnowBridge ?: YtmAndroidSnowBridge().also { nativeSnowBridge = it }
      webView.addJavascriptInterface(snowBridge, "YtmAndroidSnow")
      webView.post { attachTvSnowOverlay(webView) }
    }
    ViewCompat.requestApplyInsets(window.decorView)
  }

  private inner class YtmAndroidPlatformBridge {
    @JavascriptInterface
    fun isTv(): Boolean = isTvDevice

    @JavascriptInterface
    fun isPhone(): Boolean = !isTvDevice

    @JavascriptInterface
    fun getSafeInsetsJson(): String = buildSafeInsetsJson()

    @JavascriptInterface
    fun getDeviceInfoJson(): String {
      return JSONObject().apply {
        put("model", Build.MODEL ?: "Android")
        put("sdk", Build.VERSION.SDK_INT)
        put("androidVersion", Build.VERSION.RELEASE ?: "")
        put("isTv", isTvDevice)
      }.toString()
    }

    @JavascriptInterface
    fun moveToBackground() {
      runOnUiThread {
        try {
          moveTaskToBack(true)
        } catch (_: Throwable) {}
      }
    }
  }

  private fun attachTvSnowOverlay(webView: WebView) {
    try {
      val snow = tvSnowView ?: TvSnowView(this).also { tvSnowView = it }
      if (snow.parent != null) return
      val host = (webView.parent as? ViewGroup) ?: findViewById<ViewGroup>(android.R.id.content) ?: return
      val lp = if (host is FrameLayout) {
        FrameLayout.LayoutParams(
          ViewGroup.LayoutParams.MATCH_PARENT,
          ViewGroup.LayoutParams.MATCH_PARENT,
        )
      } else {
        ViewGroup.LayoutParams(
          ViewGroup.LayoutParams.MATCH_PARENT,
          ViewGroup.LayoutParams.MATCH_PARENT,
        )
      }
      host.addView(snow, lp)
      snow.bringToFront()
    } catch (_: Throwable) {}
  }

  override fun onResume() {
    super.onResume()
    tvSnowView?.setActivityPaused(false)
  }

  override fun onPause() {
    tvSnowView?.setActivityPaused(true)
    super.onPause()
  }

  override fun onStop() {
    tvSnowView?.setActivityPaused(true)
    super.onStop()
  }

  override fun onTrimMemory(level: Int) {
    super.onTrimMemory(level)
    // Only clear WebView disk/memory cache under extreme critical pressure — NEVER on RUNNING_LOW/MODERATE
    // which fire continuously on 1.4 GB Android TVs and cause repeated artwork re-decoding!
    if (level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE) {
      runOnUiThread {
        try {
          tauriWebView?.clearCache(false)
        } catch (_: Throwable) {}
      }
    }
  }

  override fun onDestroy() {
    tvSnowView?.releaseBitmaps()
    tvSnowView = null
    nativeSnowBridge = null
    nativeAudioBridge?.destroy()
    nativeAudioBridge = null
    dismissGoogleLoginDialog()
    super.onDestroy()
  }

  private inner class YtmAndroidSnowBridge {
    @JavascriptInterface
    fun setConfig(enabled: Boolean, preset: String?, paused: Boolean) {
      val safePreset = (preset ?: "winter_frost").trim().lowercase()
      runOnUiThread {
        val wv = tauriWebView
        if (tvSnowView == null && wv != null) {
          attachTvSnowOverlay(wv)
        }
        tvSnowView?.setConfig(enabled, safePreset, paused)
      }
    }
  }

  /**
   * Independent hardware-overlay SurfaceView for TV Winter Snow / Rain / Neon / Aurora particles.
   * Renders directly onto its own SurfaceFlinger overlay surface via Choreographer + lockHardwareCanvas()
   * so drawing 60 FPS snow NEVER invalidates ViewRootImpl and NEVER triggers WebView.DrawGLFunctor!
   */
  private class TvSnowView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {
    private data class Particle(
      var xFrac: Float,
      var yFrac: Float,
      val sizeDp: Float,
      val alphaInt: Int,
      val speedY: Float,
      val swayAmpDp: Float,
      val swayFreq: Float,
      var swayPhase: Float,
      val altColor: Boolean,
      val rainLenDp: Float,
    )

    private val density: Float = resources.displayMetrics.density.coerceAtLeast(1f)
    private val bitmapPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    private val rainPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
      style = Paint.Style.STROKE
      strokeCap = Paint.Cap.ROUND
      strokeWidth = 1.6f * density
    }
    private val dstRect = RectF()
    private val particles: Array<Particle>

    private val spriteCache = HashMap<String, Bitmap>(6)
    private var enabled: Boolean = false
    private var preset: String = "winter_frost"
    private var jsPaused: Boolean = false
    private var activityPaused: Boolean = false
    private var dialogHidden: Boolean = false
    private var surfaceReady: Boolean = false
    private var surfaceWidth: Int = 0
    private var surfaceHeight: Int = 0
    private var choreographerPosted: Boolean = false
    private var lastFrameNs: Long = 0L

    private val frameCallback = object : Choreographer.FrameCallback {
      override fun doFrame(frameTimeNanos: Long) {
        choreographerPosted = false
        if (!shouldAnimate() || !surfaceReady) {
          lastFrameNs = 0L
          return
        }
        drawFrame(frameTimeNanos)
        scheduleNextFrame()
      }
    }

    init {
      setZOrderOnTop(true)
      holder.setFormat(PixelFormat.TRANSLUCENT)
      holder.addCallback(this)
      isFocusable = false
      isFocusableInTouchMode = false
      isClickable = false
      isLongClickable = false
      importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
      visibility = GONE

      particles = Array(24) { i ->
        val h2 = halton(i + 3, 2)
        val h3 = halton(i + 5, 3)
        val h5 = halton(i + 7, 5)
        val h7 = halton(i + 11, 7)
        val sizeDp = 5.0f + h3 * 8.0f // 5dp..13dp
        val depthT = ((sizeDp - 5.0f) / 8.0f).coerceIn(0f, 1f)
        val alphaF = 0.25f + (0.35f * depthT + 0.25f * h5) // 0.25..0.85
        Particle(
          xFrac = 0.02f + h2 * 0.96f,
          yFrac = h7,
          sizeDp = sizeDp,
          alphaInt = (alphaF.coerceIn(0.22f, 0.88f) * 255f).toInt(),
          speedY = 0.032f + depthT * 0.044f + (i % 5) * 0.004f,
          swayAmpDp = 12f + (1f - depthT) * 18f + (i % 4) * 3.5f,
          swayFreq = 0.55f + (i % 7) * 0.12f,
          swayPhase = h5 * 6.283185f,
          altColor = (i and 1) == 1,
          rainLenDp = 15f + (i % 5) * 2.6f,
        )
      }
    }

    private fun halton(index: Int, base: Int): Float {
      var f = 1f
      var r = 0f
      var i = index
      while (i > 0) {
        f /= base.toFloat()
        r += f * (i % base).toFloat()
        i /= base
      }
      return r
    }

    private fun getBokehBitmap(key: String, inner: Int, mid: Int, outer: Int): Bitmap {
      spriteCache[key]?.let { if (!it.isRecycled) return it }
      val sz = 24
      val bmp = Bitmap.createBitmap(sz, sz, Bitmap.Config.ARGB_8888)
      val c = Canvas(bmp)
      val half = sz * 0.5f
      val p = Paint(Paint.ANTI_ALIAS_FLAG)
      p.shader = RadialGradient(
        half,
        half,
        half,
        intArrayOf(inner, mid, outer),
        floatArrayOf(0f, 0.44f, 1f),
        Shader.TileMode.CLAMP,
      )
      c.drawCircle(half, half, half, p)
      spriteCache[key] = bmp
      return bmp
    }

    private fun spriteFor(presetName: String, alt: Boolean): Bitmap {
      return when (presetName) {
        "cyberpunk_neon" -> if (alt) {
          getBokehBitmap("neon_m", Color.argb(255, 255, 72, 180), Color.argb(145, 255, 48, 168), Color.argb(0, 255, 48, 168))
        } else {
          getBokehBitmap("neon_c", Color.argb(255, 64, 236, 255), Color.argb(145, 42, 232, 255), Color.argb(0, 42, 232, 255))
        }
        "aurora_borealis" -> if (alt) {
          getBokehBitmap("aur_i", Color.argb(255, 130, 168, 255), Color.argb(145, 112, 152, 255), Color.argb(0, 112, 152, 255))
        } else {
          getBokehBitmap("aur_m", Color.argb(255, 84, 240, 198), Color.argb(145, 64, 232, 186), Color.argb(0, 64, 232, 186))
        }
        else -> getBokehBitmap("frost", Color.argb(255, 244, 250, 255), Color.argb(148, 212, 236, 255), Color.argb(0, 182, 220, 255))
      }
    }

    private fun hasParticles(): Boolean {
      return preset == "winter_frost" ||
        preset == "rainy_window" ||
        preset == "aurora_borealis" ||
        preset == "cyberpunk_neon"
    }

    private fun shouldBeVisible(): Boolean {
      return enabled && !dialogHidden && hasParticles()
    }

    private fun shouldAnimate(): Boolean {
      return shouldBeVisible() && !jsPaused && !activityPaused && visibility == VISIBLE
    }

    private fun scheduleNextFrame() {
      if (choreographerPosted || !shouldAnimate() || !surfaceReady) return
      choreographerPosted = true
      Choreographer.getInstance().postFrameCallback(frameCallback)
    }

    private fun stopChoreographer() {
      if (choreographerPosted) {
        choreographerPosted = false
        try {
          Choreographer.getInstance().removeFrameCallback(frameCallback)
        } catch (_: Throwable) {}
      }
      lastFrameNs = 0L
    }

    private fun lockOverlayCanvas(): Canvas? {
      if (!surfaceReady) return null
      return try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
          holder.lockHardwareCanvas()
        } else {
          holder.lockCanvas()
        }
      } catch (_: Throwable) {
        try {
          holder.lockCanvas()
        } catch (_: Throwable) {
          null
        }
      }
    }

    private fun clearSurfaceOnce() {
      if (!surfaceReady) return
      val canvas = lockOverlayCanvas() ?: return
      try {
        canvas.drawColor(Color.TRANSPARENT, PorterDuff.Mode.CLEAR)
      } catch (_: Throwable) {
      } finally {
        try {
          holder.unlockCanvasAndPost(canvas)
        } catch (_: Throwable) {}
      }
    }

    fun setConfig(nextEnabled: Boolean, nextPreset: String, nextPaused: Boolean) {
      enabled = nextEnabled
      preset = nextPreset
      jsPaused = nextPaused
      syncAnimationState()
    }

    fun setActivityPaused(paused: Boolean) {
      if (activityPaused == paused) return
      activityPaused = paused
      syncAnimationState()
    }

    fun setDialogHidden(hidden: Boolean) {
      if (dialogHidden == hidden) return
      dialogHidden = hidden
      syncAnimationState()
    }

    private fun syncAnimationState() {
      val vis = shouldBeVisible()
      if (!vis) {
        stopChoreographer()
        clearSurfaceOnce()
        if (visibility != GONE) visibility = GONE
        return
      }
      if (visibility != VISIBLE) visibility = VISIBLE
      if (shouldAnimate()) {
        if (surfaceReady) {
          lastFrameNs = 0L
          scheduleNextFrame()
        }
      } else {
        stopChoreographer()
        clearSurfaceOnce()
      }
    }

    override fun dispatchTouchEvent(event: MotionEvent?): Boolean = false
    override fun onTouchEvent(event: MotionEvent?): Boolean = false

    override fun surfaceCreated(holder: SurfaceHolder) {
      surfaceReady = true
      surfaceWidth = width
      surfaceHeight = height
      if (shouldAnimate()) {
        lastFrameNs = 0L
        scheduleNextFrame()
      } else {
        clearSurfaceOnce()
      }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
      surfaceWidth = width
      surfaceHeight = height
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
      surfaceReady = false
      stopChoreographer()
    }

    private fun drawFrame(nowNs: Long) {
      val w = (if (surfaceWidth > 0) surfaceWidth else width).toFloat()
      val h = (if (surfaceHeight > 0) surfaceHeight else height).toFloat()
      if (w <= 1f || h <= 1f) return

      val dt = if (lastFrameNs == 0L) 0.016f else ((nowNs - lastFrameNs) * 1e-9f).coerceIn(0.001f, 0.05f)
      lastFrameNs = nowNs

      val canvas = lockOverlayCanvas() ?: return
      try {
        canvas.drawColor(Color.TRANSPARENT, PorterDuff.Mode.CLEAR)
        val isRain = preset == "rainy_window"
        val isNeon = preset == "cyberpunk_neon"
        val bmpA = if (isRain) null else spriteFor(preset, false)
        val bmpB = if (isRain) null else spriteFor(preset, true)

        for (i in particles.indices) {
          val p = particles[i]
          if (isRain) {
            p.yFrac += (0.72f + p.speedY * 5.2f) * dt
            p.xFrac -= 0.075f * dt
            if (p.yFrac > 1.06f) {
              p.yFrac = -0.06f
              p.xFrac = ((p.xFrac + 0.37f) % 1.0f + 1.0f) % 1.0f
            }
            if (p.xFrac < -0.04f) p.xFrac += 1.08f
            val sx = p.xFrac * w
            val sy = p.yFrac * h
            val len = p.rainLenDp * density
            rainPaint.color = Color.argb((p.alphaInt * 0.72f).toInt().coerceIn(45, 195), 186, 218, 255)
            canvas.drawLine(sx, sy, sx - len * 0.16f, sy + len, rainPaint)
          } else {
            if (isNeon) {
              p.yFrac -= p.speedY * 0.85f * dt
              if (p.yFrac < -0.05f) p.yFrac = 1.05f
            } else {
              p.yFrac += p.speedY * dt
              if (p.yFrac > 1.05f) p.yFrac = -0.05f
            }
            p.swayPhase += p.swayFreq * dt
            val swayPx = sin(p.swayPhase.toDouble()).toFloat() * p.swayAmpDp * density
            val cx = p.xFrac * w + swayPx
            val cy = p.yFrac * h
            val halfSz = p.sizeDp * density * 0.5f
            dstRect.set(cx - halfSz, cy - halfSz, cx + halfSz, cy + halfSz)
            bitmapPaint.alpha = p.alphaInt
            val bmp = if (p.altColor) bmpB else bmpA
            if (bmp != null && !bmp.isRecycled) {
              canvas.drawBitmap(bmp, null, dstRect, bitmapPaint)
            }
          }
        }
      } catch (_: Throwable) {
      } finally {
        try {
          holder.unlockCanvasAndPost(canvas)
        } catch (_: Throwable) {}
      }
    }

    fun releaseBitmaps() {
      enabled = false
      stopChoreographer()
      for (bmp in spriteCache.values) {
        try {
          if (!bmp.isRecycled) bmp.recycle()
        } catch (_: Throwable) {}
      }
      spriteCache.clear()
    }
  }

  /**
   * Chunked HTTP Range MediaDataSource for googlevideo.com adaptive audio streams (`itag=140` / `251`):
   * googlevideo rejects plain non-Range GET/HEAD with HTTP 403, whereas 512 KB `Range: bytes=X-Y`
   * requests stream HTTP 206 immediately with instant seek & a bounded 6-chunk (~3 MB) LRU cache.
   */
  @RequiresApi(Build.VERSION_CODES.M)
  private class RangeHttpMediaDataSource(
    urlStr: String,
    private val userAgent: String,
    knownSize: Long,
  ) : MediaDataSource() {
    companion object {
      private const val CHUNK_SIZE = 512 * 1024
      private const val MAX_CACHED_CHUNKS = 6
      private const val CONNECT_TIMEOUT_MS = 5000
      private const val READ_TIMEOUT_MS = 8000
      private const val MAX_REDIRECTS = 3
    }

    @Volatile private var closed: Boolean = false
    @Volatile private var totalSize: Long = if (knownSize > 0L) knownSize else -1L
    @Volatile private var resolvedUrl: String = urlStr
    private val chunkLock = Any()
    private val chunkCache = object : LinkedHashMap<Long, ByteArray>(8, 0.75f, true) {
      override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Long, ByteArray>?): Boolean {
        return size > MAX_CACHED_CHUNKS
      }
    }

    private fun parseTotalSizeFromContentRange(header: String?): Long {
      if (header.isNullOrBlank()) return -1L
      val slash = header.lastIndexOf('/')
      if (slash < 0 || slash + 1 >= header.length) return -1L
      val parsed = header.substring(slash + 1).trim().toLongOrNull() ?: return -1L
      return if (parsed > 0L) parsed else -1L
    }

    @Throws(IOException::class)
    private fun openRangeConnection(rangeHeader: String): HttpURLConnection {
      var currentUrl = resolvedUrl
      for (hop in 0..MAX_REDIRECTS) {
        if (closed) throw IOException("DataSource closed")
        val conn = (URL(currentUrl).openConnection() as HttpURLConnection).apply {
          instanceFollowRedirects = false
          connectTimeout = CONNECT_TIMEOUT_MS
          readTimeout = READ_TIMEOUT_MS
          requestMethod = "GET"
          useCaches = false
          setRequestProperty("Range", rangeHeader)
          setRequestProperty("Accept-Encoding", "identity")
          if (userAgent.isNotBlank()) {
            setRequestProperty("User-Agent", userAgent)
          }
        }
        val code = conn.responseCode
        if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
          val loc = conn.getHeaderField("Location")
          conn.disconnect()
          if (loc.isNullOrBlank() || hop == MAX_REDIRECTS) {
            throw IOException("HTTP $code redirect failed")
          }
          currentUrl = URL(URL(currentUrl), loc).toString()
          continue
        }
        resolvedUrl = currentUrl
        return conn
      }
      throw IOException("Too many redirects")
    }

    @Throws(IOException::class)
    override fun getSize(): Long {
      if (closed) return -1L
      if (totalSize > 0L) return totalSize
      var conn: HttpURLConnection? = null
      try {
        conn = openRangeConnection("bytes=0-0")
        val code = conn.responseCode
        if (code >= 400) {
          throw IOException("HTTP $code")
        }
        if (code == 206) {
          val parsed = parseTotalSizeFromContentRange(conn.getHeaderField("Content-Range"))
          if (parsed > 0L) totalSize = parsed
        } else if (code == 200) {
          val cl = conn.contentLengthLong
          if (cl > 0L) totalSize = cl
        }
      } catch (_: Throwable) {
        return -1L
      } finally {
        try {
          conn?.disconnect()
        } catch (_: Throwable) {}
      }
      return totalSize
    }

    @Throws(IOException::class)
    private fun fetchChunk(chunkIdx: Long): ByteArray? {
      if (closed) return null
      synchronized(chunkLock) {
        chunkCache[chunkIdx]?.let { return it }
      }
      val chunkStart = chunkIdx * CHUNK_SIZE.toLong()
      val known = totalSize
      if (known > 0L && chunkStart >= known) return null
      val chunkEnd = if (known > 0L) {
        minOf(chunkStart + CHUNK_SIZE.toLong() - 1L, known - 1L)
      } else {
        chunkStart + CHUNK_SIZE.toLong() - 1L
      }
      val expectedLen = (chunkEnd - chunkStart + 1L).toInt().coerceAtMost(CHUNK_SIZE)

      var conn: HttpURLConnection? = null
      try {
        conn = openRangeConnection("bytes=$chunkStart-$chunkEnd")
        val code = conn.responseCode
        if (code >= 400) {
          throw IOException("HTTP $code")
        }
        if (code != 206 && code != 200) {
          throw IOException("Unexpected HTTP $code")
        }
        if (code == 206 && totalSize <= 0L) {
          val parsed = parseTotalSizeFromContentRange(conn.getHeaderField("Content-Range"))
          if (parsed > 0L) totalSize = parsed
        } else if (code == 200 && totalSize <= 0L && conn.contentLengthLong > 0L) {
          totalSize = conn.contentLengthLong
        }

        val out = ByteArrayOutputStream(expectedLen.coerceAtLeast(4096))
        val tmp = ByteArray(16 * 1024)
        conn.inputStream.use { input ->
          var remaining = CHUNK_SIZE
          while (!closed && remaining > 0) {
            val n = input.read(tmp, 0, minOf(tmp.size, remaining))
            if (n < 0) break
            if (n > 0) {
              out.write(tmp, 0, n)
              remaining -= n
            }
          }
        }
        if (closed) return null
        val bytes = out.toByteArray()
        if (bytes.isNotEmpty()) {
          synchronized(chunkLock) {
            if (!closed) {
              chunkCache[chunkIdx] = bytes
            }
          }
        }
        return bytes
      } finally {
        try {
          conn?.disconnect()
        } catch (_: Throwable) {}
      }
    }

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
      if (closed || position < 0L) return -1
      if (size <= 0) return 0
      return try {
        val sz = if (totalSize > 0L) totalSize else getSize()
        if (sz > 0L && position >= sz) return -1
        var totalRead = 0
        while (totalRead < size && !closed) {
          val curPos = position + totalRead
          val curTotal = totalSize
          if (curTotal > 0L && curPos >= curTotal) break
          val chunkIdx = curPos / CHUNK_SIZE.toLong()
          val inChunkOffset = (curPos % CHUNK_SIZE.toLong()).toInt()
          val chunk = fetchChunk(chunkIdx) ?: break
          if (inChunkOffset >= chunk.size) break
          val copyLen = minOf(size - totalRead, chunk.size - inChunkOffset)
          System.arraycopy(chunk, inChunkOffset, buffer, offset + totalRead, copyLen)
          totalRead += copyLen
          if (chunk.size < CHUNK_SIZE) break
        }
        if (totalRead > 0) totalRead else -1
      } catch (e: Throwable) {
        Log.w("YtmAndroidAudio", "RangeHttpMediaDataSource readAt($position) failed: ${e.message}")
        -1
      }
    }

    override fun close() {
      closed = true
      synchronized(chunkLock) {
        chunkCache.clear()
      }
    }
  }

  /**
   * Zero-video native Android TV audio engine backed by a single reusable android.media.MediaPlayer
   * on a dedicated background HandlerThread (0 ms UI thread blocking, ~5 MB RAM vs 250 MB YouTube IFrame!).
   */
  private inner class YtmAndroidAudio {
    private var workerThread: HandlerThread? = null
    private var workerHandler: Handler? = null
    private var mediaPlayer: MediaPlayer? = null
    private var activeDataSource: MediaDataSource? = null
    private var isPrepared: Boolean = false

    private fun closeActiveDataSource() {
      val ds = activeDataSource
      activeDataSource = null
      if (ds != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
        try {
          ds.close()
        } catch (_: Throwable) {}
      }
    }

    private val loadGen = AtomicLong(0L)
    @Volatile private var snapReqId: Int = 0
    @Volatile private var snapState: String = "idle"
    @Volatile private var snapPosMs: Long = 0L
    @Volatile private var snapPosAtElapsedMs: Long = 0L
    @Volatile private var snapDurMs: Long = 0L
    @Volatile private var snapBufFrac: Double = 0.0
    @Volatile private var snapRate: Float = 1.0f

    @Volatile private var desiredAutoplay: Boolean = false
    @Volatile private var desiredVolume: Float = 0.85f
    @Volatile private var desiredRate: Float = 1.0f

    private val syncTicker = object : Runnable {
      override fun run() {
        val mp = mediaPlayer ?: return
        if (!isPrepared || snapState != "playing") return
        try {
          if (mp.isPlaying) {
            snapPosMs = mp.currentPosition.toLong().coerceAtLeast(0L)
            snapPosAtElapsedMs = SystemClock.elapsedRealtime()
            val d = mp.duration.toLong()
            if (d > 0L) snapDurMs = d
            workerHandler?.postDelayed(this, 450L)
          }
        } catch (_: Throwable) {}
      }
    }

    @Synchronized
    private fun ensureWorker(): Handler {
      workerHandler?.let { return it }
      val t = HandlerThread("YtmAudioWorker").apply { start() }
      val h = Handler(t.looper)
      workerThread = t
      workerHandler = h
      return h
    }

    private fun emitJsEvent(
      type: String,
      reqId: Int,
      posSecs: Double,
      durSecs: Double,
      errorCode: Int = 0,
      errorMsg: String = "",
    ) {
      val mainWv = tauriWebView ?: return
      val obj = JSONObject().apply {
        put("type", type)
        put("reqId", reqId)
        put("positionSecs", posSecs)
        put("durationSecs", durSecs)
        put("bufferedFrac", snapBufFrac)
        if (errorCode != 0) put("code", errorCode)
        if (errorMsg.isNotEmpty()) put("message", errorMsg)
      }
      val payload = obj.toString()
      mainWv.post {
        try {
          mainWv.evaluateJavascript(
            "window.__ytmNativeAudioEvent && window.__ytmNativeAudioEvent($payload);",
            null,
          )
        } catch (_: Throwable) {}
      }
    }

    private fun applyParamsLocked(mp: MediaPlayer) {
      val v = desiredVolume.coerceIn(0f, 1f)
      try {
        mp.setVolume(v, v)
      } catch (_: Throwable) {}
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && isPrepared) {
        val r = desiredRate.coerceIn(0.5f, 2.0f)
        try {
          val params = mp.playbackParams ?: PlaybackParams()
          if (kotlin.math.abs(params.speed - r) > 0.01f) {
            params.speed = r
            mp.playbackParams = params
          }
          snapRate = r
        } catch (_: Throwable) {
          snapRate = 1.0f
        }
      }
    }

    @JavascriptInterface
    fun load(
      reqId: Int,
      url: String,
      userAgent: String,
      contentLength: Long,
      startSecs: Double,
      autoplay: Boolean,
      volume01: Float,
      playbackRate: Float,
    ) {
      val gen = loadGen.incrementAndGet()
      val safeStartMs = (startSecs.coerceAtLeast(0.0) * 1000.0).toLong()
      val safeVol = volume01.coerceIn(0f, 1f)
      val safeRate = playbackRate.coerceIn(0.5f, 2.0f)

      snapReqId = reqId
      snapState = "loading"
      snapPosMs = safeStartMs
      snapPosAtElapsedMs = SystemClock.elapsedRealtime()
      snapDurMs = 0L
      snapBufFrac = 0.0
      snapRate = safeRate
      desiredAutoplay = autoplay
      desiredVolume = safeVol
      desiredRate = safeRate

      val h = ensureWorker()
      h.removeCallbacks(syncTicker)
      h.post {
        if (loadGen.get() != gen) return@post
        isPrepared = false
        try {
          val mp = mediaPlayer ?: MediaPlayer().also { mediaPlayer = it }
          closeActiveDataSource()
          try {
            mp.reset()
          } catch (_: Throwable) {
            try {
              mp.release()
            } catch (_: Throwable) {}
            val fresh = MediaPlayer()
            mediaPlayer = fresh
          }
          val activeMp = mediaPlayer ?: return@post
          activeMp.setAudioAttributes(
            AudioAttributes.Builder()
              .setUsage(AudioAttributes.USAGE_MEDIA)
              .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
              .build(),
          )
          activeMp.setOnPreparedListener { player ->
            if (loadGen.get() != gen) return@setOnPreparedListener
            isPrepared = true
            val durMs = player.duration.toLong().coerceAtLeast(0L)
            snapDurMs = durMs
            if (safeStartMs > 500L && (durMs == 0L || safeStartMs < durMs)) {
              try {
                player.seekTo(safeStartMs.toInt())
              } catch (_: Throwable) {}
            }
            snapPosMs = safeStartMs
            snapPosAtElapsedMs = SystemClock.elapsedRealtime()
            applyParamsLocked(player)

            if (desiredAutoplay) {
              try {
                player.start()
                Log.i("YtmAndroidAudio", "MediaPlayer started reqId=$reqId durMs=$durMs size=$contentLength")
                snapState = "playing"
                snapPosAtElapsedMs = SystemClock.elapsedRealtime()
                h.removeCallbacks(syncTicker)
                h.postDelayed(syncTicker, 450L)
                emitJsEvent("playing", reqId, snapPosMs / 1000.0, durMs / 1000.0)
              } catch (e: Throwable) {
                snapState = "error"
                emitJsEvent("error", reqId, snapPosMs / 1000.0, durMs / 1000.0, -1, e.message ?: "start_failed")
              }
            } else {
              snapState = "paused"
              emitJsEvent("paused", reqId, snapPosMs / 1000.0, durMs / 1000.0)
            }
          }
          activeMp.setOnCompletionListener {
            if (loadGen.get() != gen) return@setOnCompletionListener
            h.removeCallbacks(syncTicker)
            snapState = "ended"
            if (snapDurMs > 0L) snapPosMs = snapDurMs
            snapPosAtElapsedMs = SystemClock.elapsedRealtime()
            emitJsEvent("ended", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0)
          }
          activeMp.setOnBufferingUpdateListener { _, percent ->
            if (loadGen.get() != gen) return@setOnBufferingUpdateListener
            snapBufFrac = (percent.coerceIn(0, 100)) / 100.0
          }
          activeMp.setOnInfoListener { _, what, _ ->
            if (loadGen.get() != gen) return@setOnInfoListener false
            if (what == MediaPlayer.MEDIA_INFO_BUFFERING_START) {
              emitJsEvent("buffering", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0)
            } else if (what == MediaPlayer.MEDIA_INFO_BUFFERING_END && desiredAutoplay) {
              snapPosAtElapsedMs = SystemClock.elapsedRealtime()
              emitJsEvent("playing", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0)
            }
            false
          }
          activeMp.setOnErrorListener { _, what, extra ->
            if (loadGen.get() != gen) return@setOnErrorListener true
            isPrepared = false
            h.removeCallbacks(syncTicker)
            snapState = "error"
            Log.w("YtmAndroidAudio", "MediaPlayer error reqId=$reqId what=$what extra=$extra")
            emitJsEvent("error", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0, what, "MediaPlayer error ($what/$extra)")
            true
          }
          if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            val ds = RangeHttpMediaDataSource(url, userAgent, contentLength)
            activeDataSource = ds
            activeMp.setDataSource(ds)
          } else {
            val headers = HashMap<String, String>(1)
            if (userAgent.isNotBlank()) headers["User-Agent"] = userAgent
            activeMp.setDataSource(applicationContext, Uri.parse(url), headers)
          }
          activeMp.prepareAsync()
        } catch (e: Throwable) {
          if (loadGen.get() != gen) return@post
          isPrepared = false
          snapState = "error"
          Log.w("YtmAndroidAudio", "MediaPlayer prepare_failed reqId=$reqId: ${e.message}")
          emitJsEvent("error", reqId, safeStartMs / 1000.0, 0.0, -2, e.message ?: "prepare_failed")
        }
      }
    }

    @JavascriptInterface
    fun play() {
      desiredAutoplay = true
      val h = workerHandler ?: return
      val reqId = snapReqId
      h.post {
        val mp = mediaPlayer ?: return@post
        if (!isPrepared) return@post
        try {
          applyParamsLocked(mp)
          if (!mp.isPlaying) mp.start()
          snapPosMs = mp.currentPosition.toLong().coerceAtLeast(0L)
          snapPosAtElapsedMs = SystemClock.elapsedRealtime()
          snapState = "playing"
          h.removeCallbacks(syncTicker)
          h.postDelayed(syncTicker, 450L)
          emitJsEvent("playing", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0)
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun pause() {
      desiredAutoplay = false
      val h = workerHandler ?: return
      val reqId = snapReqId
      h.removeCallbacks(syncTicker)
      h.post {
        val mp = mediaPlayer ?: return@post
        if (!isPrepared) {
          snapState = "paused"
          return@post
        }
        try {
          if (mp.isPlaying) mp.pause()
          snapPosMs = mp.currentPosition.toLong().coerceAtLeast(0L)
          snapPosAtElapsedMs = SystemClock.elapsedRealtime()
          snapState = "paused"
          emitJsEvent("paused", reqId, snapPosMs / 1000.0, snapDurMs / 1000.0)
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun seekTo(secs: Double) {
      val targetMs = (secs.coerceAtLeast(0.0) * 1000.0).toLong()
      snapPosMs = targetMs
      snapPosAtElapsedMs = SystemClock.elapsedRealtime()
      val h = workerHandler ?: return
      h.post {
        val mp = mediaPlayer ?: return@post
        if (!isPrepared) return@post
        try {
          val clamped = if (snapDurMs > 0L) targetMs.coerceAtMost(snapDurMs) else targetMs
          mp.seekTo(clamped.toInt())
          snapPosMs = clamped
          snapPosAtElapsedMs = SystemClock.elapsedRealtime()
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun setVolume(vol01: Float) {
      val v = vol01.coerceIn(0f, 1f)
      desiredVolume = v
      val h = workerHandler ?: return
      h.post {
        val mp = mediaPlayer ?: return@post
        try {
          mp.setVolume(v, v)
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun setPlaybackRate(rate: Float) {
      val r = rate.coerceIn(0.5f, 2.0f)
      desiredRate = r
      val h = workerHandler ?: return
      h.post {
        val mp = mediaPlayer ?: return@post
        if (!isPrepared || Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return@post
        try {
          val wasPlaying = mp.isPlaying
          val params = mp.playbackParams ?: PlaybackParams()
          params.speed = r
          mp.playbackParams = params
          if (!wasPlaying && mp.isPlaying) mp.pause()
          snapRate = r
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun stop() {
      loadGen.incrementAndGet()
      desiredAutoplay = false
      snapState = "idle"
      snapPosMs = 0L
      snapDurMs = 0L
      snapBufFrac = 0.0
      val h = workerHandler ?: return
      h.removeCallbacks(syncTicker)
      h.post {
        isPrepared = false
        closeActiveDataSource()
        val mp = mediaPlayer ?: return@post
        try {
          mp.reset()
        } catch (_: Throwable) {}
      }
    }

    @JavascriptInterface
    fun getStateJson(): String {
      val st = snapState
      var posMs = snapPosMs
      if (st == "playing") {
        val delta = (SystemClock.elapsedRealtime() - snapPosAtElapsedMs).coerceAtLeast(0L)
        posMs += (delta.toDouble() * snapRate.toDouble()).toLong()
        if (snapDurMs > 0L && posMs > snapDurMs) posMs = snapDurMs
      }
      val posSecs = posMs / 1000.0
      val durSecs = snapDurMs / 1000.0
      return "{\"reqId\":$snapReqId,\"state\":\"$st\",\"positionSecs\":$posSecs,\"durationSecs\":$durSecs,\"bufferedFrac\":$snapBufFrac}"
    }

    fun destroy() {
      loadGen.incrementAndGet()
      desiredAutoplay = false
      snapState = "idle"
      val h = workerHandler
      val t = workerThread
      workerHandler = null
      workerThread = null
      if (h != null) {
        h.removeCallbacks(syncTicker)
        h.post {
          isPrepared = false
          closeActiveDataSource()
          try {
            mediaPlayer?.release()
          } catch (_: Throwable) {}
          mediaPlayer = null
          t?.quitSafely()
        }
      } else {
        closeActiveDataSource()
        try {
          mediaPlayer?.release()
        } catch (_: Throwable) {}
        mediaPlayer = null
        t?.quitSafely()
      }
    }
  }

  private inner class YtmAndroidAuthBridge {
    @JavascriptInterface
    fun openGoogleLogin(selectAccount: Boolean) {
      runOnUiThread {
        showGoogleLoginDialog(selectAccount)
      }
    }

    @JavascriptInterface
    fun closeGoogleLogin() {
      runOnUiThread {
        dismissGoogleLoginDialog()
      }
    }

    @JavascriptInterface
    fun exitApp() {
      runOnUiThread {
        finish()
      }
    }

    @JavascriptInterface
    fun getApkCacheDir(): String {
      return cacheDir.absolutePath
    }

    @JavascriptInterface
    fun installUpdateApk(apkPath: String): Boolean {
      val file = File(apkPath)
      if (!file.exists() || !file.isFile) {
        return false
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !packageManager.canRequestPackageInstalls()) {
        runOnUiThread {
          try {
            val intent = Intent(
              Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
              Uri.parse("package:$packageName"),
            ).apply {
              addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(intent)
          } catch (_: Throwable) {}
        }
        return false
      }
      return try {
        val uri = FileProvider.getUriForFile(
          this@MainActivity,
          "${BuildConfig.APPLICATION_ID}.fileprovider",
          file,
        )
        val intent = Intent(Intent.ACTION_VIEW).apply {
          setDataAndType(uri, "application/vnd.android.package-archive")
          addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        runOnUiThread {
          try {
            startActivity(intent)
          } catch (_: Throwable) {}
        }
        true
      } catch (_: Throwable) {
        false
      }
    }
  }

  private fun buildCleanChromeUserAgent(rawUa: String?): String {
    val base = (rawUa ?: "").ifBlank {
      "Mozilla/5.0 (Linux; Android 11; TV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36"
    }
    // Strip WebView marker "; wv" and "Version/x.y" so accounts.google.com allows normal sign-in.
    var cleaned = base
      .replace("; wv", "")
      .replace(Regex("Version/\\d+(?:\\.\\d+)*\\s*"), "")
      .replace(Regex("\\s{2,}"), " ")
      .trim()
    if (!cleaned.contains("Chrome/")) {
      cleaned = "Mozilla/5.0 (Linux; Android 11; TV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36"
    }
    return cleaned
  }

  private fun mergeCookies(vararg rawLists: String?): String {
    val map = LinkedHashMap<String, String>()
    for (raw in rawLists) {
      if (raw.isNullOrBlank()) continue
      for (part in raw.split(";")) {
        val trimmed = part.trim()
        val eq = trimmed.indexOf('=')
        if (eq > 0) {
          val k = trimmed.substring(0, eq).trim()
          val v = trimmed.substring(eq + 1).trim()
          if (k.isNotEmpty() && v.isNotEmpty()) {
            map[k] = v
          }
        }
      }
    }
    return map.entries.joinToString("; ") { "${it.key}=${it.value}" }
  }

  private fun tryCaptureYtmCookies(urlStr: String?) {
    if (loginDelivered || urlStr.isNullOrBlank()) return
    val host = try {
      Uri.parse(urlStr).host?.lowercase() ?: ""
    } catch (_: Throwable) {
      ""
    }
    if (host != "music.youtube.com") return

    val cm = CookieManager.getInstance()
    val merged = mergeCookies(
      cm.getCookie("https://www.youtube.com"),
      cm.getCookie("https://music.youtube.com"),
    )
    val hasSapisid = merged.contains("SAPISID=") || merged.contains("__Secure-3PAPISID=")
    val hasSid = merged.contains("SID=") || merged.contains("__Secure-3PSID=")
    if (!hasSapisid || !hasSid) return

    loginDelivered = true
    try {
      cm.flush()
    } catch (_: Throwable) {}

    dismissGoogleLoginDialog()
    val quoted = JSONObject.quote(merged)
    val mainWv = tauriWebView
    mainWv?.post {
      mainWv.evaluateJavascript(
        "window.__ytmOnAndroidGoogleCookies && window.__ytmOnAndroidGoogleCookies($quoted);",
        null,
      )
    }
  }

  private fun showGoogleLoginDialog(selectAccount: Boolean) {
    dismissGoogleLoginDialog()
    loginDelivered = false
    // Hide setZOrderOnTop(true) SurfaceView snow overlay while the login dialog is visible.
    tvSnowView?.setDialogHidden(true)

    val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      setBackgroundColor(Color.parseColor("#0B0C12"))
      layoutParams = ViewGroup.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.MATCH_PARENT,
      )
    }

    val topBar = LinearLayout(this).apply {
      orientation = LinearLayout.HORIZONTAL
      gravity = Gravity.CENTER_VERTICAL
      setBackgroundColor(Color.parseColor("#121420"))
      setPadding(24, 12, 24, 12)
    }
    val title = TextView(this).apply {
      text = if (selectAccount) "Add Google Account — YouTube Music" else "Sign in with Google — YouTube Music"
      setTextColor(Color.WHITE)
      textSize = 16f
      layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
    }
    val closeBtn = Button(this).apply {
      text = "Cancel"
      setTextColor(Color.WHITE)
      setBackgroundColor(Color.parseColor("#2A2E42"))
      isFocusable = true
      setOnClickListener { dismissGoogleLoginDialog() }
    }
    topBar.addView(title)
    topBar.addView(closeBtn)

    val wv = WebView(this).apply {
      layoutParams = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        0,
        1f,
      )
      isFocusable = true
      isFocusableInTouchMode = true
      settings.apply {
        javaScriptEnabled = true
        domStorageEnabled = true
        databaseEnabled = true
        setSupportMultipleWindows(false)
        mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
        userAgentString = buildCleanChromeUserAgent(userAgentString)
      }
    }

    val cm = CookieManager.getInstance()
    cm.setAcceptCookie(true)
    cm.setAcceptThirdPartyCookies(wv, true)
    if (selectAccount) {
      cm.removeAllCookies(null)
      cm.flush()
    }

    wv.webViewClient = object : WebViewClient() {
      override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
        val url = request?.url?.toString()
        tryCaptureYtmCookies(url)
        return false
      }

      override fun onPageFinished(view: WebView?, url: String?) {
        super.onPageFinished(view, url)
        tryCaptureYtmCookies(url)
      }
    }

    root.addView(topBar)
    root.addView(wv)
    dialog.setContentView(root)
    dialog.setCancelable(true)
    dialog.setOnCancelListener { dismissGoogleLoginDialog() }
    dialog.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)

    val targetUrl = if (selectAccount) {
      "https://accounts.google.com/AccountChooser?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F&prompt=select_account"
    } else {
      "https://accounts.google.com/ServiceLogin?service=youtube&uilel=3&passive=true&continue=https%3A%2F%2Fmusic.youtube.com%2F"
    }

    loginDialog = dialog
    loginWebView = wv
    dialog.show()
    wv.requestFocus()
    wv.loadUrl(targetUrl)
  }

  private fun dismissGoogleLoginDialog() {
    val wv = loginWebView
    loginWebView = null
    if (wv != null) {
      try {
        wv.stopLoading()
        wv.loadUrl("about:blank")
        wv.destroy()
      } catch (_: Throwable) {}
    }
    val dlg = loginDialog
    loginDialog = null
    if (dlg != null && dlg.isShowing) {
      try {
        dlg.dismiss()
      } catch (_: Throwable) {}
    }
    tvSnowView?.setDialogHidden(false)
  }

  override fun dispatchKeyEvent(event: KeyEvent): Boolean {
    if (event.action == KeyEvent.ACTION_DOWN) {
      if (event.keyCode == KeyEvent.KEYCODE_BACK) {
        if (loginDialog?.isShowing == true) {
          dismissGoogleLoginDialog()
          return true
        }
        val wv = tauriWebView
        if (wv != null) {
          if (isTvDevice) {
            wv.post {
              wv.evaluateJavascript("window.__ytmTvKey && window.__ytmTvKey('Back');", null)
            }
          } else {
            wv.post {
              wv.evaluateJavascript("window.__ytmMobileBack && window.__ytmMobileBack();", null)
            }
          }
          return true
        }
      }
      val mapped: String? = when (event.keyCode) {
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE -> "PlayPause"
        KeyEvent.KEYCODE_MEDIA_PLAY -> "Play"
        KeyEvent.KEYCODE_MEDIA_PAUSE -> "Pause"
        KeyEvent.KEYCODE_MEDIA_NEXT -> "Next"
        KeyEvent.KEYCODE_MEDIA_PREVIOUS -> "Prev"
        else -> null
      }
      if (mapped != null) {
        val wv = tauriWebView
        if (wv != null) {
          wv.post {
            if (isTvDevice) {
              wv.evaluateJavascript("window.__ytmTvKey && window.__ytmTvKey('$mapped');", null)
            } else {
              wv.evaluateJavascript("window.__ytmMobileMediaKey && window.__ytmMobileMediaKey('$mapped');", null)
            }
          }
          return true
        }
      }
    }
    return super.dispatchKeyEvent(event)
  }

  @Deprecated("Deprecated in Java")
  override fun onBackPressed() {
    if (loginDialog?.isShowing == true) {
      dismissGoogleLoginDialog()
      return
    }
    val wv = tauriWebView
    if (!isTvDevice && wv != null) {
      wv.post {
        wv.evaluateJavascript("window.__ytmMobileBack && window.__ytmMobileBack();", null)
      }
      return
    }
    @Suppress("DEPRECATION")
    super.onBackPressed()
  }
}
