package com.lanpulse.lanpulse_app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.content.ContentValues
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.documentfile.provider.DocumentFile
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
    private val linkChannelName = "lanpulse/link"
    private val notificationChannelId = "lanpulse_transfers"
    private val linkNotificationChannelId = "lanpulse_links"
    private val io = Executors.newSingleThreadExecutor()
    private var channel: MethodChannel? = null
    private val pendingPaths = mutableListOf<String>()
    private val pendingTexts = mutableListOf<String>()
    private var pendingPick: MethodChannel.Result? = null
    private var pendingTree: MethodChannel.Result? = null
    private val pickRequestCode = 4821
    private val treeRequestCode = 4822

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val methodChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, channelName)
        channel = methodChannel

        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, linkChannelName)
            .setMethodCallHandler { call, result ->
                if (call.method == "open") {
                    val url = call.argument<String>("url") ?: ""
                    val opened = openExternalLink(url)
                    if (opened) result.success(null)
                    else result.error("BAD_URL", "只能打开 http/https 链接", null)
                } else {
                    result.notImplemented()
                }
            }
        // 冷启动时 Dart 尚未注册回调，不能直接 push；由 Dart 初始化完成后主动拉取。
        methodChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "finishQuickShare" -> {
                    val message = call.argument<String>("message") ?: "已开始发送"
                    Toast.makeText(applicationContext, message, Toast.LENGTH_SHORT).show()
                    moveTaskToBack(true)
                    result.success(null)
                }
                "getInitialSharedFiles" -> {
                    val batch = pendingPaths.toList()
                    pendingPaths.clear()
                    result.success(batch)
                }
                "getInitialSharedText" -> {
                    val batch = pendingTexts.toList()
                    pendingTexts.clear()
                    result.success(batch)
                }
                else -> result.notImplemented()
            }
        }

        val filesChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, filesChannelName)
        filesChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "pickFiles" -> {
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
                }
                "pickDirectory" -> {
                    if (pendingTree != null) {
                        result.error("BUSY", "目录选择器已打开", null)
                        return@setMethodCallHandler
                    }
                    pendingTree = result
                    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                            Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
                    }
                    startActivityForResult(intent, treeRequestCode)
                }
                "setAutoStart" -> {
                    val enabled = call.argument<Boolean>("enabled") ?: false
                    val component = ComponentName(this, BootReceiver::class.java)
                    packageManager.setComponentEnabledSetting(
                        component,
                        if (enabled) {
                            android.content.pm.PackageManager.COMPONENT_ENABLED_STATE_ENABLED
                        } else {
                            android.content.pm.PackageManager.COMPONENT_ENABLED_STATE_DISABLED
                        },
                        android.content.pm.PackageManager.DONT_KILL_APP,
                    )
                    result.success(null)
                }
                "publishFile" -> {
                    val source = call.argument<String>("sourcePath")
                    val name = call.argument<String>("displayName")
                    val tree = call.argument<String>("treeUri")
                    if (source == null || name == null) {
                        result.error("BAD_ARGS", "缺少文件路径", null)
                        return@setMethodCallHandler
                    }
                    io.execute {
                        val uri = try {
                            publishToDownloads(File(source), name, tree)
                        } catch (e: Exception) {
                            runOnUiThread { result.error("PUBLISH_FAILED", e.message, null) }
                            return@execute
                        }
                        runOnUiThread { result.success(uri) }
                    }
                }
                "openFile" -> {
                    val uri = call.argument<String>("uri")
                    if (uri == null) {
                        result.error("BAD_ARGS", "缺少文件 URI", null)
                        return@setMethodCallHandler
                    }
                    try {
                        val intent = Intent(Intent.ACTION_VIEW).apply {
                            setDataAndType(Uri.parse(uri), mimeOf(uri))
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or
                                Intent.FLAG_ACTIVITY_NEW_TASK)
                        }
                        startActivity(intent)
                        result.success(null)
                    } catch (e: Exception) {
                        result.error("OPEN_FAILED", e.message, null)
                    }
                }
                "openFolder" -> {
                    val uri = call.argument<String>("uri")
                    if (uri == null) {
                        result.error("BAD_ARGS", "缺少目录 URI", null)
                        return@setMethodCallHandler
                    }
                    try {
                        val target = Uri.parse(uri)
                        val intent = if (target.scheme == "content") {
                            Intent(Intent.ACTION_VIEW).apply {
                                setDataAndType(target, "vnd.android.document/directory")
                                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or
                                    Intent.FLAG_ACTIVITY_NEW_TASK)
                            }
                        } else {
                            Intent(Intent.ACTION_VIEW).apply {
                                setDataAndType(target, "resource/folder")
                                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            }
                        }
                        startActivity(intent)
                        result.success(null)
                    } catch (e: Exception) {
                        result.error("OPEN_FOLDER_FAILED", e.message, null)
                    }
                }
                else -> result.notImplemented()
            }
        }

        val notifyChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, notifyChannelName)
        notifyChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "showLink" -> {
                    showLinkNotification(
                        call.argument<String>("title") ?: "LanPulse 链接",
                        call.argument<String>("body") ?: "",
                        call.argument<String>("url") ?: "",
                    )
                    result.success(null)
                }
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
        if (requestCode == treeRequestCode) {
            val result = pendingTree
            pendingTree = null
            if (result == null) return
            val uri = data?.data
            if (resultCode != RESULT_OK || uri == null) {
                result.success(null)
                return
            }
            try {
                contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
            } catch (_: Exception) {
                // 某些文件管理器不提供持久权限，仍返回 URI 供本次使用。
            }
            result.success(uri.toString())
            return
        }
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
        if (intent?.getBooleanExtra("lanpulse_autostart", false) == true) {
            moveTaskToBack(true)
        }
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
            if (manager.getNotificationChannel(linkNotificationChannelId) == null) {
                manager.createNotificationChannel(
                    NotificationChannel(
                        linkNotificationChannelId,
                        "链接通知",
                        NotificationManager.IMPORTANCE_HIGH,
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
        val uris = LinkedHashSet<Uri>()
        when (intent.action) {
            Intent.ACTION_SEND ->
                (intent.getParcelableExtra(Intent.EXTRA_STREAM) as? Uri)?.let { uris.add(it) }
            else ->
                intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.let { uris.addAll(it) }
        }
        // 很多相册/文件管理器只用 ClipData 传 content://，没有 EXTRA_STREAM。
        // 只读 EXTRA_STREAM 会把这类文件误判成文本，退化成“复制路径去聊天框粘贴”。
        intent.clipData?.let { clip ->
            for (index in 0 until clip.itemCount) {
                clip.getItemAt(index).uri?.let { uris.add(it) }
            }
        }
        (intent.data as? Uri)?.let { if (it.scheme == "content" || it.scheme == "file") uris.add(it) }
        if (uris.isEmpty()) {
            val text = intent.getStringExtra(Intent.EXTRA_TEXT)?.trim().orEmpty()
            val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)?.trim().orEmpty()
            // 浏览器/资讯应用经常是 SUBJECT=标题、TEXT=URL，也可能反过来。
            // 不能盲目用换行拼接，否则整段变成“标题\nURL”，Dart 端无法按链接处理。
            val candidates = listOf(text, subject).filter { it.isNotEmpty() }
            val merged = candidates.firstOrNull {
                Regex("https?://", RegexOption.IGNORE_CASE).containsMatchIn(it)
            } ?: candidates.firstOrNull().orEmpty()
            if (merged.isNotEmpty()) {
                runOnUiThread { pushText(merged) }
            }
            return
        }
        val incoming = uris.toList()
        io.execute {
            val paths = incoming.mapNotNull { copyToInbox(it) }
            runOnUiThread { push(paths) }
        }
    }

    private fun openExternalLink(url: String): Boolean {
        return try {
            val uri = Uri.parse(url)
            if (uri.scheme != "http" && uri.scheme != "https") return false
            val intent = Intent(Intent.ACTION_VIEW, uri).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
    }

    private fun showLinkNotification(title: String, body: String, url: String) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val uri = Uri.parse(url)
        if (uri.scheme != "http" && uri.scheme != "https") return
        val intent = Intent(Intent.ACTION_VIEW, uri).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val pending = PendingIntent.getActivity(
            this,
            0,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, linkNotificationChannelId)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        builder
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle(title)
            .setContentText(body)
            .setContentIntent(pending)
            .setAutoCancel(true)
        manager.notify((System.currentTimeMillis() and 0x7fffffff).toInt(), builder.build())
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

    private fun pushText(text: String) {
        val channel = channel
        if (channel == null) {
            pendingTexts.add(text)
            return
        }
        channel.invokeMethod(
            "shareText",
            mapOf("text" to text),
            object : MethodChannel.Result {
                override fun success(result: Any?) = Unit
                override fun error(code: String, message: String?, details: Any?) {
                    pendingTexts.add(text)
                }
                override fun notImplemented() {
                    pendingTexts.add(text)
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

    private fun mimeOf(nameOrUri: String): String {
        val ext = nameOrUri.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
    }

    /** 复制到用户选择的 SAF 目录，或系统下载目录（Android 10+ 走 MediaStore）。 */
    private fun publishToDownloads(source: File, displayName: String, treeUri: String?): String {
        if (!source.exists()) throw IllegalStateException("源文件不存在")
        val mime = mimeOf(displayName)
        if (!treeUri.isNullOrBlank()) {
            val tree = DocumentFile.fromTreeUri(this, Uri.parse(treeUri))
                ?: throw IllegalStateException("无法打开保存目录")
            val target = tree.createFile(mime, displayName)
                ?: throw IllegalStateException("无法在所选目录创建文件")
            contentResolver.openOutputStream(target.uri)?.use { out ->
                source.inputStream().use { it.copyTo(out) }
            } ?: throw IllegalStateException("无法写入所选目录")
            return target.uri.toString()
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, displayName)
                put(MediaStore.Downloads.MIME_TYPE, mime)
                put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/LanPulse")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: throw IllegalStateException("无法写入系统下载目录")
            contentResolver.openOutputStream(uri)?.use { out ->
                source.inputStream().use { it.copyTo(out) }
            } ?: throw IllegalStateException("无法写入系统下载目录")
            values.clear()
            values.put(MediaStore.Downloads.IS_PENDING, 0)
            contentResolver.update(uri, values, null, null)
            return uri.toString()
        }
        @Suppress("DEPRECATION")
        val dir = File(
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
            "LanPulse",
        )
        dir.mkdirs()
        var target = File(dir, displayName)
        var index = 1
        while (target.exists()) {
            val base = displayName.substringBeforeLast('.', displayName)
            val ext = displayName.substringAfterLast('.', "")
            target = File(dir, if (ext.isEmpty()) "$base ($index)" else "$base ($index).$ext")
            index++
        }
        source.copyTo(target)
        return target.absolutePath
    }

}
