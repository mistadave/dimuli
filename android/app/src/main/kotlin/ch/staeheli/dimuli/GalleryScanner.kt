package ch.staeheli.dimuli

import android.Manifest
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.database.Cursor
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.ExifInterface
import android.net.Uri
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.MediaStore.Images.Media
import android.util.Log
import android.util.Size
import java.io.File
import java.io.FileInputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.util.TimeZone
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.Executor
import java.util.concurrent.ExecutorCompletionService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/** Photo analysis on the native side; [GalleryScanner] itself has no JNI. */
internal interface Recognizer {
    /**
     * Analyses tightly packed RGBA [pixels] on the calling thread. Returns the face count, the largest
     * face area and the nine scene scores (nature, mountain, beach, city, water, forest, animal, food,
     * sunset), area and scores in millionths, or null if the native side is not available. Unknown
     * values are -1; the scene scores are either all known or all unknown.
     */
    fun analyse(pixels: ByteArray, width: Int, height: Int): LongArray?

    /**
     * Measures the colours of tightly packed RGBA [pixels]: mean saturation, saturated share and 12 hue
     * shares in millionths, -1 if unknown; null if the native side is not available.
     */
    fun colors(pixels: ByteArray, width: Int, height: Int): LongArray?

    /** How often the large scene model has run so far in this process; only for the log. */
    fun largeRuns(): Long

    /**
     * Reads the lens name from the first [length] bytes of a photo file. Returns 0 if unknown (also for a
     * lens name that states no direction), 1 for the back camera and 2 for the front camera.
     */
    fun frontCamera(head: ByteArray, length: Int): Int
}

/**
 * Scans Android's MediaStore on executors separate from the Activity's picker.
 *
 * Each batch consists of [STRIDE] longs per row, a batch-local dictionary, and the thumbnail
 * directory. [ABSENT] means absent unless another sentinel is specified below.
 *
 * | Index | Field |
 * | ----- | ----- |
 * | 0 | MediaStore ID |
 * | 1 | Date taken, epoch milliseconds |
 * | 2 | Date modified, epoch seconds |
 * | 3 | Date added, epoch seconds |
 * | 4 | UTC offset in minutes (device zone for base rows, EXIF for extra rows) |
 * | 5, 6 | Raw width, height in pixels |
 * | 7 | Orientation in degrees |
 * | 8 | Flags: bit 0 favourite, bit 1 thumbnail written, bit 2 offset from EXIF, bit 3 analysed, bit 4 GPS read, bit 5 unreadable, bit 6 colours deferred |
 * | 9 | Bucket dictionary index (-1 if absent) |
 * | 10 | Front camera by the EXIF lens name: 1 front, 0 back, -1 unknown (also without a direction) |
 * | 11, 12 | Latitude, longitude in degrees times 10⁷ |
 * | 13 | Altitude in decimetres |
 * | 14 | Detected faces (-1 if unknown) |
 * | 15 | Area of the largest face as share of the image in millionths (-1 if unknown) |
 * | 16 | MediaStore generation modified |
 * | 17–25 | Scene scores in millionths: nature, mountain, beach, city, water, forest, animal, food, sunset (all -1 if unknown) |
 *
 * [KIND_BASE] supplies fields 0–9 and 16, [KIND_EXTRA] supplies 0, 4, 8, 10–15 and 17–25, and
 * [KIND_LOCATIONS] supplies 0 and 11–13. [KIND_BACKLOG] rows are [BACKLOG_STRIDE] long: the fields of
 * [KIND_EXTRA] without a thumbnail, then 26–39 the colours of [Recognizer.colors] (all -1 if unknown).
 */
internal class GalleryScanner(context: Context, workers: Int, private val recognizer: Recognizer) {
    /** Receives batches and a terminal result (tagged with the token of its scan) on the scan executor. */
    interface Sink {
        fun batch(kind: Int, data: LongArray, strings: Array<String>, dir: String)
        /** [done] of the [total] photos of the pass [token] (window or older photos) are finished. */
        fun progress(token: Long, done: Int, total: Int)
        fun done(token: Long, complete: Boolean)
    }

    private val app = context.applicationContext
    private val resolver = app.contentResolver
    private val thumbnailDir = File(context.cacheDir, "suggest")
    private val coordinator = Executors.newSingleThreadExecutor()
    private val workerCount = workers.coerceIn(1, 8)
    private val workerPool = Executors.newFixedThreadPool(workerCount)
    private val priorityExecutor = Executors.newSingleThreadExecutor()
    private val lock = Any()
    private var generation = 0L
    private var closed = false
    /** The activity is stopped: scans are refused. Starts false, the first scan can precede `onStart`. */
    private var paused = false
    private val signals = mutableSetOf<CancellationSignal>()
    /** Raised by a pass that must not wait behind the background analysis; guarded by [lock]. */
    private var backlogEpoch = 0L
    /** Work the user waits for; the background analysis starts no photo meanwhile. */
    private val urgent = AtomicInteger()
    private var latestRows: List<PhotoRow>? = null
    private val analysed = mutableSetOf<Long>()
    private val knownMatches = mutableSetOf<Long>()
    /** Pixel buffer of each analysing thread; replaced only when the preview size changes. */
    private val pixelBuffer = ThreadLocal<ByteArray>()
    /** The same for the colours, whose preview is smaller than the detection size. */
    private val colorBuffer = ThreadLocal<ByteArray>()
    /** The background analysis stopped after repeated failures; guarded by [lock]. */
    private var backlogGaveUp = false

    /** Start of the file of each analysing thread, for the lens name. */
    private val headBuffer = ThreadLocal<ByteArray>()

    /** Counted down when the start-up cleanup of old thumbnails is over. */
    private val cleanupDone = CountDownLatch(1)

    init {
        // Stale thumbnails of an earlier process must go before anything new is written. The coordinator is
        // FIFO, so every scan runs after this task; priority requests wait for [cleanupDone]. The task does
        // not touch the generation, so it cannot cancel a scan that Rust starts at the same time.
        try {
            coordinator.execute {
                try {
                    clearThumbnails()
                } finally {
                    cleanupDone.countDown()
                }
            }
        } catch (_: RejectedExecutionException) {
            cleanupDone.countDown()
        }
    }

