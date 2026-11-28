package com.promtuz.chat.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.chat.ui.theme.Radii

/** A warm card for a state that stops the feature working, with the one action that fixes it. */
@Composable
internal fun WarningBanner(
    icon: Int, title: String, body: String, action: String, onAction: () -> Unit, modifier: Modifier = Modifier,
) {
    val c = Promtuz.colors
    Row(
        modifier.fillMaxWidth().clip(RoundedCornerShape(Radii.card)).background(c.warnBg).padding(16.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        DrawableIcon(icon, size = 22.dp, tint = c.warn)
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, style = TextStyle(fontSize = 16.sp, lineHeight = 22.sp, fontWeight = FontWeight.Medium), color = c.text)
            Text(body, style = RowSubtitleStyle, color = c.muted)
            Text(
                action,
                Modifier.padding(top = 6.dp).clip(RoundedCornerShape(8.dp)).clickable(role = Role.Button, onClick = onAction)
                    .padding(vertical = 4.dp),
                style = TextStyle(fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.Medium),
                color = c.warn,
            )
        }
    }
}
