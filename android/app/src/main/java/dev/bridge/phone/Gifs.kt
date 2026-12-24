package dev.bridge.phone

import android.app.Application
import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.net.Uri
import android.provider.OpenableColumns
import android.widget.ImageView
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.security.MessageDigest

/**
 * Your own collection of GIFs, to send with one tap. It is a folder inside the app (`gifs`): every GIF you send or
 * receive is copied into it, and you can add your own. Nothing comes from the internet. A GIF is kept once (in a folder
 * named after its content, under its own name), and the one used last comes first.
 */
object Gifs {
    private lateinit var app: Application
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _list = MutableStateFlow<List<File>>(emptyList())

    /** The GIFs of the collection, the one used last first. */
    val list: StateFlow<List<File>> = _list

    fun init(application: Application) {
        app = application
        scope.launch { reload() }
    }

    private fun folder() = File(app.filesDir, "gifs")

    fun isGif(name: String) = name.lowercase().endsWith(".gif")

    private fun gifIn(dir: File): File? = dir.listFiles()?.firstOrNull { it.isFile && isGif(it.name) }

    private fun reload() {
        _list.value = (folder().listFiles() ?: emptyArray()).filter { it.isDirectory }.mapNotNull { gifIn(it) }.sortedByDescending { it.lastModified() }
    }

    /** Put these files into the collection, the ones that are GIFs (in the background). */
    fun keepAll(uris: List<Uri>) {
        if (!::app.isInitialized) return
        scope.launch {
            var changed = false
            for (uri in uris) {
                val name = nameOf(uri) ?: continue
                if (!isGif(name)) continue
                val bytes = try {
                    app.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                } catch (e: Exception) {
                    null
                } ?: continue
                if (keepBytes(name, bytes) != null) changed = true
            }
            if (changed) reload()
        }
    }

    /** Put a received GIF (a file of the app) into the collection. */
    fun keepFile(file: File, name: String = file.name) {
        if (!::app.isInitialized || !isGif(name)) return
        scope.launch {
            val bytes = try { file.readBytes() } catch (e: Exception) { return@launch }
            if (keepBytes(name, bytes) != null) reload()
        }
    }

    /** How many of these files were added (for "Add GIFs"). */
    suspend fun add(uris: List<Uri>): Int = withContext(Dispatchers.IO) {
        var n = 0
        for (uri in uris) {
            val name = nameOf(uri) ?: "GIF.gif"
            val bytes = try { app.contentResolver.openInputStream(uri)?.use { it.readBytes() } } catch (e: Exception) { null } ?: continue
            if (keepBytes(if (isGif(name)) name else "$name.gif", bytes) != null) n++
        }
        reload()
        n
    }

    private fun keepBytes(name: String, bytes: ByteArray): File? {
        if (bytes.size > 64 * 1024 * 1024 || bytes.size < 6 || String(bytes, 0, 4, Charsets.US_ASCII) != "GIF8") return null
        val id = MessageDigest.getInstance("SHA-256").digest(bytes).take(8).joinToString("") { "%02x".format(it) }
        val dir = File(folder(), id)
        gifIn(dir)?.let { it.setLastModified(System.currentTimeMillis()); return it }
        dir.mkdirs()
        val safe = name.replace(Regex("[/\\\\:*?\"<>|]"), "_")
        val target = File(dir, safe)
        target.writeBytes(bytes)
        return target
    }

    /** Mark a GIF as used now (it moves to the front). */
    fun touch(file: File) {
        scope.launch {
            file.setLastModified(System.currentTimeMillis())
            reload()
        }
    }

    fun remove(file: File) {
        scope.launch {
            file.parentFile?.takeIf { it.parentFile == folder() }?.deleteRecursively() ?: file.delete()
            reload()
        }
    }

    /** The collection's copy of a GIF with this name and size (to show a GIF this phone sent as moving). */
    fun find(name: String, size: Long): File? = _list.value.firstOrNull { it.name == name && it.length() == size }

    private fun nameOf(uri: Uri): String? {
        if (uri.scheme == "file") return uri.lastPathSegment
        return try {
            app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        } catch (e: Exception) {
            null
        }
    }
}

/** A GIF that moves (or any picture, still), filling the given size. `null` source: nothing is drawn. */
@Composable
fun MovingGif(source: Uri?, modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val drawable by produceState<Drawable?>(null, source) {
        value = if (source == null) null else withContext(Dispatchers.IO) {
            try {
                val src = if (source.scheme == "file") ImageDecoder.createSource(File(source.path!!)) else ImageDecoder.createSource(context.contentResolver, source)
                ImageDecoder.decodeDrawable(src) { decoder, info, _ ->
                    // small is enough for a bubble or a tile, and keeps the memory low
                    val edge = maxOf(info.size.width, info.size.height)
                    if (edge > 480) {
                        val k = 480f / edge
                        decoder.setTargetSize((info.size.width * k).toInt().coerceAtLeast(1), (info.size.height * k).toInt().coerceAtLeast(1))
                    }
                }
            } catch (e: Exception) {
                null
            }
        }
    }
    AndroidView(
        factory = { ImageView(it).apply { scaleType = ImageView.ScaleType.CENTER_CROP } },
        modifier = modifier,
        update = { view ->
            if (view.drawable !== drawable) {
                (view.drawable as? AnimatedImageDrawable)?.stop()
                view.setImageDrawable(drawable)
                (drawable as? AnimatedImageDrawable)?.start()
            }
        },
    )
}

/** The sheet of your GIFs; a tap sends one, a long press takes it out of the collection. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
fun GifSheet(onSend: (File) -> Unit, onAdd: () -> Unit, onClose: () -> Unit) {
    val p = LocalPalette.current
    val all by Gifs.list.collectAsState()
    var search by remember { mutableStateOf("") }
    val haptic = LocalHapticFeedback.current
    val shown = all.filter { search.isBlank() || it.nameWithoutExtension.contains(search.trim(), ignoreCase = true) }
    ModalBottomSheet(onDismissRequest = onClose, containerColor = p.card) {
        Column(Modifier.padding(horizontal = 16.dp).padding(bottom = 16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = search,
                    onValueChange = { search = it },
                    placeholder = { Text("Search your GIFs") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                Pill("Add", onClick = onAdd)
            }
            if (shown.isEmpty()) {
                Txt(
                    if (all.isEmpty()) "No GIFs yet. Every GIF you send or receive is kept here, and you can add your own with Add." else "No GIF with that name.",
                    Modifier.padding(vertical = 32.dp),
                    color = p.label2,
                    size = 14.sp,
                )
            } else {
                LazyVerticalGrid(
                    columns = GridCells.Adaptive(104.dp),
                    modifier = Modifier.fillMaxWidth().height(380.dp).padding(top = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    items(shown, key = { it.path }) { file ->
                        Box(
                            Modifier.aspectRatio(1f).clip(RoundedCornerShape(10.dp)).background(p.field)
                                .combinedClickable(
                                    onClick = { onSend(file) },
                                    onLongClick = {
                                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                        Gifs.remove(file)
                                        Bridge.tell("${file.nameWithoutExtension} was taken out of your GIFs")
                                    },
                                ),
                        ) {
                            MovingGif(Uri.fromFile(file), Modifier.matchParentSize())
                        }
                    }
                }
                Txt("Tap to send · long-press to remove", Modifier.padding(top = 8.dp), color = p.label2, size = 12.sp)
            }
        }
    }
}
