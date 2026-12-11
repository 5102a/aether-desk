package com.aetherdesk.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aetherdesk.data.MainTab
import com.aetherdesk.data.ToastMessage
import com.aetherdesk.data.ToastTone
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherSpacing
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon

/**
 * Spatial Bento Glass card with 1dp top optical refraction highlight & hairline border.
 */
@Composable
fun GlassBentoCard(
    modifier: Modifier = Modifier,
    padding: Dp = AetherSpacing.CardPadSm,
    elevated: Boolean = false,
    onClick: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val c = LocalAetherColors.current
    val shape = RoundedCornerShape(16.dp)
    val bg = if (elevated) c.bgCardElevated else c.bgCard
    val clickMod = if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier

    Surface(
        modifier = modifier
            .clip(shape)
            .border(
                width = 1.dp,
                brush = Brush.verticalGradient(
                    colors = listOf(c.borderHighlight, c.borderHairline),
                ),
                shape = shape,
            )
            .then(clickMod),
        color = bg,
        shape = shape,
    ) {
        Column(modifier = Modifier.padding(padding), content = content)
    }
}

/**
 * XS status badge pill (height 24dp, font 11sp, icon 12dp, pill radius).
 */
@Composable
fun StatusPill(
    text: String,
    tint: Color,
    bg: Color,
    icon: PhIcon? = null,
    mono: Boolean = false,
) {
    Row(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (icon != null) {
            PhosphorIcon(icon = icon, tint = tint, size = 12.dp)
        }
        Text(
            text = text,
            color = tint,
            fontSize = 11.sp,
            fontWeight = AetherWeights.Medium,
            fontFamily = if (mono) AetherMonoFont else null,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/**
 * Primary mobile CTA button strictly enforcing 48dp touch height & SemiBold 14sp.
 */
@Composable
fun PrimaryGlassButton(
    text: String,
    icon: PhIcon? = null,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    val textColor = if (c.isDark) Color(0xFF06111F) else Color.White
    Button(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.heightIn(min = AetherSpacing.TouchTargetMin),
        shape = RoundedCornerShape(12.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = c.accent,
            contentColor = textColor,
            disabledContainerColor = c.accent.copy(alpha = 0.35f),
            disabledContentColor = textColor.copy(alpha = 0.6f),
        ),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
    ) {
        if (icon != null) {
            PhosphorIcon(icon = icon, tint = textColor, size = 17.dp)
            Spacer(Modifier.width(AetherSpacing.InlineIconText))
        }
        Text(
            text = text,
            fontSize = 14.sp,
            fontWeight = AetherWeights.SemiBold,
            maxLines = 1,
        )
    }
}

/**
 * Secondary outlined button with 48dp mobile touch height & Medium 13sp.
 */
@Composable
fun SecondaryGlassButton(
    text: String,
    icon: PhIcon? = null,
    tint: Color? = null,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    val fg = tint ?: c.textPrimary
    OutlinedButton(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.heightIn(min = AetherSpacing.TouchTargetMin),
        shape = RoundedCornerShape(12.dp),
        border = BorderStroke(1.dp, c.borderHairline),
        colors = ButtonDefaults.outlinedButtonColors(
            containerColor = c.bgCardElevated.copy(alpha = 0.7f),
            contentColor = fg,
        ),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
    ) {
        if (icon != null) {
            PhosphorIcon(icon = icon, tint = fg, size = 16.dp)
            Spacer(Modifier.width(AetherSpacing.InlineIconText))
        }
        Text(
            text = text,
            fontSize = 13.sp,
            fontWeight = AetherWeights.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/**
 * Floating glass pill bottom navigation bar (Spatial Bento Glass mobile Dock).
 */
@Composable
fun FloatingGlassBottomDock(
    activeTab: MainTab,
    onSelect: (MainTab) -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = LocalAetherColors.current
    val shape = RoundedCornerShape(999.dp)
    Surface(
        modifier = modifier
            .clip(shape)
            .border(
                width = 1.dp,
                brush = Brush.verticalGradient(listOf(c.borderHighlight, c.borderHairline)),
                shape = shape,
            ),
        color = c.bgDock,
        shape = shape,
        shadowElevation = 12.dp,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            MainTab.entries.forEach { tab ->
                val selected = tab == activeTab
                val icon = when (tab) {
                    MainTab.DEVICES -> PhIcon.GRID
                    MainTab.WORKSPACE -> PhIcon.TERMINAL
                    MainTab.SETTINGS -> PhIcon.SETTINGS
                }
                val bg = if (selected) c.accentSoft else Color.Transparent
                val fg = if (selected) c.accent else c.textSecondary
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(bg)
                        .clickable { onSelect(tab) }
                        .heightIn(min = 44.dp)
                        .padding(horizontal = 16.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    PhosphorIcon(icon = icon, tint = fg, size = 19.dp)
                    Text(
                        text = tab.label,
                        color = fg,
                        fontSize = 13.sp,
                        fontWeight = if (selected) AetherWeights.SemiBold else AetherWeights.Medium,
                    )
                }
            }
        }
    }
}

/**
 * Non-layout-shifting floating Toast stack rendered as a top overlay.
 */
@Composable
fun FloatingToastHost(
    toasts: List<ToastMessage>,
    modifier: Modifier = Modifier,
) {
    val c = LocalAetherColors.current
    Column(
        modifier = modifier.fillMaxWidth().padding(horizontal = 20.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        toasts.forEach { toast ->
            val (icon, tint) = when (toast.tone) {
                ToastTone.SUCCESS -> PhIcon.CHECK_CIRCLE to c.success
                ToastTone.WARNING -> PhIcon.WARNING_CIRCLE to c.warning
                ToastTone.ERROR -> PhIcon.WARNING_CIRCLE to c.danger
                ToastTone.INFO -> PhIcon.INFO to c.accent
            }
            AnimatedVisibility(
                visible = true,
                enter = fadeIn() + slideInVertically { -it / 2 },
                exit = fadeOut() + slideOutVertically { -it / 2 },
            ) {
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = c.bgDock,
                    border = BorderStroke(1.dp, c.borderHighlight),
                    shadowElevation = 10.dp,
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        PhosphorIcon(icon = icon, tint = tint, size = 16.dp)
                        Text(
                            text = toast.text,
                            color = c.textPrimary,
                            fontSize = 13.sp,
                            fontWeight = AetherWeights.Medium,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
fun CircleIconAction(
    icon: PhIcon,
    tint: Color? = null,
    bg: Color? = null,
    size: Dp = 44.dp,
    iconSize: Dp = 18.dp,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    Box(
        modifier = Modifier
            .size(size)
            .clip(CircleShape)
            .background(bg ?: c.bgCardElevated)
            .border(1.dp, c.borderHairline, CircleShape)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        PhosphorIcon(icon = icon, tint = tint ?: c.textPrimary, size = iconSize)
    }
}
