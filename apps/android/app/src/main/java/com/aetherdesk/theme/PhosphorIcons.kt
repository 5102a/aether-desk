package com.aetherdesk.theme

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aetherdesk.R

val PhosphorFontFamily = FontFamily(Font(R.font.phosphor))

/**
 * Official Phosphor Icons Regular v2.1.1 codepoints shared identically with
 * Desktop (`apps/aether-desk/src/icons.rs`) and iOS (`PhosphorIcons.swift`).
 */
enum class PhIcon(val glyph: String) {
    GRID("\uE464"),
    RADIO("\uE0F2"),
    TERMINAL("\uEAE8"),
    SETTINGS("\uE272"),
    MONITOR("\uE32E"),
    DESKTOP("\uE560"),
    LAPTOP("\uE586"),
    SHIELD("\uE40C"),
    SLIDERS("\uE434"),
    VOLUME("\uE44A"),
    VOLUME_OFF("\uE45A"),
    EYE_OFF("\uE224"),
    NETWORK("\uEB5A"),
    ARROWS_LR("\uE0A0"),
    FOLDER("\uE25A"),
    PLUS("\uE3D4"),
    PLUS_CIRCLE("\uE3D6"),
    SUN("\uE472"),
    MOON("\uE330"),
    MAXIMIZE("\uE0A2"),
    CLOSE("\uE4F6"),
    SPARKLES("\uE6A2"),
    SEARCH("\uE30C"),
    REFRESH("\uE094"),
    COPY("\uE1CA"),
    POWER("\uE3DA"),
    ARROW_LEFT("\uE058"),
    TRASH("\uE4A6"),
    PENCIL("\uE3B4"),
    PLAY("\uE3D0"),
    STOP("\uE46C"),
    WIFI("\uE4EA"),
    CLOCK_HISTORY("\uE1A0"),
    DOTS_THREE("\uE1FE"),
    CHECK_CIRCLE("\uE184"),
    WARNING_CIRCLE("\uE4E2"),
    INFO("\uE2CE"),
    CARET_RIGHT("\uE13A"),
    LINK("\uE2E2"),
    GLOBE("\uE288"),
    LOCK("\uE308"),
    PLUG("\uE946"),
    LIST_BULLETS("\uE2F2"),
    POP_OUT("\uE5DE"),
    ARROW_RIGHT("\uE06C"),
    FILE("\uE230"),
    UPLOAD("\uE4C0"),
    DOWNLOAD("\uE20C"),
    HOUSE("\uE2C2"),
    FOLDER_PLUS("\uE258"),
    QR_CODE("\uE3E6"),
    SCAN("\uEBB6"),
    SHARE("\uE408"),
    CLIPBOARD("\uE198"),
    CAMERA("\uE10E"),
    IMAGE("\uE2CA"),
    FLASHLIGHT("\uE246"),
    MOBILE("\uE1E0"),
}

@Composable
fun PhosphorIcon(
    icon: PhIcon,
    tint: Color,
    size: Dp = 18.dp,
    modifier: Modifier = Modifier,
) {
    Text(
        text = icon.glyph,
        fontFamily = PhosphorFontFamily,
        fontSize = size.value.sp,
        lineHeight = size.value.sp,
        color = tint,
        modifier = modifier,
    )
}
