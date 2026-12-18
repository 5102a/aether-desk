package com.aetherdesk.host

import kotlin.math.roundToInt

/** Logical display pixels, including system bars. Rotation distinguishes a 180° turn. */
internal data class CaptureGeometry(val width: Int, val height: Int, val rotation: Int) {
    init {
        require(width > 0 && height > 0)
    }

    // Scale both dimensions together. Rust advertises at least 360 x 640.
    private val scale = maxOf(
        minOf(1f, 720f / minOf(width, height)),
        368f / width,
        640f / height,
    )
    val encodedWidth = (width * scale / 16f).roundToInt() * 16
    val encodedHeight = (height * scale / 16f).roundToInt() * 16

    fun matchesContent(w: Int, h: Int) = w == width && h == height

    /** Invert the virtual display's centered uniform scale, rejecting padding instead of clipping it. */
    fun screenPoint(normX: Float, normY: Float): Pair<Float, Float>? {
        val fit = minOf(encodedWidth.toFloat() / width, encodedHeight.toFloat() / height)
        val x = (normX - 0.5f) * encodedWidth / fit + width / 2f
        val y = (normY - 0.5f) * encodedHeight / fit + height / 2f
        if (x !in 0f..width.toFloat() || y !in 0f..height.toFloat()) return null
        return x.coerceIn(1f, width - 1f) to y.coerceIn(1f, height - 1f)
    }
}