    /** [eligible] mirrors what Rust keeps as a photo; only such photos can have a stored location. */
    private data class PhotoRow(val id: Long, val timeMs: Long, val stamp: Long, val eligible: Boolean)
    private class Analysis(id: Long) {
        val words = emptyWords(id)
        var exifNs = 0L
        var thumbNs = 0L
        var facesNs = 0L
        var loadFailed = false
        /** Only measured by the background analysis. */
        var colors: LongArray? = null
    }

    /**
     * Starts a gallery metadata pass and analyses its newest photos, replacing any existing scan. Reports
     * exactly one `sink.done(token, ...)`; at once and incomplete while [pause]d.
     */
    fun scan(token: Long, sinceMs: Long, maxPhotos: Int, withLocation: Boolean,
             knownIds: LongArray, knownStamps: LongArray, sink: Sink) {
        val known = if (knownIds.size == knownStamps.size && knownIds.size <= MAX_PLACES)
            knownIds.indices.associate { knownIds[it] to knownStamps[it] } else emptyMap()
        val next = synchronized(lock) {
            if (closed || paused) {
                null
            } else {
                // The new pass matches the stored results again.
                knownMatches.clear()
                ++generation to invalidateWork()
            }
        }
        if (next == null) {
            sink.done(token, false)
            return
        }
        val (scanGeneration, oldSignals) = next
        oldSignals.forEach { it.cancel() }
        run(coordinator, scanGeneration, token, sink) {
            val rows = queryRows(scanGeneration, sink, known)
            synchronized(lock) {
                if (isCurrent(scanGeneration)) latestRows = rows
            }
            val selected = window(rows, sinceMs, maxPhotos)
            val unknown = selected.filterNot { it.stamp != ABSENT && known[it.id] == it.stamp }
            analyseWindow(unknown, withLocation, token, scanGeneration, sink, selected.size - unknown.size)
        }
    }

    /**
     * Analyses every photo outside the window of [sinceMs] and [maxPhotos], newest first, without storing
     * thumbnails. Photos in [knownIds] with an unchanged stamp are finished. Reports progress over all
     * photos outside the window and exactly one `sink.done(token, ...)`. A new scan, [readLocations], [pause]
     * and [cancelAndClear] end it.
     */
    fun analyseOlder(token: Long, sinceMs: Long, maxPhotos: Int, withLocation: Boolean,
                     knownIds: LongArray, knownStamps: LongArray, sink: Sink) {
        val known = if (knownIds.size == knownStamps.size && knownIds.size <= MAX_PLACES)
            knownIds.indices.associate { knownIds[it] to knownStamps[it] } else emptyMap()
        val next = synchronized(lock) {
            if (closed || paused || backlogGaveUp) null else generation to backlogEpoch
        }
        if (next == null) {
            sink.done(token, false)
            return
        }
        val (scanGeneration, epoch) = next
        run(coordinator, scanGeneration, token, sink) {
            cleanupDone.await()
            val rows = synchronized(lock) { latestRows } ?: queryRows(scanGeneration, null)
            val photos = rows.asSequence().filter { it.eligible }.take(MAX_PLACES).toList()
            // The window of all rows, as [scan] takes it; otherwise photos fall between the two.
            val inWindow = window(rows, sinceMs, maxPhotos).mapTo(HashSet()) { it.id }
            val older = photos.filterNot { it.id in inWindow }.sortedWith(NEWEST_FIRST)
            val unknown = older.filterNot { it.stamp != ABSENT && known[it.id] == it.stamp }
            analyseBacklog(
                unknown, older.size - unknown.size, withLocation, token, scanGeneration, epoch, sink,
            )
        }
    }

    /** Puts the background analysis on hold until the matching [release]. */
    fun hold() {
        urgent.incrementAndGet()
    }

    fun release() {
        urgent.decrementAndGet()
    }

    /**
     * Prioritises thumbnails for the requested positive MediaStore IDs. Sends one extra batch, never `done`; the
     * batch is sent even if empty, so that Rust asks for the next IDs. Ignored while [pause]d or closed; Rust
     * asks again after the resume.
     */
    fun prepareThumbnails(ids: LongArray, withLocation: Boolean, sink: Sink) {
        val scanGeneration = synchronized(lock) { if (closed || paused) null else generation } ?: return
        val requested = ids.asSequence().filter { it > 0 }.distinct().take(MAX_PHOTOS).toList()
        run(priorityExecutor, scanGeneration, NO_TOKEN, sink, reportDone = false) {
            // Never write a thumbnail before the start-up cleanup has finished.
            cleanupDone.await()
            val results = mutableListOf<Analysis>()
            hold()
            try {
                for (id in requested) {
                    if (!isCurrent(scanGeneration)) break
                    val known = synchronized(lock) { id in knownMatches }
                    // A photo another pass has taken on still needs its thumbnail: the background
                    // analysis writes none.
                    val result = if (known) null else analyseOnce(id, withLocation, scanGeneration)
                    (result ?: thumbnailOnly(id, scanGeneration))?.let(results::add)
                }
            } finally {
                release()
            }
            emit(KIND_EXTRA, results, scanGeneration, sink, keepEmpty = true)
        }
    }

    /**
     * Reads the location fields after a consent request, or, with [allPhotos], of every photo of the
     * gallery once the analysis window is done. Photos in [knownIds] with an unchanged stamp have a stored
     * answer (also "no GPS") and are not opened. Only EXIF is read. Newest photos first.
     */
    fun readLocations(token: Long, sinceMs: Long, maxPhotos: Int, allPhotos: Boolean,
                      knownIds: LongArray, knownStamps: LongArray, sink: Sink) {
        val known = if (knownIds.size == knownStamps.size && knownIds.size <= MAX_PLACES)
            knownIds.indices.associate { knownIds[it] to knownStamps[it] } else emptyMap()
        val scanGeneration = synchronized(lock) {
            if (paused) {
                null
            } else {
                // The places must not wait for the background analysis; Rust starts it again after them.
                backlogEpoch++
                generation
            }
        }
        if (scanGeneration == null) {
            sink.done(token, false)
            return
        }
        // The long pass must not keep thumbnail requests waiting on the priority executor. A new scan
        // queued behind it on the coordinator cancels it by raising the generation.
        run(if (allPhotos) coordinator else priorityExecutor, scanGeneration, token, sink) {
            cleanupDone.await()
            if (!mayReadLocation(true)) throw SecurityException()
            val rows = synchronized(lock) { latestRows } ?: queryRows(scanGeneration, null)
            // The first photos in query order, as Rust keeps them when the gallery exceeds its limit.
            val photos = rows.asSequence().filter { it.eligible }.take(MAX_PLACES).toList()
            val selected = if (allPhotos) photos.sortedWith(NEWEST_FIRST) else window(photos, sinceMs, maxPhotos)
            val unknown = selected.filterNot { it.stamp != ABSENT && known[it.id] == it.stamp }
            readPlaces(unknown, selected.size - unknown.size, scanGeneration, sink)
        }
    }

