package ch.staeheli.dimuli

import android.content.ContentResolver
import android.content.ContentUris
import android.graphics.Bitmap
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.provider.MediaStore
import android.util.Size
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import kotlin.math.roundToInt

/**
 * Decodes the photos of the large suggestion preview, one at a time on its own thread, and hands their
 * pixels to Rust. Nothing is written to disk and nothing about the photos is logged.
 */
internal class LargeImageLoader(private val resolver: ContentResolver, private val sink: Sink) {
    /** [rgba] is null if the photo cannot be read; then [width] and [height] are 0. */
    fun interface Sink {
        fun image(token: Long, id: Long, width: Int, height: Int, rgba: ByteArray?)
    }

    private val executor = Executors.newSingleThreadExecutor()
    private val lock = Any()
    private var generation = 0L
    private var signal: CancellationSignal? = null
    private var paused = false

    /** Replaces the running load. Ignored while paused; Rust asks again after the app is back. */
    fun load(token: Long, ids: LongArray, edge: Int) {
        val mine = synchronized(lock) {
            invalidate()
            if (paused) return
            generation
        }
        if (edge !in 1..MAX_EDGE) return
        try {
            executor.execute {
                for (id in ids) {
                    if (id >= 0 && !loadOne(mine, token, id, edge)) return@execute
                }
            }
        } catch (_: RejectedExecutionException) {
            // Shutting down.
        }
    }

    fun cancel() = synchronized(lock) { invalidate() }

    fun pause() = synchronized(lock) {
        paused = true
        invalidate()
    }

    fun resume() = synchronized(lock) { paused = false }

    fun shutdown() {
        pause()
        executor.shutdown()
    }

    private fun invalidate() {
        generation++
        signal?.cancel()
        signal = null
    }

    /** False once the load is cancelled or replaced. */
    private fun loadOne(mine: Long, token: Long, id: Long, edge: Int): Boolean {
        val own = synchronized(lock) {
            if (mine != generation) return false
            CancellationSignal().also { signal = it }
        }
        var width = 0
        var height = 0
        var rgba: ByteArray? = null
        try {
            val uri = ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)
            val loaded = resolver.loadThumbnail(uri, Size(edge, edge), own)
            var bitmap = loaded
            try {
                bitmap = fit(loaded, edge)
                if (bitmap.config != Bitmap.Config.ARGB_8888 || bitmap.rowBytes != bitmap.width * 4) {
                    val converted = bitmap.copy(Bitmap.Config.ARGB_8888, false) ?: throw IOException()
                    if (bitmap !== loaded) bitmap.recycle()
                    bitmap = converted
                }
                if (bitmap.rowBytes == bitmap.width * 4) {
                    val pixels = ByteArray(bitmap.byteCount)
                    bitmap.copyPixelsToBuffer(ByteBuffer.wrap(pixels))
                    width = bitmap.width
                    height = bitmap.height
                    rgba = pixels
                }
            } finally {
                if (bitmap !== loaded) bitmap.recycle()
                loaded.recycle()
            }
        } catch (_: OperationCanceledException) {
            return false
        } catch (_: IOException) {
            // Missing or unreadable: reported below without pixels.
        } catch (_: RuntimeException) {
            // Revoked access or a format the decoder rejects.
        } catch (_: OutOfMemoryError) {
            // Keep the app alive; the small preview stays.
        }
        synchronized(lock) { if (mine != generation) return false }
        sink.image(token, id, width, height, rgba)
        return true
    }

    /** MediaStore can return a bitmap larger than requested. */
    private fun fit(bitmap: Bitmap, edge: Int): Bitmap {
        val longest = maxOf(bitmap.width, bitmap.height)
        if (longest <= edge) return bitmap
        val scale = edge.toDouble() / longest
        return Bitmap.createScaledBitmap(
            bitmap,
            (bitmap.width * scale).roundToInt().coerceAtLeast(1),
            (bitmap.height * scale).roundToInt().coerceAtLeast(1),
            true,
        )
    }

    private companion object {
        /** Mirrors MAX_LARGE_EDGE in platform/large_event.rs. */
        const val MAX_EDGE = 2048
    }
}
