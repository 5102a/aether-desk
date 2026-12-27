package com.aetherdesk.rn

private val peerKey = Regex("[a-f0-9]{64}")

internal data class HostGrant(
    val id: String,
    val desktopView: Boolean,
    val inputControl: Boolean,
    val expiresAt: Long? = null,
    val boundMac: String = "",
)

internal fun epochSeconds() = System.currentTimeMillis() / 1000

internal data class HostAuthorization(private val grants: Map<String, HostGrant> = emptyMap()) {
    fun viewers(now: Long) = grants.filterValues { it.expiresAt == null || it.expiresAt > now }.keys

    fun onlyRemovesFrom(previous: HostAuthorization) =
        grants.all { (id, grant) -> previous.grants[id] == grant }

    fun hasExpiry(peers: Set<String>) = peers.any { grants[it]?.expiresAt != null }

    fun canStart(requested: Set<String>, now: Long) =
        requested.isNotEmpty() && requested == viewers(now)

    fun canView(peer: String?, now: Long): Boolean {
        val grant = grants[peer] ?: return false
        return grant.expiresAt == null || grant.expiresAt > now
    }

    fun canControl(peer: String?, now: Long) = canView(peer, now) && grants[peer]?.inputControl == true

    companion object {
        fun from(entries: List<HostGrant>): HostAuthorization {
            val unique = entries.associateBy { it.id.trim().lowercase() }
            if (unique.size != entries.size) return HostAuthorization()
            return HostAuthorization(unique.filter { (id, grant) ->
                peerKey.matches(id) && grant.desktopView && grant.boundMac.isBlank()
            })
        }
    }
}
