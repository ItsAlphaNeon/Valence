package app.valence.ui.screens

import android.app.Activity
import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Undo
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Delete
import androidx.compose.material.icons.rounded.FastForward
import androidx.compose.material.icons.rounded.FastRewind
import androidx.compose.material.icons.rounded.Lyrics
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Timer
import androidx.compose.material.icons.rounded.TimerOff
import androidx.compose.material.icons.rounded.UnfoldMore
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import app.valence.core.EditLine
import app.valence.core.LyricsDoc
import app.valence.core.LyricsDoc.Companion.lrcTime
import app.valence.ui.LocalUi
import app.valence.ui.LyricsSession
import app.valence.ui.components.DialogButtons
import app.valence.ui.components.DialogTitle
import app.valence.ui.components.EmptyState
import app.valence.ui.components.HDivider
import app.valence.ui.components.IconAction
import app.valence.ui.components.MDialog
import app.valence.ui.components.OutlinedAction
import app.valence.ui.components.Screen
import app.valence.ui.components.formatDuration
import app.valence.ui.theme.LocalPalette
import kotlinx.coroutines.isActive

private val LATE = Color(0xFFE57373)

/**
 * The lyrics editor, laid out like Musicolet's: Simple is the whole text, Synced a card per line with
 * its stopwatch, words and play button, over a player of its own. "Set time" times the marked line
 * and moves to the next, so a song can be timed with one thumb while it plays.
 */
@Composable
fun LyricsEditorScreen() {
    val ui = LocalUi.current
    val s = ui.lyricsEditing ?: return
    val pal = LocalPalette.current
    var asking by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf<EditLine?>(null) }
    var moving by remember { mutableStateOf(false) }
    val leave = { if (!s.saving) { if (s.dirty) asking = true else ui.closeLyricsEditor() } }
    BackHandler { leave() }

    val view = LocalView.current
    LaunchedEffect(s.playing) { view.keepScreenOn = s.playing }
    val activity = LocalContext.current as? Activity
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { if (activity?.isChangingConfigurations != true) s.pause() }
    val position = rememberPosition(s)

    Screen {
        Column(Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding().imePadding()) {
            Row(Modifier.fillMaxWidth().height(60.dp).padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                IconAction(Icons.Rounded.Close, "Close", leave, tint = pal.text)
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    if (s.doc != null && s.refused == null) PageSwitch(s.simple) { s.showSimple(it) }
                }
                if (s.saving) Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(24.dp), color = pal.accent, strokeWidth = 2.5.dp) }
                else IconAction(Icons.Rounded.Check, "Save lyrics", { s.save(ui) }, tint = pal.accent, size = 28.dp, enabled = s.dirty)
            }
            Text(
                "${s.track.title} · ${s.track.artist}", Modifier.fillMaxWidth().padding(horizontal = 20.dp).padding(bottom = 8.dp),
                style = TextStyle(fontSize = 14.sp), color = pal.text2, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            val doc = s.doc
            when {
                s.refused != null -> EmptyState(Icons.Rounded.Lyrics, "These lyrics can't be edited", s.refused)
                doc == null -> Box(Modifier.fillMaxWidth().padding(top = 48.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(color = pal.accent) }
                s.simple -> SimplePage(s, Modifier.weight(1f))
                else -> {
                    if (doc.lines.isEmpty()) Box(Modifier.weight(1f)) {
                        EmptyState(Icons.Rounded.Lyrics, "No lines yet", "Type or paste the words on the Simple page, then time them here.") {
                            OutlinedAction("Type or paste lyrics", { s.showSimple(true) })
                        }
                    }
                    else Lines(s, doc, position, Modifier.weight(1f)) { editing = it }
                    if (doc.untimed > 0) Text(
                        if (doc.untimed == 1) "1 line has no time yet. It won't show while the song plays." else "${doc.untimed} lines have no time yet. They won't show while the song plays.",
                        Modifier.padding(horizontal = 20.dp, vertical = 6.dp), style = TextStyle(fontSize = 13.sp), color = pal.text2,
                    )
                    Transport(s, position) { moving = true }
                }
            }
        }
    }

    editing?.let { l -> LineDialog(s, l, { editing = it }) { editing = null } }
    if (moving) MoveDialog(s) { moving = false }
    if (asking) MDialog({ asking = false }) {
        Column {
            DialogTitle("Save changes?")
            DialogButtons("Cancel" to { asking = false }, "No" to { asking = false; ui.closeLyricsEditor() }, "Yes" to { asking = false; s.save(ui) })
        }
    }
    s.saveError?.let { why ->
        MDialog({ s.saveError = null }) {
            Column {
                DialogTitle("The lyrics weren't saved")
                Text(why, Modifier.padding(horizontal = 22.dp), style = TextStyle(fontSize = 15.sp), color = pal.text2)
                DialogButtons("OK" to { s.saveError = null })
            }
        }
    }
}

