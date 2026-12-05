package com.bitcut.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** BitCut palette: pure OLED black, one electric "volt" accent, translucent white glass. */
object BC {
    val Black = Color(0xFF000000)
    val Volt = Color(0xFFC6FF3D)
    val Ink = Color(0xFFF2F2F2)
    val Dim = Color(0x99FFFFFF)
    val Faint = Color(0x14FFFFFF)
    val Line = Color(0x1FFFFFFF)
    val Danger = Color(0xFFFF4D5E)
}

@Composable
fun BitCutTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = darkColorScheme(
            primary = BC.Volt,
            onPrimary = BC.Black,
            background = BC.Black,
            surface = BC.Black,
            onSurface = BC.Ink,
            onBackground = BC.Ink,
        ),
        content = content,
    )
}

/** Frosted-glass panel: faint vertical gradient fill + bright-to-dim hairline border. */
fun Modifier.glass(radius: Dp = 20.dp, tint: Color = Color.White): Modifier {
    val shape = RoundedCornerShape(radius)
    return this
        .clip(shape)
        .background(Brush.verticalGradient(listOf(tint.copy(alpha = 0.11f), tint.copy(alpha = 0.03f))))
        .border(1.dp, Brush.verticalGradient(listOf(tint.copy(alpha = 0.28f), tint.copy(alpha = 0.06f))), shape)
}
