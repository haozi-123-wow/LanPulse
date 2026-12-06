package com.lanpulse.lanpulse_app

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Build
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
    private val filesChannelName = "lanpulse/files"
    private val notifyChannelName = "lanpulse/notify"
    private val notificationChannelId = "lanpulse_transfers"
    private val io = Executors.newSingleThreadExecutor()
    private var channel: MethodChannel? = null
    private val pendingPaths = mutableListOf<String>()
    private var pendingPick: MethodChannel.Result? = null
    private val pickRequestCode = 4821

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

        val filesChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, filesChannelName)
        filesChannel.setMethodCallHandler { call, result ->
            if (call.method == "pickFiles") {
                if (pendingPick != null) {
                    result.error("BUSY", "文件选择器已打开", null)
                    return@setMethodCallHandler
                }
                pendingPick = result
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "*/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, call.argument<Boolean>("multiple") ?: true)
                }
                startActivityForResult(intent, pickRequestCode)
            } else {
                result.notImplemented()
            }
        }

        val notifyChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, notifyChannelName)
        notifyChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "show" -> {
                    showNotification(
                        call.argument<String>("title") ?: "LanPulse",
                        call.argument<String>("body") ?: "",
                    )
                    result.success(null)
                }
                "requestPermission" -> {
                    requestNotificationPermission()
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != pickRequestCode) {
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        val result = pendingPick
        pendingPick = null
        if (result == null) return
        if (resultCode != RESULT_OK || data == null) {
            result.success(emptyList<String>())
            return
        }
        val uris = mutableListOf<Uri>()
        data.clipData?.let { clip ->
            for (index in 0 until clip.itemCount) uris.add(clip.getItemAt(index).uri)
        }
        data.data?.let { if (uris.isEmpty()) uris.add(it) }
        if (uris.isEmpty()) {
            result.success(emptyList<String>())
            return
        }
        io.execute {
            val paths = uris.mapNotNull { copyToInbox(it) }
            runOnUiThread { result.success(paths) }
        }
    }

    private fun showNotification(title: String, body: String) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val notification = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            android.app.Notification.Builder(this, notificationChannelId)
        } else {
            @Suppress("DEPRECATION")
            android.app.Notification.Builder(this)
        }
        notification
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle(title)
            .setContentText(body)
            .setAutoCancel(true)
        manager.notify(System.currentTimeMillis().toInt(), notification.build())
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), 9001)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        createNotificationChannel()
        cleanupOldShareCache()
        handleIntent(intent)
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val existing = manager.getNotificationChannel(notificationChannelId)
            if (existing == null) {
                manager.createNotificationChannel(
                    NotificationChannel(
                        notificationChannelId,
                        "文件传输",
                        NotificationManager.IMPORTANCE_DEFAULT,
                    ),
                )
            }
        }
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
