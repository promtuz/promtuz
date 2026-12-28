package com.promtuz.chat.ui.components

import android.content.Context
import androidx.compose.ui.unit.dp
import com.promtuz.chat.domain.model.MessageContent
import com.promtuz.chat.domain.model.SystemEventKind
import com.promtuz.chat.domain.model.UiMessage
import com.promtuz.chat.ui.text.timeOfDay

/** Stable across every outgoing status, including pending and failed. */
internal val BubbleStatusSize = 16.dp
internal val BubbleStatusGap = 3.dp

object BubbleTextLayouts {
    fun contentOf(msg: UiMessage): String =
        if (msg.deleted) "This message was deleted"
        else when (val c = msg.content) {
            is MessageContent.Text -> c.text
            is MessageContent.Image -> c.caption
            is MessageContent.Attachment -> c.caption
            is MessageContent.Album -> c.caption
            is MessageContent.System -> systemLine(c)
            // A call row draws its own line with an icon, never as bubble text.
            is MessageContent.Call, is MessageContent.Voice, is MessageContent.Sticker -> ""
        }

    fun systemLine(c: MessageContent.System): String {
        // Mid-sentence, we are "you".
        val target = if (c.target == "You") "you" else c.target
        return when (c.event) {
            SystemEventKind.Added -> "${c.actor} added $target"
            SystemEventKind.Removed -> "${c.actor} removed $target"
            SystemEventKind.Left -> "${c.target} left"
            SystemEventKind.Picture -> if (c.target == "removed") "${c.actor} removed the group photo" else "${c.actor} changed the group photo"
            SystemEventKind.Declined -> "${c.actor} declined your message request"
            SystemEventKind.Titled -> "${c.actor} named the group \"${c.target}\""
            SystemEventKind.Role -> when (c.detail) {
                "2" -> "${c.actor} made $target an owner"
                "1" -> "${c.actor} made $target an admin"
                else -> "${c.actor} dismissed $target as admin"
            }
            SystemEventKind.Rules -> "${c.actor} let " + when (c.target to (c.detail == "1")) {
                "send" to true -> "everyone send messages"
                "send" to false -> "only admins send messages"
                "edit" to true -> "everyone edit group info"
                "edit" to false -> "only admins edit group info"
                "add" to true -> "everyone add members"
                "add" to false -> "only admins add members"
                "appoint" to true -> "admins make admins"
                else -> "only owners make admins"
            }
        }
    }

    fun metaLabelOf(context: Context, msg: UiMessage): String = buildString {
        if (msg.edited && !msg.deleted) append("edited ")
        append(timeOfDay(context, msg.timestampMs))
    }
}
