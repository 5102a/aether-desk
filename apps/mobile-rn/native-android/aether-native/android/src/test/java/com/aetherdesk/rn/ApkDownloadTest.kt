package com.aetherdesk.rn

import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.FutureTask
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ApkDownloadTest {
    @get:Rule val files = TemporaryFolder()
    private val server = ServerSocket(0, 4, InetAddress.getByName("127.0.0.1")).apply { soTimeout = 5000 }
    private val url = "http://127.0.0.1:${server.localPort}/apk"

    @After fun stop() = server.close()

    // Use real HTTP connections so truncated bodies and redirects exercise the client itself.
    private fun serve(vararg replies: String): FutureTask<List<String?>> {
        val task = FutureTask {
            replies.map { reply ->
                server.accept().use { socket ->
                    socket.soTimeout = 5000
                    val reader = socket.getInputStream().bufferedReader()
                    val range = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }
                        .toList().firstOrNull { it.startsWith("Range:", ignoreCase = true) }
                    socket.getOutputStream().write("HTTP/1.1 $reply".toByteArray())
                    range?.substringAfter(':')?.trim()
                }
            }
        }
        Thread(task, "apk-test").apply { isDaemon = true }.start()
        return task
    }

    @Test fun retriesTruncatedDownloadFromFirstMissingByteAcrossRedirect() {
        val file = files.newFile()
        val requests = serve(
            "200 OK\r\nContent-Length: 6\r\n\r\nabc",
            "302 Found\r\nLocation: /asset\r\nContent-Length: 0\r\n\r\n",
            "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef",
        )
        assertThrows(IOException::class.java) { downloadApk(url, file) { _, _ -> } }
        assertEquals("abc", file.readText())
        val progress = mutableListOf<Pair<Long, Long?>>()
        downloadApk(url, file) { done, total -> progress.add(done to total) }
        assertEquals(listOf(null, "bytes=3-", "bytes=3-"), requests.get())
        assertEquals("abcdef", file.readText())
        assertEquals(6L to 6L, progress.last())
    }

    @Test fun replacesPartialWhenRangeIsIgnored() {
        val file = files.newFile().apply { writeText("old") }
        val requests = serve("200 OK\r\nContent-Length: 6\r\n\r\nabcdef")
        downloadApk(url, file) { _, _ -> }
        assertEquals(listOf("bytes=3-"), requests.get())
        assertEquals("abcdef", file.readText())
    }

    @Test fun retriesUnsatisfiableRangeOnceWithoutOffset() {
        val file = files.newFile().apply { writeText("oversize") }
        val requests = serve(
            "416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
            "200 OK\r\nContent-Length: 3\r\n\r\nabc",
        )
        downloadApk(url, file) { _, _ -> }
        assertEquals(listOf("bytes=8-", null), requests.get())
        assertEquals("abc", file.readText())
    }

    @Test fun leavesPartialUntouchedOnServerError() {
        val file = files.newFile().apply { writeText("abc") }
        serve("503 Service Unavailable\r\nContent-Length: 4\r\n\r\nbusy")
        assertThrows(IOException::class.java) { downloadApk(url, file) { _, _ -> } }
        assertEquals("abc", file.readText())
    }

    @Test fun refusesWrongRangeWithoutAppending() {
        val file = files.newFile().apply { writeText("abc") }
        serve("206 Partial Content\r\nContent-Range: bytes 1-5/6\r\nContent-Length: 5\r\n\r\nbcdef")
        assertThrows(IOException::class.java) { downloadApk(url, file) { _, _ -> } }
        assertEquals("abc", file.readText())
    }
}