/** Where the editor's player is, every frame while it plays. */
@Composable
private fun rememberPosition(s: LyricsSession): State<Long> = produceState(s.positionMs, s) {
    while (isActive) withFrameNanos { value = s.positionMs }
}

@Composable
private fun PageSwitch(simple: Boolean, onSelect: (Boolean) -> Unit) {
    val pal = LocalPalette.current
    val shape = RoundedCornerShape(50)
    Row(Modifier.clip(shape).border(1.dp, pal.outline, shape)) {
        for ((label, value) in listOf("Simple" to true, "Synced" to false)) {
            val on = simple == value
            Box(
                Modifier.width(100.dp).height(40.dp).background(if (on) pal.accent else Color.Transparent)
                    .selectable(selected = on, role = Role.Tab, onClick = { onSelect(value) }),
                contentAlignment = Alignment.Center,
            ) { Text(label, style = TextStyle(fontSize = 15.sp, fontWeight = FontWeight.SemiBold), color = if (on) pal.onAccent else pal.text2) }
        }
    }
}

@Composable
private fun SimplePage(s: LyricsSession, modifier: Modifier) {
    val pal = LocalPalette.current
    Box(modifier.fillMaxWidth().padding(horizontal = 12.dp).padding(bottom = 12.dp).border(1.dp, pal.outline, RoundedCornerShape(8.dp)).verticalScroll(rememberScrollState())) {
        BasicTextField(
            s.text, { s.text = it }, Modifier.fillMaxWidth().heightIn(min = 320.dp).padding(16.dp),
            textStyle = TextStyle(fontSize = 16.sp, lineHeight = 26.sp, color = pal.text), cursorBrush = SolidColor(pal.accent),
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
            decorationBox = { inner ->
                if (s.text.text.isEmpty()) Text(
                    "Type or paste the lyrics here, one line each.\n\nThen tap Synced to time them to the song.",
                    style = TextStyle(fontSize = 16.sp, lineHeight = 26.sp), color = pal.text3,
                )
                inner()
            },
        )
    }
}

