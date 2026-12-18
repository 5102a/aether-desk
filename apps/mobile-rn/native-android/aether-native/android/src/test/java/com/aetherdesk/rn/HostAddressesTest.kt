package com.aetherdesk.rn

import java.net.InetAddress
import org.junit.Assert.assertEquals
import org.junit.Test

class HostAddressesTest {
    @Test fun prioritizesLocalIpv4AndExcludesLoopbackUnboundAndLinkLocal() {
        val local = listOf("192.168.3.5", "fd00::1", "127.0.0.1", "fe80::1", "0.0.0.0")
            .map(InetAddress::getByName).toSet()
        val addresses = pairingAddresses(listOf(
            "127.0.0.1:55", "[fe80::1]:40", "0.0.0.0:443", "10.2.2.2:80", "[fd00::1]:33",
            "192.168.3.5:0", "192.168.3.5:45", "192.168.3.5:45",
        ), local)
        assertEquals(listOf("192.168.3.5:45", "[fd00::1]:33"), addresses)
    }
}
