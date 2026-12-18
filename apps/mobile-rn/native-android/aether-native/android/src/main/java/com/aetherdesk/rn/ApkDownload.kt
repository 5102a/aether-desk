package com.aetherdesk.rn

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

/** Keep interrupted transfers in the app cache. Only the caller's whole-file hash can authorize installation. */
internal fun downloadApk(url: String, part: File, progress: (Long, Long?) -> Unit) {
    var offset = part.length()
    while (true) {
        val conn = openApkConnection(url, offset)
        try {
            val total = when (val code = conn.responseCode) {
                HttpURLConnection.HTTP_OK -> {
                    offset = 0 // Server ignored Range. Truncate instead of appending a second copy.
                    conn.contentLengthLong.takeIf { it >= 0 }
                }
                HttpURLConnection.HTTP_PARTIAL -> {
                    val rangeFields = conn.getHeaderField("Content-Range")?.let { range ->
                        Regex("bytes $offset-([0-9]+)/([0-9]+)").matchEntire(range)?.groupValues
                    }
                    val end = rangeFields?.get(1)?.toLongOrNull()
                    val length = rangeFields?.get(2)?.toLongOrNull()
                    if (length == null || length <= offset || end != length - 1 ||
                        (conn.contentLengthLong >= 0 && conn.contentLengthLong != length - offset)
                    ) throw IOException("更新包续传范围不匹配")
                    length
                }
                416 -> {
                    if (offset == 0L) throw IOException("更新包下载失败（HTTP 416）")
                    offset = 0
                    continue
                }
                else -> throw IOException("更新包下载失败（HTTP $code）")
            }
            var downloaded = offset
            conn.inputStream.use { input ->
                FileOutputStream(part, offset > 0).use { output ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val count = input.read(buf)
                        if (count < 0) break
                        output.write(buf, 0, count)
                        downloaded += count
                        progress(downloaded, total)
                    }
                }
            }
            if (total != null && downloaded != total) throw IOException("更新包下载中断，请重试")
            return
        } finally {
            conn.disconnect()
        }
    }
}

private fun openApkConnection(startUrl: String, offset: Long): HttpURLConnection {
    var url = URL(startUrl)
    repeat(6) {
        val conn = (url.openConnection() as HttpURLConnection).apply {
            instanceFollowRedirects = false
            connectTimeout = 20_000
            readTimeout = 60_000
            setRequestProperty("User-Agent", "AetherDesk-Android")
            setRequestProperty("Accept-Encoding", "identity")
            if (offset > 0) setRequestProperty("Range", "bytes=$offset-")
        }
        try {
            if (conn.responseCode !in 300..399) return conn
            val location = conn.getHeaderField("Location")
            if (location.isNullOrBlank()) throw IOException("重定向缺少 Location 头")
            url = URL(url, location)
        } catch (e: Exception) {
            conn.disconnect()
            throw e
        }
        conn.disconnect()
    }
    throw IOException("更新包下载重定向次数过多")
}
