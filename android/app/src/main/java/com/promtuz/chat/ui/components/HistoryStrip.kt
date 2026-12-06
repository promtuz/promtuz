package com.promtuz.chat.ui.components

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import com.promtuz.chat.ui.theme.Promtuz
import com.promtuz.core.observeQuery
import uniffi.core.HistoryProgress

@Composable
fun rememberHistorySync(): State<HistoryProgress?> {
    val flow = remember { observeQuery(setOf("prefs")) { runCatching { uniffi.core.historySync() }.getOrNull() } }
    return flow.collectAsState(null)
}

/** `total` 0 means the copy hasn't started, so the bar runs indeterminate. */
@Composable
fun HistoryBar(p: HistoryProgress, modifier: Modifier = Modifier) {
    val c = Promtuz.colors
    val m = modifier.fillMaxWidth().height(3.dp).clip(RoundedCornerShape(2.dp))
    if (p.total == 0u) {
        LinearProgressIndicator(m, color = c.accent, trackColor = c.divider, gapSize = 0.dp)
    } else {
        val f by animateFloatAsState(p.done.toFloat() / p.total.toFloat(), label = "history")
        LinearProgressIndicator({ f }, m, color = c.accent, trackColor = c.divider, gapSize = 0.dp, drawStopIndicator = {})
    }
}

fun historyPercent(p: HistoryProgress) = if (p.total == 0u) null else (p.done * 100u / p.total).toInt()

@Composable
fun HistoryStrip(p: HistoryProgress?) {
    val c = Promtuz.colors
    // Only while history arrives: waiting on an offline main is nothing the user can act on.
    AnimatedVisibility(p != null && p.total > 0u, enter = expandVertically() + fadeIn(), exit = shrinkVertically() + fadeOut()) {
        // Keeps the last value while the strip collapses.
        val last = remember { arrayOfNulls<HistoryProgress>(1) }
        val shown = p?.takeIf { it.total > 0u } ?: last[0] ?: return@AnimatedVisibility
        last[0] = shown
        Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("Copying history ${historyPercent(shown) ?: 0}%", style = RowSubtitleStyle, color = c.muted)
            HistoryBar(shown)
        }
    }
}