    private fun readPlaces(rows: List<PhotoRow>, known: Int, scanGeneration: Long, sink: Sink) {
        val start = SystemClock.elapsedRealtime()
        val completions = ExecutorCompletionService<Analysis?>(workerPool)
        val pending = mutableSetOf<Future<Analysis?>>()
        val batch = mutableListOf<Analysis>()
        var next = 0
        var read = 0
        var gps = 0
        var failed = 0
        var lastFlush = start

        fun submitNext() {
            if (next < rows.size) {
                val id = rows[next++].id
                pending.add(completions.submit { readPlace(id, scanGeneration) })
            }
        }

        try {
            repeat(minOf(rows.size, workerCount)) { submitNext() }
            while (pending.isNotEmpty() && isCurrent(scanGeneration)) {
                // With a timeout: after [shutdown] a queued task never completes.
                val finished = completions.poll(PLACE_BATCH_INTERVAL_MS, TimeUnit.MILLISECONDS)
                if (finished != null) {
                    pending.remove(finished)
                    val result = finished.get()
                    if (result != null) {
                        read++
                        if (result.words[LATITUDE] != ABSENT) gps++
                        batch.add(result)
                    } else if (isCurrent(scanGeneration)) {
                        failed++
                    }
                    if (isCurrent(scanGeneration)) submitNext()
                }
                val now = SystemClock.elapsedRealtime()
                if (batch.size == PLACE_BATCH_SIZE || now - lastFlush >= PLACE_BATCH_INTERVAL_MS) {
                    emit(KIND_LOCATIONS, batch, scanGeneration, sink)
                    batch.clear()
                    lastFlush = now
                }
            }
            emit(KIND_LOCATIONS, batch, scanGeneration, sink)
        } finally {
            pending.forEach { it.cancel(false) }
        }
        Log.i(
            TAG, "scan: locations read=$read known=$known gps=$gps failed=$failed " +
                "ms=${SystemClock.elapsedRealtime() - start}",
        )
    }

    /**
     * The location fields of one photo, or null if it could not be read; a failed read is not stored, so a
     * later pass tries again. Throws if the location permission is gone, which ends the pass.
     */
    private fun readPlace(id: Long, scanGeneration: Long): Analysis? {
        val signal = try {
            startSignal(scanGeneration)
        } catch (_: OperationCanceledException) {
            return null
        }
        val result = Analysis(id)
        try {
            if (!mayReadLocation(true)) throw SecurityException()
            withExif(MediaStore.setRequireOriginal(photoUri(id)), signal) { exif ->
                if (!mayReadLocation(true)) throw SecurityException()
                readGps(exif, result.words)
                result.words[FLAGS] = result.words[FLAGS] or LOCATION_READ
            }
        } catch (_: IOException) {
            // A deleted or unreadable photo.
        } catch (error: SecurityException) {
            // Access to this one photo may be gone; without the permission nothing else may be read.
            if (!mayReadLocation(true)) throw error
        } catch (_: OperationCanceledException) {
            return null
        } catch (_: RuntimeException) {
            // Invalid photo URI or malformed metadata.
        } catch (_: OutOfMemoryError) {
            // A single malformed image must not stop the rest of the pass.
        } finally {
            releaseSignal(signal)
        }
        return result.takeIf { it.words[FLAGS] and LOCATION_READ != 0L }
    }

    /**
     * Runs [operation] on [executor]. Scan passes ([scan], [readLocations]) report exactly one terminal
     * `sink.done` tagged with [token] (also when cancelled or rejected); the app ignores a done whose token
     * is not the one of the scan it waits for. Priority requests pass [reportDone] = false.
     */
    private fun run(
        executor: Executor,
        scanGeneration: Long,
        token: Long,
        sink: Sink,
        reportDone: Boolean = true,
        operation: () -> Unit,
    ) {
        try {
            executor.execute {
                var complete = false
                try {
                    if (isCurrent(scanGeneration)) {
                        operation()
                        complete = isCurrent(scanGeneration)
                    }
                } catch (_: OperationCanceledException) {
                    // Cancellation is a normal terminal result.
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                } catch (_: ExecutionException) {
                    Log.w(TAG, "scan: worker failed")
                } catch (_: RuntimeException) {
                    // Provider exceptions can carry image names or paths. Log only the failure.
                    Log.w(TAG, "scan: operation failed")
                } finally {
                    if (reportDone) sink.done(token, complete)
                }
            }
        } catch (_: RejectedExecutionException) {
            if (reportDone) sink.done(token, false)
        }
    }

    /**
     * The activity is no longer visible: cancels all work and refuses [scan] and [readLocations] until
     * [resume], so that a cancelled scan cannot restart in the background.
     */
    fun pause() {
        stopWork(close = false, pause = true)
    }

    /** The activity is visible again. Starts nothing; Rust asks for the next scan. */
    fun resume() {
        synchronized(lock) { paused = false }
    }

    /**
     * Cancels all work, then deletes the thumbnail cache `cacheDir/suggest` on the coordinator thread, so a
     * scan started right afterwards runs after the cleanup. Returns at once.
     */
    fun cancelAndClear() {
        stopWork(close = false)
        // The results may be dropped as well. A mere pause keeps them for the next thumbnail requests.
        synchronized(lock) {
            knownMatches.clear()
            backlogGaveUp = false
        }
        try {
            coordinator.execute { clearThumbnails() }
        } catch (_: RejectedExecutionException) {
            // Shut down: onDestroy already cancelled everything.
        }
    }

