package dev.harumi.haruincus

import android.Manifest.permission.POST_NOTIFICATIONS
import android.content.Intent
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.os.Build
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    private var documents: DocumentsChannel? = null

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        documents = DocumentsChannel(this, flutterEngine.dartExecutor.binaryMessenger)
        // `shell_notification.dart` has the other end.
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dev.harumi.haruincus/shells")
            .setMethodCallHandler { call, result ->
                if (call.method != "show") return@setMethodCallHandler result.notImplemented()
                val text = call.arguments as String?
                if (text == null) {
                    ShellService.stop(this)
                } else {
                    ShellService.show(this, text)
                    askOnceToNotify()
                }
                result.success(null)
            }
    }

    @Deprecated("Its replacement needs another kind of activity")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (documents?.onActivityResult(requestCode, resultCode, data) == true) return
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
    }

    override fun onDestroy() {
        documents?.close()
        // The shells are Dart's, which ends with the activity.
        ShellService.stop(this)
        super.onDestroy()
    }

    /** The service runs without it too, but then the notification can't be seen. */
    private fun askOnceToNotify() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (checkSelfPermission(POST_NOTIFICATIONS) == PERMISSION_GRANTED) return
        val asked = getSharedPreferences("shells", MODE_PRIVATE)
        if (asked.getBoolean("asked_to_notify", false)) return
        asked.edit().putBoolean("asked_to_notify", true).apply()
        requestPermissions(arrayOf(POST_NOTIFICATIONS), 1)
    }
}