@Composable
private fun Lines(s: LyricsSession, doc: LyricsDoc, position: State<Long>, modifier: Modifier, onEdit: (EditLine) -> Unit) {
    val state = rememberLazyListState()
    val active by remember(doc) { derivedStateOf { doc.lineAt(position.value + 20) } }
    // Keep the line to time next in view, with the ones just timed above it.
    val at = doc.lines.indexOfFirst { it.id == s.selected }
    val dragged by state.interactionSource.collectIsDraggedAsState()
    val touched = remember { longArrayOf(0) }
    LaunchedEffect(dragged) { touched[0] = SystemClock.uptimeMillis() }
    LaunchedEffect(at) {
        touched[0] = SystemClock.uptimeMillis()
        if (at >= 0) state.animateScrollToItem((at - 2).coerceAtLeast(0))
    }
    // Otherwise follow the song, once nothing has been touched for a bit (as on the desktop).
    LaunchedEffect(active) {
        if (active >= 0 && s.playing && !dragged && SystemClock.uptimeMillis() - touched[0] > 5000) state.animateScrollToItem((active - 2).coerceAtLeast(0))
    }
    LazyColumn(modifier.fillMaxWidth(), state, PaddingValues(start = 12.dp, end = 12.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        itemsIndexed(doc.lines, key = { _, l -> l.id }) { i, l ->
            if (l.isGap) BlankLine(s, l, selected = l.id == s.selected) { s.select(l.id); onEdit(l) }
            else LineCard(s, l, selected = l.id == s.selected, active = i == active, late = l.id in doc.outOfOrder) { s.select(l.id); onEdit(l) }
        }
    }
}

/** Space between verses: a slim row that can still be given a time, or words. */
@Composable
private fun BlankLine(s: LyricsSession, l: EditLine, selected: Boolean, onEdit: () -> Unit) {
    val pal = LocalPalette.current
    val haptics = LocalHapticFeedback.current
    val shape = RoundedCornerShape(8.dp)
    Row(
        Modifier.fillMaxWidth().height(40.dp).clip(shape).then(if (selected) Modifier.border(2.dp, pal.accent, shape) else Modifier),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.width(84.dp).fillMaxHeight().clickable(onClickLabel = "Set to the current time") {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                s.stamp(l.id)
            },
            contentAlignment = Alignment.Center,
        ) { Icon(Icons.Rounded.Timer, "Set to the current time", Modifier.size(20.dp), tint = if (selected) pal.accent else pal.text3) }
        Box(Modifier.weight(1f).fillMaxHeight().clickable(onClickLabel = "Edit the line", onClick = onEdit), contentAlignment = Alignment.CenterStart) {
            Text("Blank line", style = TextStyle(fontSize = 13.sp), color = pal.text3)
        }
    }
}

@Composable
private fun LineCard(s: LyricsSession, l: EditLine, selected: Boolean, active: Boolean, late: Boolean, onEdit: () -> Unit) {
    val pal = LocalPalette.current
    val haptics = LocalHapticFeedback.current
    val shape = RoundedCornerShape(8.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).border(if (selected) 2.dp else 1.dp, if (selected) pal.accent else pal.outline, shape),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            Modifier.width(84.dp).clickable(onClickLabel = "Set to the current time") {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                s.stamp(l.id)
            }.padding(vertical = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Icon(Icons.Rounded.Timer, "Set to the current time", Modifier.size(20.dp), tint = if (selected) pal.accent else pal.text2)
            Text(
                l.timeMs?.let { lrcTime(it) } ?: "–:––.––", style = TextStyle(fontSize = 13.sp, fontFeatureSettings = "tnum"), maxLines = 1,
                color = when { late -> LATE; l.timeMs == null -> pal.text3; else -> pal.text2 },
            )
        }
        Box(Modifier.weight(1f).clickable(onClickLabel = "Edit the line", onClick = onEdit).heightIn(min = 56.dp).padding(vertical = 10.dp), contentAlignment = Alignment.CenterStart) {
            Text(l.text.ifEmpty { "♪" }, style = TextStyle(fontSize = 17.sp, fontWeight = if (active) FontWeight.Bold else FontWeight.Normal), color = if (active) pal.accent else pal.text)
        }
        IconAction(Icons.Rounded.PlayArrow, "Play from this line", { s.playFrom(l) }, tint = pal.text2, enabled = l.timeMs != null)
    }
}

@Composable
private fun Transport(s: LyricsSession, position: State<Long>, onMove: () -> Unit) {
    val pal = LocalPalette.current
    // On its side a phone has little height: everything goes in one row, so the lines keep theirs.
    val short = LocalConfiguration.current.screenHeightDp < 480
    HDivider()
    Column(Modifier.fillMaxWidth().background(pal.bar).padding(horizontal = 12.dp, vertical = 6.dp)) {
        s.playError?.let { Text(it, Modifier.padding(horizontal = 8.dp), style = TextStyle(fontSize = 13.sp), color = LATE) }
        if (short) Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
            Controls(s, onMove)
            SeekBar(s, position, Modifier.weight(1f))
            Text(formatDuration(s.durationMs), Modifier.padding(horizontal = 8.dp), style = TextStyle(fontSize = 13.sp), color = pal.text2)
            SetTime(s, position, Modifier.width(250.dp).height(48.dp))
        }
        else {
            Row(verticalAlignment = Alignment.CenterVertically) {
                SeekBar(s, position, Modifier.weight(1f))
                Text(formatDuration(s.durationMs), Modifier.padding(start = 8.dp, end = 4.dp), style = TextStyle(fontSize = 13.sp), color = pal.text2)
            }
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) { Controls(s, onMove) }
            SetTime(s, position, Modifier.padding(top = 6.dp, bottom = 4.dp).fillMaxWidth().height(56.dp))
        }
    }
}