    /**
     * Deletes only `t-<id>.jpg` files (and their temp files) directly in `cacheDir/suggest`, then the
     * directory. Does nothing unless the directory's canonical path is `cacheDir/suggest`. Blocking I/O.
     */
    fun clearThumbnails() {
        try {
            val dir = thumbnailDir.canonicalFile
            if (dir.parentFile != app.cacheDir.canonicalFile || dir.name != "suggest") return
            dir.listFiles()?.forEach { file ->
                if (THUMBNAIL_NAME.matches(file.name) && file.canonicalFile == file) file.delete()
            }
            dir.delete()
        } catch (_: IOException) {
            Log.w(TAG, "cannot clear suggestion cache")
        } catch (_: SecurityException) {
            Log.w(TAG, "cannot clear suggestion cache")
        }
    }

    /** Cancels work and permanently releases this scanner's executors. */
    fun shutdown() {
        stopWork(close = true)
        coordinator.shutdown()
        workerPool.shutdownNow()
        priorityExecutor.shutdown()
    }

    private fun stopWork(close: Boolean, pause: Boolean = false) {
        val oldSignals = synchronized(lock) {
            closed = closed || close
            paused = paused || pause
            generation++
            invalidateWork()
        }
        // Cancellation can enter the provider. Never hold the scanner lock across IPC.
        oldSignals.forEach { it.cancel() }
    }

    // Called only with lock held.
    private fun invalidateWork(): List<CancellationSignal> {
        latestRows = null
        analysed.clear()
        return signals.toList().also { signals.clear() }
    }

    private fun isCurrent(scanGeneration: Long) = synchronized(lock) {
        !closed && generation == scanGeneration
    }

    private fun startSignal(scanGeneration: Long) = synchronized(lock) {
        if (closed || generation != scanGeneration) throw OperationCanceledException()
        CancellationSignal().also { signals.add(it) }
    }

    private fun releaseSignal(signal: CancellationSignal) {
        synchronized(lock) { signals.remove(signal) }
    }

    private fun queryRows(scanGeneration: Long, sink: Sink?, known: Map<Long, Long> = emptyMap()): List<PhotoRow> {
        val start = SystemClock.elapsedRealtime()
        val zone = TimeZone.getDefault()
        val rows = mutableListOf<PhotoRow>()
        val words = LongArray(BATCH_SIZE * STRIDE)
        val dictionary = linkedMapOf<String, Long>()
        var batched = 0

        fun flush() {
            if (batched == 0 || !isCurrent(scanGeneration)) return
            sink?.batch(
                KIND_BASE, words.copyOf(batched * STRIDE), dictionary.keys.toTypedArray(),
                thumbnailDir.absolutePath,
            )
            dictionary.clear()
            batched = 0
        }

        val signal = startSignal(scanGeneration)
        try {
            val cursor = resolver.query(
                Media.getContentUri(MediaStore.VOLUME_EXTERNAL), columns, selection, selectionArgs,
                "${Media.DATE_TAKEN} DESC", signal,
            ) ?: throw IllegalStateException("no gallery cursor")
            cursor.use {
                val indices = columns.map(cursor::getColumnIndexOrThrow)
                while (isCurrent(scanGeneration) && cursor.moveToNext()) {
                    val id = cursor.longOrAbsent(indices[0])
                    if (id <= 0) continue
                    val taken = cursor.longOrAbsent(indices[1])
                    val modified = cursor.longOrAbsent(indices[2])
                    val added = cursor.longOrAbsent(indices[3])
                    val timeMs = when {
                        taken != ABSENT -> taken
                        modified in 1..Long.MAX_VALUE / 1_000 -> modified * 1_000
                        added in 1..Long.MAX_VALUE / 1_000 -> added * 1_000
                        else -> ABSENT
                    }
                    val bucket = cursor.getString(indices[8])
                    val offset = batched * STRIDE
                    words.fill(ABSENT, offset, offset + STRIDE)
                    words[offset + ID] = id
                    words[offset + DATE_TAKEN] = taken
                    words[offset + DATE_MODIFIED] = modified
                    words[offset + DATE_ADDED] = added
                    if (timeMs != ABSENT) words[offset + UTC_OFFSET] = zone.getOffset(timeMs) / 60_000L
                    words[offset + WIDTH] = cursor.longOrAbsent(indices[4])
                    words[offset + HEIGHT] = cursor.longOrAbsent(indices[5])
                    words[offset + ORIENTATION] = cursor.longOrAbsent(indices[6])
                    words[offset + FLAGS] = if (cursor.getInt(indices[7]) == 1) FAVORITE else 0L
                    words[offset + BUCKET] = if (bucket.isNullOrEmpty()) -1L
                    else dictionary.getOrPut(bucket) { dictionary.size.toLong() }
                    words[offset + FRONT_CAMERA] = -1
                    words[offset + FACES] = -1
                    words[offset + FACE_AREA] = -1
                    words.fill(-1, offset + NATURE, offset + NATURE + SCENE_SCORES)
                    val stamp = cursor.longOrAbsent(indices[10])
                    words[offset + GENERATION_MODIFIED] = stamp
                    synchronized(lock) {
                        if (isCurrent(scanGeneration) && stamp != ABSENT && known[id] == stamp)
                            knownMatches.add(id)
                    }
                    val eligible = (taken > 0 || modified > 0 || added > 0) &&
                        words[offset + WIDTH] >= MIN_EDGE && words[offset + HEIGHT] >= MIN_EDGE
                    rows.add(PhotoRow(id, timeMs, stamp, eligible))
                    if (++batched == BATCH_SIZE) flush()
                }
                flush()
            }
        } finally {
            releaseSignal(signal)
        }
        Log.i(TAG, "scan: stage1 rows=${rows.size} ms=${SystemClock.elapsedRealtime() - start}")
        return rows
    }

    private fun Cursor.longOrAbsent(index: Int) = if (isNull(index)) ABSENT else getLong(index)

    private fun window(rows: List<PhotoRow>, sinceMs: Long, maxPhotos: Int) = rows.asSequence()
        .filter { it.timeMs != ABSENT && it.timeMs >= sinceMs }
        .sortedWith(NEWEST_FIRST)
        .take(maxPhotos.coerceIn(0, MAX_PHOTOS))
        .toList()

