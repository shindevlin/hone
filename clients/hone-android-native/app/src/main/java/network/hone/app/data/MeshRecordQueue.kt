package network.hone.app.data

import java.io.File
import java.io.FileOutputStream
import java.io.RandomAccessFile
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/**
 * No-drop persistent queue of radio records (one JSON object per line). Each [add] is synced to disk before it
 * returns, so a record survives the app being killed; records leave only through [remove], after the batch that
 * holds them was stored and queued for signing. A line torn by a crash mid-write is fenced off by the next add.
 * ponytail: no size cap (a cap would drop); fine at radio rates (~5 MB/day busy), add one if phones fill up.
 */
class MeshRecordQueue(private val f: File) {
    @Synchronized
    fun add(line: String) {
        require('\n' !in line) { "one record per line" }
        val torn = f.exists() && f.length() > 0 && RandomAccessFile(f, "r").use { it.seek(it.length() - 1); it.read() != '\n'.code }
        FileOutputStream(f, true).use { o ->
            o.write(((if (torn) "\n" else "") + line + "\n").toByteArray())
            o.fd.sync()
        }
    }

    /** The oldest [max] records, in order (nothing is removed). */
    @Synchronized
    fun peek(max: Int): List<String> =
        if (!f.exists()) emptyList() else f.useLines { s -> s.filter { it.isNotBlank() }.take(max).toList() }

    @Synchronized
    fun size(): Int = if (!f.exists()) 0 else f.useLines { s -> s.count { it.isNotBlank() } }

    /** Drops the oldest [n] records (those [peek] returned), atomically. */
    @Synchronized
    fun remove(n: Int) {
        if (n <= 0 || !f.exists()) return
        val tmp = File(f.parentFile, f.name + ".tmp")
        f.useLines { s -> tmp.bufferedWriter().use { w -> s.filter { it.isNotBlank() }.drop(n).forEach { w.write(it); w.write("\n") } } }
        FileOutputStream(tmp, true).use { it.fd.sync() }
        Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
    }
}
