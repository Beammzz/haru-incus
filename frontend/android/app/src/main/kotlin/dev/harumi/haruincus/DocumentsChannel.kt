package dev.harumi.haruincus

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.Executors

/** The system's file dialogs, and reading and writing what was picked there, in pieces.
 * `device_files_io.dart` has the other end. */
class DocumentsChannel(private val activity: Activity, messenger: BinaryMessenger) {
    private val disk = Executors.newSingleThreadExecutor()

    /** Only used on [disk]. */
    private val open = mutableMapOf<Int, Closeable>()
    private var lastId = 0

    /** Who waits for the dialog that is open. */
    private var waiting: MethodChannel.Result? = null

    init {
        MethodChannel(messenger, "dev.harumi.haruincus/documents").setMethodCallHandler(::onCall)
    }

    private fun onCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "pick" -> ask(
                PICK,
                Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*")
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true),
                result,
            )
            "create" -> ask(
                CREATE,
                Intent(Intent.ACTION_CREATE_DOCUMENT).setType("application/octet-stream")
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .putExtra(Intent.EXTRA_TITLE, call.arguments as String),
                result,
            )
            "openRead" -> onDisk(result) {
                keep(activity.contentResolver.openInputStream(uri(call)) ?: error("It can't be read."))
            }
            "openWrite" -> onDisk(result) {
                keep(
                    activity.contentResolver.openOutputStream(uri(call), "wt")
                        ?: error("It can't be written."),
                )
            }
            "read" -> onDisk(result) {
                val bytes = ByteArray(call.argument<Int>("max")!!)
                val count = (open.getValue(call.argument<Int>("id")!!) as InputStream).read(bytes)
                if (count < 0) null else bytes.copyOf(count)
            }
            "write" -> onDisk(result) {
                (open.getValue(call.argument<Int>("id")!!) as OutputStream)
                    .write(call.argument<ByteArray>("bytes")!!)
                null
            }
            "close" -> onDisk(result) {
                open.remove(call.arguments as Int)?.close()
                null
            }
            "delete" -> onDisk(result) {
                DocumentsContract.deleteDocument(activity.contentResolver, uri(call))
                null
            }
            // What the dialog made for a file that then didn't come.
            "deleteEmpty" -> onDisk(result) {
                if (sizeOf(uri(call)) == 0L) {
                    DocumentsContract.deleteDocument(activity.contentResolver, uri(call))
                }
                null
            }
            else -> result.notImplemented()
        }
    }

    private fun uri(call: MethodCall) = Uri.parse(call.arguments as String)

    private fun keep(stream: Closeable): Int {
        open[++lastId] = stream
        return lastId
    }

    private fun onDisk(result: MethodChannel.Result, body: () -> Any?) {
        disk.execute {
            val answer = runCatching(body)
            activity.runOnUiThread {
                answer.fold(result::success) { result.error("documents", it.message, null) }
            }
        }
    }

    @Suppress("DEPRECATION") // its replacement needs another kind of activity
    private fun ask(code: Int, intent: Intent, result: MethodChannel.Result) {
        if (waiting != null) return result.error("documents", "A file dialog is already open.", null)
        try {
            activity.startActivityForResult(intent, code)
            waiting = result
        } catch (e: android.content.ActivityNotFoundException) {
            result.error("documents", "This device has no file dialog.", null)
        }
    }

    /** Whether the answer was for one of these dialogs. */
    fun onActivityResult(code: Int, status: Int, data: Intent?): Boolean {
        if (code != PICK && code != CREATE) return false
        val result = waiting ?: return true
        waiting = null
        val picked = if (status == Activity.RESULT_OK) data else null
        if (code == CREATE) {
            result.success(picked?.data?.toString())
            return true
        }
        val clip = picked?.clipData
        val uris = if (clip != null) {
            List(clip.itemCount) { clip.getItemAt(it).uri }
        } else {
            listOfNotNull(picked?.data)
        }
        onDisk(result) { uris.map(::describe) }
        return true
    }

    private fun sizeOf(uri: Uri): Long? {
        var size: Long? = null
        val columns = arrayOf(OpenableColumns.SIZE)
        activity.contentResolver.query(uri, columns, null, null, null)?.use {
            if (it.moveToFirst() && !it.isNull(0)) size = it.getLong(0)
        }
        return size
            ?: activity.contentResolver.openAssetFileDescriptor(uri, "r")?.use { it.length }
                ?.takeIf { it >= 0 }
    }

    private fun describe(uri: Uri): Map<String, Any> {
        var name: String? = null
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME)
        activity.contentResolver.query(uri, columns, null, null, null)?.use {
            if (it.moveToFirst()) name = it.getString(0)
        }
        val known = sizeOf(uri)
            ?: error("The size of ${name ?: "the file"} isn't known.")
        return mapOf("uri" to uri.toString(), "name" to (name ?: "file"), "size" to known)
    }

    fun close() {
        disk.execute { open.values.forEach { runCatching { it.close() } } }
        disk.shutdown()
    }

    private companion object {
        const val PICK = 71
        const val CREATE = 72
    }
}
