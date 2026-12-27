package com.aetherdesk.rn

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HostAuthorizationTest {
    private val viewer = HostGrant("a".repeat(64), desktopView = true, inputControl = false)
    private val controller = HostGrant("b".repeat(64), desktopView = true, inputControl = true)
    private val grants = HostAuthorization.from(listOf(viewer, controller))

    @Test fun requiresCurrentNonEmptyAllowlist() {
        assertFalse(HostAuthorization().canStart(emptySet(), 100))
        assertFalse(grants.canStart(setOf(viewer.id), 100))
        assertTrue(grants.canStart(setOf(controller.id, viewer.id), 100))
        assertFalse(HostAuthorization.from(listOf(viewer, viewer.copy(id = viewer.id.uppercase(), inputControl = true)))
            .canStart(setOf(viewer.id), 100))
    }

    @Test fun checksActivePeerAndRejectsMissingOrViewOnlyInputRights() {
        assertFalse(grants.canControl(null, 100))
        assertFalse(grants.canControl("c".repeat(64), 100))
        assertTrue(grants.canView(viewer.id, 100))
        assertFalse(grants.canControl(viewer.id, 100))
        assertTrue(grants.canControl(controller.id, 100))
    }

    @Test fun downgradeAndRemovalInvalidateTheSessionEvenIfIdsStayTheSame() {
        val downgraded = HostAuthorization.from(listOf(viewer, controller.copy(inputControl = false)))
        assertFalse(downgraded.onlyRemovesFrom(grants))
        assertFalse(downgraded.canControl(controller.id, 100))
        val revoked = HostAuthorization.from(listOf(viewer, controller.copy(desktopView = false)))
        assertTrue(revoked.onlyRemovesFrom(grants))
        assertFalse(grants.onlyRemovesFrom(revoked))
        assertTrue(revoked.canView(viewer.id, 100))
        assertFalse(revoked.canView(controller.id, 100))
        assertFalse(revoked.canControl(controller.id, 100))
    }

    @Test fun expiredAndMacRestrictedGrantsCannotViewOrControl() {
        val limited = HostAuthorization.from(listOf(
            viewer.copy(boundMac = "bound"), controller.copy(expiresAt = 101),
        ))
        assertFalse(limited.canView(viewer.id, 100))
        assertTrue(limited.canStart(setOf(controller.id), 100))
        assertFalse(limited.canStart(setOf(controller.id), 101))
        assertFalse(limited.canView(controller.id, 101))
        assertFalse(limited.canControl(controller.id, 101))
    }
}