    private fun analyseWindow(
        rows: List<PhotoRow>, withLocation: Boolean, token: Long, scanGeneration: Long, sink: Sink, known: Int,
    ) {
        val start = SystemClock.elapsedRealtime()
        val locationAllowed = mayReadLocation(withLocation)
        val completions = ExecutorCompletionService<Analysis?>(workerPool)
        val pending = mutableSetOf<Future<Analysis?>>()
        val batch = mutableListOf<Analysis>()
        var next = 0
        var count = 0
        var exifNs = 0L
        var thumbNs = 0L
        var facesNs = 0L
        var faces = 0L
        var unknown = 0
        var natureKnown = 0
        val largeRunsBefore = recognizer.largeRuns()
        var offsets = 0
        var lenses = 0
        var front = 0
        var gps = 0
        var lastFlush = start
        // Known photos count as finished from the start.
        var done = known
        var reported = -1

        fun reportProgress() {
            if (done == reported || !isCurrent(scanGeneration)) return
            sink.progress(token, done, rows.size + known)
            reported = done
        }

        fun submitNext() {
            if (next < rows.size) {
                val id = rows[next++].id
                pending.add(completions.submit { analyseOnce(id, locationAllowed, scanGeneration) })
            }
        }

        try {
            reportProgress()
            repeat(minOf(rows.size, workerCount)) { submitNext() }
            while (pending.isNotEmpty() && isCurrent(scanGeneration)) {
                val waitMs = (BATCH_INTERVAL_MS - (SystemClock.elapsedRealtime() - lastFlush)).coerceAtLeast(1)
                val finished = completions.poll(waitMs, TimeUnit.MILLISECONDS)
                if (finished != null) {
                    pending.remove(finished)
                    // Also a photo that a thumbnail request has already analysed (null result).
                    done++
                    finished.get()?.let { result ->
                        count++
                        exifNs += result.exifNs
                        thumbNs += result.thumbNs
                        facesNs += result.facesNs
                        faces += result.words[FACES].coerceAtLeast(0)
                        if (result.words[FACES] < 0 || !sceneKnown(result.words)) unknown++
                        if (sceneKnown(result.words)) natureKnown++
                        if (result.words[UTC_OFFSET] != ABSENT) offsets++
                        if (result.words[FRONT_CAMERA] >= 0) lenses++
                        if (result.words[FRONT_CAMERA] == 1L) front++
                        if (result.words[LATITUDE] != ABSENT) gps++
                        batch.add(result)
                    }
                    if (isCurrent(scanGeneration)) submitNext()
                }
                val now = SystemClock.elapsedRealtime()
                if (batch.size == BATCH_SIZE || now - lastFlush >= BATCH_INTERVAL_MS) {
                    emit(KIND_EXTRA, batch, scanGeneration, sink)
                    batch.clear()
                    reportProgress()
                    lastFlush = now
                }
            }
            emit(KIND_EXTRA, batch, scanGeneration, sink)
            reportProgress()
        } finally {
            pending.forEach { it.cancel(false) }
        }
        val ms = SystemClock.elapsedRealtime() - start
        val largeRuns = (recognizer.largeRuns() - largeRunsBefore).coerceAtLeast(0)
        Log.i(
            TAG, "scan: stage2 analysed=$count window=${rows.size + known} known=$known workers=$workerCount " +
                "location=$locationAllowed ms=$ms exif_ms=${exifNs / 1_000_000} " +
                "thumb_ms=${thumbNs / 1_000_000} faces_ms=${facesNs / 1_000_000} " +
                "faces_found=$faces unknown=$unknown nature_known=$natureKnown large_runs=$largeRuns " +
                "offsets=$offsets lenses=$lenses gps=$gps front=$front",
        )
    }

    /**
     * [analyseWindow] for the photos outside it: small batches far apart, no thumbnails, and no new photo
     * while the user waits for something or once a newer [epoch] replaced the pass. [known] count as
     * finished. After [MAX_LOAD_FAILURES] pictures in a row that do not load, something else than the
     * files is wrong: the pass gives up for this session and stores nothing about them. Logs counts and
     * times only.
     */
    private fun analyseBacklog(
        rows: List<PhotoRow>,
        known: Int,
        withLocation: Boolean,
        token: Long,
        scanGeneration: Long,
        epoch: Long,
        sink: Sink,
    ) {
        val total = rows.size + known
        val start = SystemClock.elapsedRealtime()
        val locationAllowed = mayReadLocation(withLocation)
        val completions = ExecutorCompletionService<Analysis?>(workerPool)
        val pending = mutableSetOf<Future<Analysis?>>()
        val batch = mutableListOf<Analysis>()
        var next = 0
        var done = known
        var failed = 0
        var lastFlush = start
        var lastLog = start
        /** The latest run of photos that did not load; kept back until one loads again. */
        val suspects = mutableListOf<Analysis>()

        fun replaced() = synchronized(lock) { backlogEpoch != epoch }

        fun flush() {
            emitBacklog(batch, scanGeneration, sink)
            batch.clear()
            if (rows.isNotEmpty() && isCurrent(scanGeneration)) sink.progress(token, done, total)
        }

        Log.i(TAG, "scan: backlog start total=$total known=$known location=$locationAllowed")
        try {
            while (isCurrent(scanGeneration) && suspects.size < MAX_LOAD_FAILURES &&
                (pending.isNotEmpty() || (next < rows.size && !replaced()))
            ) {
                while (pending.size < workerCount && next < rows.size && urgent.get() == 0 && !replaced()) {
                    val id = rows[next++].id
                    pending.add(completions.submit {
                        analyseOnce(id, locationAllowed, scanGeneration, older = true)
                    })
                }
                if (pending.isEmpty()) {
                    Thread.sleep(HOLD_POLL_MS)
                } else {
                    // With a timeout: after [shutdown] a queued task never completes.
                    completions.poll(HOLD_POLL_MS, TimeUnit.MILLISECONDS)?.let { finished ->
                        pending.remove(finished)
                        // Also a photo that a thumbnail request has already analysed (null result).
                        done++
                        finished.get()?.let { result ->
                            if (result.words[FLAGS] and ANALYSED == 0L) failed++
                            if (result.loadFailed) {
                                suspects.add(result)
                            } else {
                                batch.addAll(suspects)
                                suspects.clear()
                                batch.add(result)
                            }
                        }
                    }
                }
                val now = SystemClock.elapsedRealtime()
                if (batch.size >= BACKLOG_BATCH_SIZE || now - lastFlush >= BACKLOG_BATCH_INTERVAL_MS) {
                    flush()
                    lastFlush = now
                }
                if (now - lastLog >= BACKLOG_LOG_INTERVAL_MS) {
                    Log.i(TAG, "scan: backlog done=$done of $total failed=$failed")
                    lastLog = now
                }
            }
            val giveUp = suspects.size >= MAX_LOAD_FAILURES
            if (!giveUp) batch.addAll(suspects)
            flush()
            if (giveUp) {
                synchronized(lock) { backlogGaveUp = true }
                Log.w(TAG, "scan: backlog gave up after repeated load failures")
            }
            if (giveUp || replaced()) throw OperationCanceledException()
        } finally {
            pending.forEach { it.cancel(false) }
            Log.i(
                TAG, "scan: backlog end complete=${done == total && isCurrent(scanGeneration)} " +
                    "done=$done of $total failed=$failed ms=${SystemClock.elapsedRealtime() - start}",
            )
        }
    }

