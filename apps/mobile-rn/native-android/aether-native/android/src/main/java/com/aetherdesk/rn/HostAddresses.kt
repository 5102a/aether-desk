package com.aetherdesk.rn

import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface

/** Only advertise addresses bound to an up, local LAN interface, never a VPN or cellular route. */
internal fun lanInterfaces(): Set<InetAddress> = runCatching {
    NetworkInterface.getNetworkInterfaces().asSequence()
        .filter { it.isUp && !it.isLoopback && !it.isPointToPoint && !it.isVirtual }
        .filter { it.name.startsWith("wlan") || it.name.startsWith("eth") || it.name.startsWith("usb") }
        .flatMap { it.inetAddresses.asSequence() }
        .toSet()
}.getOrDefault(emptySet())

internal fun pairingAddresses(sockets: List<String>, local: Set<InetAddress>): List<String> =
    sockets.distinct().mapNotNull { socket ->
        val port = socket.substringAfterLast(':', "").toIntOrNull() ?: return@mapNotNull null
        if (port !in 1..65535) return@mapNotNull null
        // Rust SocketAddr strings are numeric. Never resolve hostnames or scoped link-local addresses.
        val literal = socket.substringBeforeLast(':').removeSurrounding("[", "]")
        if (literal.isBlank() || literal.any { it !in "0123456789abcdefABCDEF:." }) return@mapNotNull null
        if (':' !in literal && literal.count { it == '.' } != 3) return@mapNotNull null
        val address = runCatching { InetAddress.getByName(literal) }.getOrNull() ?: return@mapNotNull null
        if (address !in local || address.isLoopbackAddress || address.isAnyLocalAddress ||
            address.isLinkLocalAddress || address.isMulticastAddress
        ) return@mapNotNull null
        val priority = when {
            address is Inet4Address && address.isSiteLocalAddress -> 0
            address is Inet4Address -> 1
            else -> 2
        }
        priority to socket
    }.sortedBy { it.first }.map { it.second }
