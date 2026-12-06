package com.lanpulse.lanpulse_app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * 开机自启。接收器默认在 Manifest 中 disabled，用户在设置里打开后由 MainActivity
 * 通过 PackageManager 启用。实际能否启动仍取决于厂商的自启动管理策略。
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED &&
            action != "android.intent.action.QUICKBOOT_POWERON" &&
            action != "com.htc.intent.action.QUICKBOOT_POWERON"
        ) {
            return
        }
        try {
            val launch = Intent(context, MainActivity::class.java).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                putExtra("lanpulse_autostart", true)
            }
            context.startActivity(launch)
        } catch (_: Exception) {
            // Android 10+ 可能禁止后台启动 Activity，交由厂商自启动管理放行。
        }
    }
}
