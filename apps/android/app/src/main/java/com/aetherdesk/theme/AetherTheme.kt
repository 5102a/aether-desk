package com.aetherdesk.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/**
 * Official AetherDesk Fusion · Spatial Bento Glass Design System tokens
 * synced 1:1 with `design/DESIGN.md` & `design/tokens.css`.
 */
@Immutable
data class AetherColors(
    val isDark: Boolean,
    val bgCanvas: Color,
    val bgCard: Color,
    val bgCardElevated: Color,
    val bgDock: Color,
    val bgTopBar: Color,
    val bgInput: Color,
    val borderHairline: Color,
    val borderHighlight: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textTertiary: Color,
    val accent: Color,
    val accentSoft: Color,
    val accentSecondary: Color,
    val success: Color,
    val successSoft: Color,
    val warning: Color,
    val warningSoft: Color,
    val danger: Color,
    val dangerSoft: Color,
    val hudBackdrop: Color,
)

val SpatialDarkColors = AetherColors(
    isDark = true,
    bgCanvas = Color(0xFF0A0E17),
    bgCard = Color(0xCC141B2A),
    bgCardElevated = Color(0xD91D273D),
    bgDock = Color(0xE6131A29),
    bgTopBar = Color(0xE60F1523),
    bgInput = Color(0xFF0E1422),
    borderHairline = Color(0x1FFFFFFF),
    borderHighlight = Color(0x2EFFFFFF),
    textPrimary = Color(0xFFF1F5F9),
    textSecondary = Color(0xFF94A3B8),
    textTertiary = Color(0xFF64748B),
    accent = Color(0xFF38BDF8),
    accentSoft = Color(0x2638BDF8),
    accentSecondary = Color(0xFF3B82F6),
    success = Color(0xFF34D399),
    successSoft = Color(0x2434D399),
    warning = Color(0xFFFBBF24),
    warningSoft = Color(0x24FBBF24),
    danger = Color(0xFFF87171),
    dangerSoft = Color(0x24F87171),
    hudBackdrop = Color(0xB80A0E16),
)

val PorcelainLightColors = AetherColors(
    isDark = false,
    bgCanvas = Color(0xFFF3F6FB),
    bgCard = Color(0xF0FFFFFF),
    bgCardElevated = Color(0xFFFFFFFF),
    bgDock = Color(0xEBFFFFFF),
    bgTopBar = Color(0xF2E8EFF9),
    bgInput = Color(0xFFF8FAFD),
    borderHairline = Color(0x170F172A),
    borderHighlight = Color(0xCCFFFFFF),
    textPrimary = Color(0xFF0F172A),
    textSecondary = Color(0xFF475569),
    textTertiary = Color(0xFF64748B),
    accent = Color(0xFF2563EB),
    accentSoft = Color(0x1A2563EB),
    accentSecondary = Color(0xFF0284C7),
    success = Color(0xFF16A34A),
    successSoft = Color(0x1A16A34A),
    warning = Color(0xFFD97706),
    warningSoft = Color(0x1AD97706),
    danger = Color(0xFFDC2626),
    dangerSoft = Color(0x1ADC2626),
    hudBackdrop = Color(0xBD0A0E16),
)

val LocalAetherColors = staticCompositionLocalOf { SpatialDarkColors }

/**
 * Component-scoped spacing & 4dp grid constants (strictly matching `AGENTS.md`).
 */
object AetherSpacing {
    val InlineIconText = 6.dp
    val SiblingControls = 8.dp
    val BentoGrid = 10.dp
    val CardPadSm = 14.dp
    val CardPadLg = 18.dp
    val SectionGap = 18.dp
    val TouchTargetMin = 48.dp
}

/**
 * Strict 3-weight discipline: Regular (400), Medium (500), SemiBold (600) only.
 */
object AetherWeights {
    val Regular = FontWeight.Normal
    val Medium = FontWeight.Medium
    val SemiBold = FontWeight.SemiBold
}

val AetherMonoFont = FontFamily.Monospace

enum class ThemeMode(val label: String) {
    SYSTEM("跟随系统"),
    DARK("深空暗色"),
    LIGHT("瓷白浅色"),
}

@Composable
fun AetherDeskTheme(
    themeMode: ThemeMode = ThemeMode.DARK,
    content: @Composable () -> Unit,
) {
    val dark = when (themeMode) {
        ThemeMode.SYSTEM -> isSystemInDarkTheme()
        ThemeMode.DARK -> true
        ThemeMode.LIGHT -> false
    }
    val colors = if (dark) SpatialDarkColors else PorcelainLightColors
    val m3Scheme = if (dark) {
        darkColorScheme(
            primary = colors.accent,
            secondary = colors.accentSecondary,
            background = colors.bgCanvas,
            surface = colors.bgCard,
            onPrimary = Color(0xFF06111F),
            onBackground = colors.textPrimary,
            onSurface = colors.textPrimary,
            error = colors.danger,
        )
    } else {
        lightColorScheme(
            primary = colors.accent,
            secondary = colors.accentSecondary,
            background = colors.bgCanvas,
            surface = colors.bgCard,
            onPrimary = Color.White,
            onBackground = colors.textPrimary,
            onSurface = colors.textPrimary,
            error = colors.danger,
        )
    }

    CompositionLocalProvider(LocalAetherColors provides colors) {
        MaterialTheme(
            colorScheme = m3Scheme,
            content = content,
        )
    }
}