@Composable
private fun Controls(s: LyricsSession, onMove: () -> Unit) {
    val pal = LocalPalette.current
    IconAction(Icons.AutoMirrored.Rounded.Undo, "Undo", { s.undo() }, tint = pal.text2, enabled = s.canUndo)
    IconAction(Icons.Rounded.FastRewind, "Back 3 seconds", { s.seek(s.positionMs - 3000) }, tint = pal.text)
    Box(
        Modifier.size(52.dp).clip(CircleShape).border(1.dp, pal.outline, CircleShape).clickable(onClick = { s.toggle() }), contentAlignment = Alignment.Center,
    ) { Icon(if (s.playing) Icons.Rounded.Pause else Icons.Rounded.PlayArrow, if (s.playing) "Pause" else "Play", Modifier.size(32.dp), tint = pal.text) }
    IconAction(Icons.Rounded.FastForward, "Forward 3 seconds", { s.seek(s.positionMs + 3000) }, tint = pal.text)
    IconAction(Icons.Rounded.UnfoldMore, "Move all lines", onMove, tint = pal.text2, enabled = s.doc?.isTimed == true)
}

@Composable
private fun SetTime(s: LyricsSession, position: State<Long>, modifier: Modifier) {
    val pal = LocalPalette.current
    val haptics = LocalHapticFeedback.current
    Row(
        modifier.clip(RoundedCornerShape(8.dp)).background(if (s.selected != null) pal.accent else pal.outline)
            .clickable(enabled = s.selected != null, onClickLabel = "Set the marked line to the current time") {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                s.selected?.let { s.stamp(it) }
            },
        horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Rounded.Timer, null, Modifier.size(24.dp), tint = pal.onAccent)
        Spacer(Modifier.width(10.dp))
        Text("Set time", style = TextStyle(fontSize = 17.sp, fontWeight = FontWeight.Bold), color = pal.onAccent, maxLines = 1)
        Spacer(Modifier.width(14.dp))
        Clock(position, pal.onAccent)
    }
}

/** On its own so only it redraws with each frame. */
@Composable
private fun Clock(position: State<Long>, color: Color) =
    Text(lrcTime(position.value), style = TextStyle(fontSize = 17.sp, fontFeatureSettings = "tnum"), color = color)

@Composable
private fun SeekBar(s: LyricsSession, position: State<Long>, modifier: Modifier) {
    val pal = LocalPalette.current
    var seeking by remember { mutableStateOf<Float?>(null) }
    Box(
        modifier
            .height(36.dp)
            .pointerInput(s) { detectTapGestures { o -> s.seek(((o.x / size.width).coerceIn(0f, 1f) * s.durationMs).toLong()) } }
            .pointerInput(s) {
                detectHorizontalDragGestures(
                    onDragStart = { o -> seeking = (o.x / size.width).coerceIn(0f, 1f) },
                    onDragEnd = { seeking?.let { s.seek((it * s.durationMs).toLong()) }; seeking = null },
                    onDragCancel = { seeking = null },
                ) { change, _ ->
                    change.consume()
                    seeking = (change.position.x / size.width).coerceIn(0f, 1f)
                }
            }
            .drawBehind {
                val f = seeking ?: if (s.durationMs > 0) (position.value.toFloat() / s.durationMs).coerceIn(0f, 1f) else 0f
                val h = 3.dp.toPx()
                val r = 8.dp.toPx()
                val w = size.width - 2 * r
                val y = size.height / 2
                drawRoundRect(pal.outline, Offset(r, y - h / 2), Size(w, h), CornerRadius(h / 2))
                drawRoundRect(pal.accent, Offset(r, y - h / 2), Size(w * f, h), CornerRadius(h / 2))
                drawCircle(pal.accent, r, Offset(r + w * f, y))
            },
    )
}