    private fun emitBacklog(results: List<Analysis>, scanGeneration: Long, sink: Sink) {
        if (results.isEmpty() || !isCurrent(scanGeneration)) return
        val words = LongArray(results.size * BACKLOG_STRIDE) { -1 }
        results.forEachIndexed { index, result ->
            val offset = index * BACKLOG_STRIDE
            result.words.copyInto(words, offset)
            result.colors?.copyInto(words, offset + STRIDE)
        }
        if (isCurrent(scanGeneration)) sink.batch(KIND_BACKLOG, words, emptyArray(), thumbnailDir.absolutePath)
    }

    private fun emit(
        kind: Int,
        results: List<Analysis>,
        scanGeneration: Long,
        sink: Sink,
        keepEmpty: Boolean = false,
    ) {
        if ((results.isEmpty() && !keepEmpty) || !isCurrent(scanGeneration)) return
        val words = LongArray(results.size * STRIDE)
        results.forEachIndexed { index, result -> result.words.copyInto(words, index * STRIDE) }
        if (isCurrent(scanGeneration)) sink.batch(kind, words, emptyArray(), thumbnailDir.absolutePath)
    }

    /**
     * Analyses one photo unless this scan already has. With [older] no thumbnail is written and the colours
     * are measured here instead.
     */
    private fun analyseOnce(
        id: Long,
        withLocation: Boolean,
        scanGeneration: Long,
        older: Boolean = false,
    ): Analysis? {
        synchronized(lock) {
            if (!isCurrent(scanGeneration) || !analysed.add(id)) return null
        }
        val signal = try {
            startSignal(scanGeneration)
        } catch (_: OperationCanceledException) {
            return null
        }
        try {
            val uri = photoUri(id)
            val result = Analysis(id)
            val exifStart = SystemClock.elapsedRealtimeNanos()
            attemptPhotoStep { readExif(uri, withLocation, signal, result) }
            result.exifNs = SystemClock.elapsedRealtimeNanos() - exifStart
            if (!isCurrent(scanGeneration)) return null

            val thumbStart = SystemClock.elapsedRealtimeNanos()
            val loaded = loadPicture(uri, signal, result)
            if (loaded != null) {
                attemptPhotoStep {
                    try {
                        val detect = fitToEdge(loaded, DETECT_EDGE)
                        try {
                            val small = fitToEdge(detect, THUMB_EDGE)
                            try {
                                if (!older) {
                                    attemptPhotoStep { writeThumbnail(id, small, scanGeneration, result.words) }
                                }
                                result.thumbNs = SystemClock.elapsedRealtimeNanos() - thumbStart
                                if (!isCurrent(scanGeneration)) return null
                                val facesStart = SystemClock.elapsedRealtimeNanos()
                                attemptPhotoStep { recognise(detect, result.words) }
                                if (older) attemptPhotoStep { measureColors(small, result) }
                                result.facesNs = SystemClock.elapsedRealtimeNanos() - facesStart
                            } finally {
                                if (small !== detect) small.recycle()
                            }
                        } finally {
                            if (detect !== loaded) detect.recycle()
                        }
                    } finally {
                        loaded.recycle()
                    }
                }
            }
            // Analysed only with faces and scene; otherwise a later scan tries the photo again.
            if (result.words[FACES] >= 0 && sceneKnown(result.words)) {
                result.words[FLAGS] = result.words[FLAGS] or ANALYSED
            }
            if (result.thumbNs == 0L) result.thumbNs = SystemClock.elapsedRealtimeNanos() - thumbStart
            return result
        } catch (_: OperationCanceledException) {
            return null
        } finally {
            releaseSignal(signal)
        }
    }

    /**
     * One decode at the detection size; the stored thumbnail is scaled down from it. Only a picture with
     * malformed data is marked [UNREADABLE], which is stored for good. Every other failure (lost access,
     * memory, full storage, provider gone) may pass, so a later start tries again.
     */
    private fun loadPicture(uri: Uri, signal: CancellationSignal, result: Analysis): Bitmap? {
        try {
            return resolver.loadThumbnail(uri, Size(DETECT_EDGE, DETECT_EDGE), signal)
        } catch (error: OperationCanceledException) {
            throw error
        } catch (error: ImageDecoder.DecodeException) {
            if (error.error == ImageDecoder.DecodeException.SOURCE_MALFORMED_DATA) {
                result.words[FLAGS] = result.words[FLAGS] or UNREADABLE
            }
        } catch (_: IOException) {
            // The file or the provider is not available right now.
        } catch (_: RuntimeException) {
            // Includes revoked access.
        } catch (_: OutOfMemoryError) {
            // Tried again by a later scan.
        }
        result.loadFailed = true
        return null
    }

    /**
     * Stores the colours of [bitmap] (thumbnail size) as [Recognizer.colors] returns them. Without memory
     * for them the row says [COLORS_DEFERRED], so that they do not count as failed for good.
     */
    private fun measureColors(bitmap: Bitmap, result: Analysis) {
        try {
            result.colors = withRgba(bitmap, colorBuffer, recognizer::colors)?.takeIf { it.size == COLOR_WORDS }
        } catch (_: OutOfMemoryError) {
            result.words[FLAGS] = result.words[FLAGS] or COLORS_DEFERRED
        }
    }

