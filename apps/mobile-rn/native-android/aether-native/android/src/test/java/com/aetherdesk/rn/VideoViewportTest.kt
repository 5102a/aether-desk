package com.aetherdesk.rn

import org.junit.Assert.assertEquals
import org.junit.Test

class VideoViewportTest {
    @Test fun centersLandscapeDesktopOnPhone() {
        assertEquals(VideoViewport(0, 596, 1080, 608), fitVideo(1080, 1800, 1920, 1080))
    }

    @Test fun refitsOnPortraitDisplaySwitchAndRotation() {
        assertEquals(VideoViewport(630, 0, 540, 960), fitVideo(1800, 960, 1080, 1920))
        assertEquals(VideoViewport(0, 0, 960, 540), fitVideo(960, 540, 1920, 1080))
    }
}
