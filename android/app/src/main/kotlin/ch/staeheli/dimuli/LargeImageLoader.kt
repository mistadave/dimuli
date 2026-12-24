package ch.staeheli.dimuli

import android.content.ContentResolver
import android.content.ContentUris
import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.os.SystemClock
import android.provider.MediaStore
import android.util.Log
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import kotlin.math.roundToInt

/**
 * Decodes the photos of the large suggestion preview, one at a time on its own thread, and hands their
 * pixels to Rust. Nothing is written to disk and nothing about the photos is logged.
 */
internal class LargeImageLoader(
    private val resolver: ContentResolver,
    /** Called with true when a load starts and with false when it ends, on the loader thread. */
    private val busy: (Boolean) -> Unit,
    private val sink: Sink,
) {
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
                busy(true)
                try {
                    run(mine, token, ids, edge)
                } finally {
                    busy(false)
                }
            }
        } catch (_: RejectedExecutionException) {
            // Shutting down.
        }
    }

    /** One photo after the other; logs only counts, the time and the range of the long edges. */
    private fun run(mine: Long, token: Long, ids: LongArray, edge: Int) {
        val started = SystemClock.elapsedRealtime()
        var delivered = 0
        var smallest = Int.MAX_VALUE
        var largest = 0
        for (id in ids) {
            if (id < 0) continue
            val longEdge = loadOne(mine, token, id, edge) ?: return
            if (longEdge > 0) {
                delivered++
                smallest = minOf(smallest, longEdge)
                largest = maxOf(largest, longEdge)
            }
        }
        val elapsed = SystemClock.elapsedRealtime() - started
        val edges = if (delivered > 0) " long_edge=$smallest..$largest" else ""
        Log.i(TAG, "large preview: $delivered of ${ids.size} photos in $elapsed ms$edges")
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

    /**
     * Delivers one photo and returns its long edge, 0 if it cannot be read; null once the load is cancelled
     * or replaced.
     */
    private fun loadOne(mine: Long, token: Long, id: Long, edge: Int): Int? {
        val own = synchronized(lock) {
            if (mine != generation) return null
            CancellationSignal().also { signal = it }
        }
        var width = 0
        var height = 0
        var rgba: ByteArray? = null
        try {
            var bitmap = decode(id, edge, own)
            try {
                // A wide gamut or 10-bit photo may decode into another layout than Rust reads.
                if (bitmap.config != Bitmap.Config.ARGB_8888 || bitmap.rowBytes != bitmap.width * 4) {
                    val converted = bitmap.copy(Bitmap.Config.ARGB_8888, false) ?: throw IOException()
                    bitmap.recycle()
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
                bitmap.recycle()
            }
        } catch (_: OperationCanceledException) {
            return null
        } catch (_: IOException) {
            // Missing or unreadable: reported below without pixels.
        } catch (_: RuntimeException) {
            // Revoked access or a format the decoder rejects.
        } catch (_: OutOfMemoryError) {
            // Keep the app alive; the small preview stays.
        }
        synchronized(lock) { if (mine != generation) return null }
        sink.image(token, id, width, height, rgba)
        return maxOf(width, height)
    }

    /**
     * Decodes the original, not MediaStore's thumbnail (`loadThumbnail` stops at the provider's own thumbnail
     * size, about half the display width). Upright (ImageDecoder applies the EXIF orientation), sRGB, long
     * edge at most [edge] and never larger than the photo. ImageDecoder cannot be interrupted, so the signal
     * is checked before the pixels are decoded.
     */
    private fun decode(id: Long, edge: Int, signal: CancellationSignal): Bitmap {
        signal.throwIfCanceled()
        val uri = ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)
        return ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, uri)) { decoder, info, _ ->
            signal.throwIfCanceled()
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
            val longest = maxOf(info.size.width, info.size.height)
            if (longest > edge) {
                val scale = edge.toDouble() / longest
                decoder.setTargetSize(
                    (info.size.width * scale).roundToInt().coerceAtLeast(1),
                    (info.size.height * scale).roundToInt().coerceAtLeast(1),
                )
            }
        }
    }

    private companion object {
        const val TAG = "dimuli"
        /** Mirrors MAX_LARGE_EDGE in platform/large_event.rs. */
        const val MAX_EDGE = 2048
    }
}