/** One line's words and time, and the ways to add or remove a line. */
@Composable
private fun LineDialog(s: LyricsSession, line: EditLine, onOther: (EditLine) -> Unit, close: () -> Unit) {
    val pal = LocalPalette.current
    var words by remember(line.id) { mutableStateOf(TextFieldValue(line.text, TextRange(line.text.length))) }
    var time by remember(line.id) { mutableStateOf(line.timeMs) }
    val focus = remember(line.id) { FocusRequester() }
    LaunchedEffect(line.id) { if (line.text.isEmpty()) focus.requestFocus() }
    val apply = { s.update(line.id, words.text, time) }
    MDialog(close) {
        Column {
            DialogTitle("Edit line") { IconAction(Icons.Rounded.Delete, "Delete the line", { s.remove(line.id); close() }, tint = pal.text) }
            BasicTextField(
                words, { words = it }, Modifier.fillMaxWidth().padding(horizontal = 22.dp).focusRequester(focus),
                textStyle = TextStyle(fontSize = 18.sp, color = pal.text), cursorBrush = SolidColor(pal.accent),
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences), maxLines = 6,
                decorationBox = { inner ->
                    Column {
                        Box(Modifier.padding(vertical = 8.dp)) {
                            if (words.text.isEmpty()) Text("Words", style = TextStyle(fontSize = 18.sp), color = pal.text3)
                            inner()
                        }
                        Box(Modifier.fillMaxWidth().height(2.dp).background(pal.accent))
                    }
                },
            )
            Row(Modifier.fillMaxWidth().padding(start = 22.dp, end = 10.dp, top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                val t = time
                Text(t?.let { lrcTime(it) } ?: "No time yet", Modifier.weight(1f), style = TextStyle(fontSize = 17.sp, fontFeatureSettings = "tnum"), color = if (t == null) pal.text3 else pal.text, maxLines = 1)
                if (t != null) {
                    Nudge("−0.1 s") { time = (t - 100).coerceAtLeast(0) }
                    Nudge("+0.1 s") { time = t + 100 }
                    IconAction(Icons.Rounded.TimerOff, "Clear the time", { time = null }, tint = pal.text2, size = 22.dp, box = 44.dp)
                }
            }
            Row(
                Modifier.padding(horizontal = 12.dp).height(48.dp).clip(RoundedCornerShape(4.dp)).clickable { apply(); s.addAfter(s.selected)?.let(onOther) }.padding(horizontal = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Rounded.Add, null, Modifier.size(22.dp), tint = pal.text2)
                Text("Add a line below", Modifier.padding(start = 10.dp), style = TextStyle(fontSize = 16.sp), color = pal.text)
            }
            DialogButtons("Cancel" to close, "OK" to { apply(); close() })
        }
    }
}

@Composable
private fun Nudge(label: String, onClick: () -> Unit) {
    val pal = LocalPalette.current
    Box(
        Modifier.padding(horizontal = 4.dp).height(40.dp).clip(RoundedCornerShape(6.dp)).border(1.dp, pal.outline, RoundedCornerShape(6.dp)).clickable(onClick = onClick).padding(horizontal = 10.dp),
        contentAlignment = Alignment.Center,
    ) { Text(label, style = TextStyle(fontSize = 14.sp), color = pal.text, maxLines = 1) }
}

/** Every line earlier or later, for lyrics that are all off by the same bit. Undo takes each tap back. */
@Composable
private fun MoveDialog(s: LyricsSession, close: () -> Unit) {
    val pal = LocalPalette.current
    MDialog(close) {
        Column {
            DialogTitle("Move all lines")
            Text(
                "First line at ${s.doc?.lines?.firstOrNull { it.timeMs != null }?.timeMs?.let { lrcTime(it) } ?: "–"}", Modifier.padding(horizontal = 22.dp),
                style = TextStyle(fontSize = 15.sp, fontFeatureSettings = "tnum"), color = pal.text2,
            )
            Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                for ((label, by) in listOf("−0.5 s" to -500L, "−0.1 s" to -100L, "+0.1 s" to 100L, "+0.5 s" to 500L)) Nudge(label) { s.shiftAll(by) }
            }
            DialogButtons("Done" to close)
        }
    }
}
