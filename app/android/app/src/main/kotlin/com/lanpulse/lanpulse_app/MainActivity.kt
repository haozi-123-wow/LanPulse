package com.lanpulse.lanpulse_app

import android.content.Intent
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.FileOutputStream
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Android 系统分享入口：ACTION_SEND / ACTION_SEND_MULTIPLE。
 *
 * content:// 由本类流式拷贝到 cacheDir/share_inbox/<uuid>/，再通过
 * MethodChannel("lanpulse/share") 把路径和 cleanupSource=true 交给 Dart。
 */
class MainActivity : FlutterActivity() {
    private val channelName = "lanpulse/share"
    private val io = Executors.newSingleThreadExecutor()
    private var channel: MethodChannel? = null
    private val pendingPaths = mutableListOf<String>()

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val methodChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, channelName)
        channel = methodChannel
        // 冷启动时 Dart 尚未注册回调，不能直接 push；由 Dart 初始化完成后主动拉取。
        methodChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "getInitialSharedFiles" -> {
                    val batch = pendingPaths.toList()
                    pendingPaths.clear()
                    result.success(batch)
                }
                else -> result.notImplemented()
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        cleanupOldShareCache()
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent)
    }

    private fun handleIntent(intent: Intent?) {
        if (intent == null) return
        if (intent.action != Intent.ACTION_SEND && intent.action != Intent.ACTION_SEND_MULTIPLE) return
        val uris: List<Uri> = when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM) as? Uri)
            else ->
                intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM) ?: emptyList()
        }
        if (uris.isEmpty()) return
        io.execute {
            val paths = uris.mapNotNull { copyToInbox(it) }
            runOnUiThread { push(paths) }
        }
    }

    private fun copyToInbox(uri: Uri): String? {
        return try {
            val name = displayName(uri) ?: "shared-${System.currentTimeMillis()}"
            val dir = File(cacheDir, "share_inbox/${UUID.randomUUID()}")
            dir.mkdirs()
            val target = File(dir, name.replace('/', '_'))
            contentResolver.openInputStream(uri)?.use { input ->
                FileOutputStream(target).use { output -> input.copyTo(output, 128 * 1024) }
            } ?: return null
            target.absolutePath
        } catch (error: Exception) {
            null
        }
    }

    private fun displayName(uri: Uri): String? {
        if (uri.scheme == "file") return uri.lastPathSegment
        var cursor: Cursor? = null
        return try {
            cursor = contentResolver.query(uri, null, null, null, null)
            if (cursor != null && cursor.moveToFirst()) {
                val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (index >= 0) cursor.getString(index) else null
            } else null
        } finally {
            cursor?.close()
        }
    }

    private fun push(paths: List<String>) {
        if (paths.isEmpty()) return
        val channel = channel
        if (channel == null) {
            pendingPaths.addAll(paths)
            return
        }
        channel.invokeMethod(
            "shareFiles",
            mapOf("paths" to paths, "cleanupSource" to true),
            object : MethodChannel.Result {
                override fun success(result: Any?) = Unit
                override fun error(code: String, message: String?, details: Any?) {
                    pendingPaths.addAll(paths)
                }
                override fun notImplemented() {
                    // Dart 侧尚未注册处理器：留在队列里，等它主动拉取。
                    pendingPaths.addAll(paths)
                }
            },
        )
    }

    private fun flushPending() {
        if (pendingPaths.isEmpty()) return
        val batch = pendingPaths.toList()
        pendingPaths.clear()
        push(batch)
    }

    private fun cleanupOldShareCache() {
        io.execute {
            val root = File(cacheDir, "share_inbox")
            val cutoff = System.currentTimeMillis() - 24L * 60 * 60 * 1000
            root.listFiles()?.forEach { dir ->
                if (dir.lastModified() < cutoff) dir.deleteRecursively()
            }
        }
    }
}
