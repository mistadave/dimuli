package ch.staeheli.dimuli

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File
import java.io.FileNotFoundException

/**
 * Serves the share files `<cacheDir>/share/dimuli-<millis>.jpg`, read-only (D-09: no AndroidX
 * FileProvider). Not exported; receivers get access only through the temporary read grant of the
 * share intent. Every share uses a new name, so an old grant never reaches a later collage. The only
 * path segment of the URI must match [NAME] exactly (no `/`, no `..`); the file is then resolved
 * inside the share directory.
 */
class ShareProvider : ContentProvider() {
    override fun onCreate() = true

    /** The validated file name of [uri], or null if it is not a share URI of this provider. */
    private fun nameOf(uri: Uri): String? {
        if (uri.scheme != "content" || uri.authority != AUTHORITY) return null
        val segments = uri.pathSegments
        if (segments.size != 1) return null
        return segments[0].takeIf { isShareName(it) }
    }

    private fun fileOf(name: String): File {
        val dir = context?.cacheDir ?: throw FileNotFoundException("no context")
        return File(File(dir, "share"), name)
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val name = nameOf(uri) ?: throw FileNotFoundException("unknown uri")
        if (mode != "r") throw SecurityException("read-only provider")
        return ParcelFileDescriptor.open(fileOf(name), ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(
        uri: Uri,
        projection: Array<String>?,
        selection: String?,
        selectionArgs: Array<String>?,
        sortOrder: String?,
    ): Cursor {
        val name = nameOf(uri) ?: throw FileNotFoundException("unknown uri")
        val file = fileOf(name)
        if (!file.exists()) throw FileNotFoundException("nothing shared")
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val row = columns.map { column ->
            when (column) {
                OpenableColumns.DISPLAY_NAME -> name
                OpenableColumns.SIZE -> file.length()
                else -> null
            }
        }
        return MatrixCursor(columns, 1).apply { addRow(row) }
    }

    override fun getType(uri: Uri): String? = if (nameOf(uri) != null) "image/jpeg" else null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<String>?) = 0

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<String>?) = 0

    companion object {
        private const val AUTHORITY = "ch.staeheli.dimuli.share"
        private val NAME = Regex("dimuli-\\d{1,19}\\.jpg")

        /** True for names this provider serves (strict; also guards the cleanup of old files). */
        fun isShareName(name: String) = NAME.matches(name)

        /** A fresh, unique file name for one share. */
        fun newName() = "dimuli-${System.currentTimeMillis()}.jpg"

        fun uri(name: String): Uri = Uri.parse("content://$AUTHORITY/$name")
    }
}