    private fun thumbnailOnly(id: Long, scanGeneration: Long): Analysis? {
        val signal = startSignal(scanGeneration)
        val result = Analysis(id)
        try {
            attemptPhotoStep {
                val loaded = resolver.loadThumbnail(photoUri(id), Size(THUMB_EDGE, THUMB_EDGE), signal)
                try {
                    val bitmap = fitToEdge(loaded, THUMB_EDGE)
                    try {
                        writeThumbnail(id, bitmap, scanGeneration, result.words)
                    } finally {
                        if (bitmap !== loaded) bitmap.recycle()
                    }
                } finally {
                    loaded.recycle()
                }
            }
            return result
        } finally {
            releaseSignal(signal)
        }
    }

    private fun fitToEdge(bitmap: Bitmap, edge: Int): Bitmap {
        // MediaStore can return a bitmap larger than the requested size.
        val longestEdge = maxOf(bitmap.width, bitmap.height)
        if (longestEdge <= edge) return bitmap
        val scale = edge.toDouble() / longestEdge
        val width = (bitmap.width * scale).roundToInt().coerceAtLeast(1)
        val height = (bitmap.height * scale).roundToInt().coerceAtLeast(1)
        return Bitmap.createScaledBitmap(bitmap, width, height, true)
    }

    private inline fun attemptPhotoStep(block: () -> Unit) {
        try {
            block()
        } catch (_: IOException) {
            // The image may be missing or unreadable.
        } catch (_: IllegalArgumentException) {
            // The URI, image or metadata may be malformed.
        } catch (_: SecurityException) {
            // Access may have been revoked after the gallery query.
        } catch (_: OperationCanceledException) {
            throw OperationCanceledException()
        } catch (_: RuntimeException) {
            // Framework decoders can reject unsupported image data with other runtime exceptions.
        } catch (_: OutOfMemoryError) {
            // Isolate a failed image allocation from the rest of the scan.
        }
    }

    private fun photoUri(id: Long): Uri = ContentUris.withAppendedId(Media.EXTERNAL_CONTENT_URI, id)

    private fun mayReadLocation(withLocation: Boolean) = withLocation &&
        app.checkSelfPermission(Manifest.permission.ACCESS_MEDIA_LOCATION) == PackageManager.PERMISSION_GRANTED

    /** [head] sees the file before the parser; it must not move the position of the stream. */
    private inline fun withExif(
        uri: Uri,
        signal: CancellationSignal,
        head: (FileInputStream, Long) -> Unit = { _, _ -> },
        read: (ExifInterface) -> Unit,
    ) {
        resolver.openAssetFileDescriptor(uri, "r", signal)?.use { asset ->
            asset.createInputStream().use { input ->
                head(input, asset.startOffset)
                read(ExifInterface(input))
            }
        }
    }

    /**
     * `android.media.ExifInterface` does not know the lens name, so the native side reads it from the start
     * of the file. Reads by position, which leaves the stream where the parser expects it.
     */
    private fun readFrontCamera(input: FileInputStream, start: Long, words: LongArray) {
        try {
            val head = headBuffer.get() ?: ByteArray(EXIF_HEAD_BYTES).also(headBuffer::set)
            val target = ByteBuffer.wrap(head)
            while (target.hasRemaining()) {
                if (input.channel.read(target, start + target.position()) <= 0) break
            }
            words[FRONT_CAMERA] = recognizer.frontCamera(head, target.position()) - 1L
        } catch (_: IOException) {
            // The camera stays unknown; the other EXIF values are still read.
        }
    }

    private fun readExif(uri: Uri, withLocation: Boolean, signal: CancellationSignal, result: Analysis) {
        val original = mayReadLocation(withLocation)
        val source = if (original) MediaStore.setRequireOriginal(uri) else uri
        withExif(source, signal, { input, start -> readFrontCamera(input, start, result.words) }) { exif ->
            val offset = exif.getAttribute(ExifInterface.TAG_OFFSET_TIME_ORIGINAL)
            val minutes = parseOffset(offset)
            if (minutes != null) {
                result.words[UTC_OFFSET] = minutes
                result.words[FLAGS] = result.words[FLAGS] or OFFSET_FROM_EXIF
            }
            if (original && mayReadLocation(withLocation)) {
                readGps(exif, result.words)
                result.words[FLAGS] = result.words[FLAGS] or LOCATION_READ
            }
        }
    }

    private fun parseOffset(value: String?): Long? {
        val parts = value?.let(OFFSET::matchEntire)?.groupValues ?: return null
        val hours = parts[2].toLong()
        val minutes = parts[3].toLong()
        if (hours > 18 || minutes > 59 || (hours == 18L && minutes != 0L)) return null
        return (hours * 60 + minutes) * if (parts[1] == "-") -1 else 1
    }

    private fun readGps(exif: ExifInterface, words: LongArray) {
        val pair = FloatArray(2)
        if (exif.getLatLong(pair) && pair[0] in -90f..90f && pair[1] in -180f..180f) {
            words[LATITUDE] = (pair[0].toDouble() * 10_000_000).roundToLong()
            words[LONGITUDE] = (pair[1].toDouble() * 10_000_000).roundToLong()
            val altitude = exif.getAltitude(Double.NaN)
            if (altitude.isFinite()) words[ALTITUDE] = (altitude * 10).roundToLong()
        }
    }

