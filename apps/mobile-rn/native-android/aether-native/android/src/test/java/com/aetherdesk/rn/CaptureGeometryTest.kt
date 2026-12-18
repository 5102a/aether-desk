package com.aetherdesk.rn

import com.aetherdesk.host.CaptureGeometry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CaptureGeometryTest {
    @Test fun scalesLandscapeAndPortraitUniformly() {
        val landscape = CaptureGeometry(1920, 1080, 1)
        assertEquals(1280, landscape.encodedWidth)
        assertEquals(720, landscape.encodedHeight)
        assertEquals(480f to 810f, landscape.screenPoint(0.25f, 0.75f))
        val portrait = CaptureGeometry(1080, 2400, 0)
        assertEquals(720, portrait.encodedWidth)
        assertEquals(1600, portrait.encodedHeight)
        assertEquals(540f to 1200f, portrait.screenPoint(0.5f, 0.5f))
    }

    @Test fun rejectsPaddingAndMapsTheActualContent() {
        val screen = CaptureGeometry(1080, 2340, 0)
        assertEquals(1568, screen.encodedHeight)
        assertNull(screen.screenPoint(0.5f, 0.001f))
        assertNull(screen.screenPoint(0.5f, 0.999f))
        assertNull(screen.screenPoint(Float.NaN, 0.5f))
        val point = checkNotNull(screen.screenPoint(0.5f, (4f + 390f) / 1568f))
        assertEquals(585f, point.second, 0.01f)
    }

    @Test fun distinguishesRotationAndPartialCapture() {
        val screen = CaptureGeometry(1080, 2400, 0)
        assertTrue(screen.matchesContent(1080, 2400))
        assertFalse(screen.matchesContent(2400, 1080))
        assertFalse(screen.matchesContent(1080, 1200))
        assertTrue(screen != screen.copy(rotation = 2))
    }
}
