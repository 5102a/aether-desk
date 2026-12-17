package com.aetherdesk.rn

import android.content.Context
import android.os.Build
import com.aetherdesk.sdk.AetherMultiWindowClient
import com.aetherdesk.sdk.AetherStreamSlot
import java.io.File

/**
 * Process-scoped holder sharing one Rust UniFFI [AetherMultiWindowClient] (Ed25519 identity +
 * Tokio runtime) and one primary [AetherStreamSlot] across [AetherNativeModule] and
 * [AetherVideoSurfaceView].
 */
object AetherRuntimeHolder {
    private val lock = Any()
    private var client: AetherMultiWindowClient? = null

    fun getClient(context: Context): AetherMultiWindowClient = synchronized(lock) {
        client ?: run {
            val dataDir = File(context.applicationContext.filesDir, "core").apply { mkdirs() }
            val created = AetherMultiWindowClient(
                dataDir = dataDir,
                deviceName = Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android Aether",
            )
            client = created
            created
        }
    }

    fun getMainSlot(context: Context): AetherStreamSlot =
        getClient(context).getOrCreateSlot("main")
}
