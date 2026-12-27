package com.aetherdesk.data

import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json

// Standalone JVM smoke test. No Android device, network or real credentials.
fun main() {
    val json = Json { encodeDefaults = true; ignoreUnknownKeys = true }
    val store = PersistedStore(
        devices = listOf(SavedDevice("id", "Desk", relayToken = "device-fixture")),
        prefs = AppPrefs(defaultRelayToken = "default-fixture", defaultFps = 30),
    )
    val encoded = json.encodeToString(store)
    check(!encoded.contains("fixture"))
    check(!encoded.contains("relayToken", ignoreCase = true))
    check(store.devices.single().relayToken == "device-fixture")
    check(store.prefs.defaultRelayToken == "default-fixture")
    val loaded = json.decodeFromString<PersistedStore>(encoded)
    check(loaded.devices.single().relayToken.isEmpty())
    check(loaded.prefs.defaultRelayToken.isEmpty())
    check(loaded.devices.single().name == "Desk" && loaded.prefs.defaultFps == 30)
    val older = json.decodeFromString<PersistedStore>(
        """{"devices":[{"id":"id","name":"Desk","relayToken":"old"}],"prefs":{"defaultRelayToken":"old","defaultFps":30}}"""
    )
    check(older == loaded)
    check(older.prefs.inboundPeerIds().isEmpty())
    val id = "a".repeat(64)
    val saved = loaded.copy(devices = listOf(SavedDevice(id, "Saved")))
    check(saved.prefs.inboundPeerIds().isEmpty())
    val paired = saved.copy(prefs = saved.prefs.copy(extraAllowedPeerIds = listOf(id, id.uppercase())))
    val restarted = json.decodeFromString<PersistedStore>(json.encodeToString(paired))
    check(restarted.prefs.inboundPeerIds() == listOf(id))
    check(restarted.copy(devices = emptyList()).prefs.inboundPeerIds() == listOf(id))
    val unpaired = restarted.copy(prefs = restarted.prefs.copy(extraAllowedPeerIds = emptyList()))
    val revoked = json.decodeFromString<PersistedStore>(json.encodeToString(unpaired))
    check(revoked.devices.single().id == id && revoked.prefs.inboundPeerIds().isEmpty())
    val prefs = store.prefs.copy(defaultRelayUrl = "https://first.example.com/")
    val device = loaded.devices.single()
    check(prefs.tokenFor(device) == "default-fixture")
    check(prefs.tokenFor(device.copy(relayUrl = prefs.defaultRelayUrl)) == "default-fixture")
    val other = device.copy(relayUrl = "https://second.example.com/")
    check(prefs.tokenFor(other).isEmpty())
    check(prefs.tokenFor(other.copy(relayToken = "device-fixture")) == "device-fixture")
    println("PASS mobile store round trip")
}