    private fun writeThumbnail(id: Long, bitmap: Bitmap, scanGeneration: Long, words: LongArray) {
        if (thumbnailDir.canonicalFile.parentFile != app.cacheDir.canonicalFile ||
            thumbnailDir.canonicalFile.name != "suggest" ||
            (!thumbnailDir.isDirectory && !thumbnailDir.mkdir() && !thumbnailDir.isDirectory)
        ) return
        val target = File(thumbnailDir, "t-$id.jpg")
        val temporary = File.createTempFile("t-$id.jpg.", ".tmp", thumbnailDir)
        try {
            val written = temporary.outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, 85, it) }
            synchronized(lock) {
                if (written && isCurrent(scanGeneration) && temporary.renameTo(target)) {
                    words[FLAGS] = words[FLAGS] or THUMBNAIL_WRITTEN
                }
            }
        } finally {
            if (temporary.canonicalFile.parentFile == thumbnailDir.canonicalFile) temporary.delete()
        }
    }

    /** Whether all scene scores of a row are known. */
    private fun sceneKnown(words: LongArray) = (NATURE until NATURE + SCENE_SCORES).all { words[it] >= 0 }

    /** Passes the pixels of [bitmap] (detection size) to the recogniser and stores its words. */
    private fun recognise(bitmap: Bitmap, words: LongArray) {
        val result = withRgba(bitmap, pixelBuffer, recognizer::analyse) ?: return
        if (result.size != 2 + SCENE_SCORES) return
        words[FACES] = result[0]
        words[FACE_AREA] = result[1]
        result.copyInto(words, NATURE, 2, result.size)
    }

    /** Calls [use] with the tightly packed RGBA pixels of [bitmap]; null if they cannot be had. */
    private fun withRgba(
        bitmap: Bitmap,
        buffer: ThreadLocal<ByteArray>,
        use: (ByteArray, Int, Int) -> LongArray?,
    ): LongArray? {
        // ARGB_8888 is laid out as R, G, B, A bytes in memory, the order the native side expects.
        val rgba = if (bitmap.config == Bitmap.Config.ARGB_8888 && bitmap.rowBytes == bitmap.width * 4) bitmap
        else bitmap.copy(Bitmap.Config.ARGB_8888, false) ?: return null
        try {
            if (rgba.rowBytes != rgba.width * 4) return null
            val size = rgba.byteCount
            val pixels = buffer.get()?.takeIf { it.size == size }
                ?: ByteArray(size).also(buffer::set)
            rgba.copyPixelsToBuffer(ByteBuffer.wrap(pixels))
            return use(pixels, rgba.width, rgba.height)
        } finally {
            if (rgba !== bitmap) rgba.recycle()
        }
    }

    companion object {
        const val STRIDE = 26

        /** Token of requests that never report `done`. */
        private const val NO_TOKEN = 0L
        const val ABSENT = Long.MIN_VALUE
        const val KIND_BASE = 0
        const val KIND_EXTRA = 1
        const val KIND_LOCATIONS = 2
        const val KIND_BACKLOG = 3
        // Same values as `COLOR_WORDS` and `BACKLOG_STRIDE` in native_events.rs.
        private const val COLOR_WORDS = 14
        const val BACKLOG_STRIDE = STRIDE + COLOR_WORDS
        // The background analysis: rarer batches than the window's, each costs the UI thread.
        private const val BACKLOG_BATCH_SIZE = 64
        private const val BACKLOG_BATCH_INTERVAL_MS = 5_000L
        private const val BACKLOG_LOG_INTERVAL_MS = 60_000L
        private const val HOLD_POLL_MS = 100L
        private const val MAX_LOAD_FAILURES = 20
        private const val BATCH_SIZE = 200
        private const val BATCH_INTERVAL_MS = 1_000L
        private const val MAX_PHOTOS = 3_000
        // Same values as `MAX_GALLERY_PHOTOS` and `MIN_EDGE` on the Rust side.
        private const val MAX_PLACES = 100_000
        private const val MIN_EDGE = 200L
        // Larger and rarer than the analysis batches: places are cheap and each batch costs the UI thread.
        private const val PLACE_BATCH_SIZE = 500
        private const val PLACE_BATCH_INTERVAL_MS = 2_000L
        private val NEWEST_FIRST = compareByDescending<PhotoRow> { it.timeMs }.thenByDescending { it.id }
        private const val THUMB_EDGE = 256
        // Faces are detected on a larger bitmap than the stored thumbnail: small faces vanish at 256 px.
        private const val DETECT_EDGE = 512
        // Same value as `EXIF_HEAD_BYTES` in collage-core; a longer buffer is rejected there.
        private const val EXIF_HEAD_BYTES = 128 * 1024
        private val THUMBNAIL_NAME = Regex("t-\\d+\\.jpg(?:\\.[A-Za-z0-9_-]+\\.tmp)?")
        private val OFFSET = Regex("([+-])([0-9]{2}):([0-9]{2})")
        private const val TAG = "dimuli"
        private const val ID = 0
        private const val DATE_TAKEN = 1
        private const val DATE_MODIFIED = 2
        private const val DATE_ADDED = 3
        private const val UTC_OFFSET = 4
        private const val WIDTH = 5
        private const val HEIGHT = 6
        private const val ORIENTATION = 7
        private const val FLAGS = 8
        private const val BUCKET = 9
        private const val FRONT_CAMERA = 10
        private const val LATITUDE = 11
        private const val LONGITUDE = 12
        private const val ALTITUDE = 13
        private const val FACES = 14
        private const val FACE_AREA = 15
        private const val GENERATION_MODIFIED = 16
        // First scene score (nature, 17); mountain (18) to sunset (25) follow, as in native_events.rs.
        private const val NATURE = 17
        private const val SCENE_SCORES = 9
        private const val FAVORITE = 1L
        private const val THUMBNAIL_WRITTEN = 2L
        private const val OFFSET_FROM_EXIF = 4L
        private const val ANALYSED = 8L
        private const val LOCATION_READ = 16L
        private const val UNREADABLE = 32L
        private const val COLORS_DEFERRED = 64L

        private fun emptyWords(id: Long) = LongArray(STRIDE) { ABSENT }.apply {
            this[ID] = id
            this[FLAGS] = 0
            this[BUCKET] = -1
            this[FRONT_CAMERA] = -1
            this[FACES] = -1
            this[FACE_AREA] = -1
            fill(-1, NATURE, NATURE + SCENE_SCORES)
        }

        private val columns = arrayOf(
            Media._ID, Media.DATE_TAKEN, Media.DATE_MODIFIED, Media.DATE_ADDED, Media.WIDTH,
            Media.HEIGHT, Media.ORIENTATION, Media.IS_FAVORITE, Media.BUCKET_DISPLAY_NAME,
            Media.RELATIVE_PATH, MediaStore.MediaColumns.GENERATION_MODIFIED,
        )
        private val selection =
            "(${Media.RELATIVE_PATH} IS NULL OR (${Media.RELATIVE_PATH} NOT LIKE ? " +
                "AND ${Media.RELATIVE_PATH} NOT LIKE ?)) " +
                "AND (${Media.BUCKET_DISPLAY_NAME} IS NULL OR ${Media.BUCKET_DISPLAY_NAME} NOT LIKE ?) " +
                "AND ${Media.WIDTH} >= ? AND ${Media.HEIGHT} >= ?"
        private val selectionArgs = arrayOf("Pictures/dimuli/%", "%Screenshots/%", "%creenshot%", "200", "200")
    }
}
