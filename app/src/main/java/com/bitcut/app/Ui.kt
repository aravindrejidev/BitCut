package com.bitcut.app

import android.graphics.Bitmap
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RangeSlider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle

private val Mono = FontFamily.Monospace

@Composable
private fun rememberTime(ms: Long): String = remember(ms) { Native.formatTime(ms) }

/** Press-scale + haptic tick. Must be the outermost modifier so the whole control scales. */
@Composable
private fun Modifier.tactile(enabled: Boolean = true, onClick: () -> Unit): Modifier {
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val s by animateFloatAsState(if (pressed) 0.95f else 1f, label = "press")
    val haptic = LocalHapticFeedback.current
    return this.scale(s).clickable(interactionSource = src, indication = null, enabled = enabled) {
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        onClick()
    }
}

@Composable
private fun Pill(
    text: String,
    modifier: Modifier = Modifier,
    solid: Boolean = false,
    selected: Boolean = false,
    enabled: Boolean = true,
    small: Boolean = false,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(14.dp)
    val fg = when {
        solid -> BC.Black
        selected -> BC.Volt
        else -> BC.Ink
    }
    val look = if (solid) Modifier.clip(shape).background(BC.Volt) else Modifier.glass(14.dp, if (selected) BC.Volt else Color.White)
    Box(
        modifier.tactile(enabled, onClick).alpha(if (enabled) 1f else 0.35f).then(look)
            .padding(horizontal = if (small) 12.dp else 16.dp, vertical = if (small) 9.dp else 13.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = fg, fontWeight = FontWeight.Bold, fontSize = 13.sp, letterSpacing = 1.sp, maxLines = 1)
    }
}

@Composable
private fun Label(text: String) =
    Text(text, color = BC.Dim, fontSize = 11.sp, fontWeight = FontWeight.Bold, letterSpacing = 2.sp)

@Composable
fun BitCutApp(vm: CutViewModel, onPickVideo: () -> Unit, onPickFolder: () -> Unit) {
    val ui by vm.ui.collectAsStateWithLifecycle()
    val view = LocalView.current
    DisposableEffect(ui.busy) {
        view.keepScreenOn = ui.busy
        onDispose { view.keepScreenOn = false }
    }
    Column(
        Modifier.fillMaxSize().background(BC.Black).statusBarsPadding().navigationBarsPadding()
            .verticalScroll(rememberScrollState()).padding(horizontal = 18.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Header()
        ui.error?.let { ErrorBanner(it, vm::dismissError) }
        val src = ui.source
        if (src == null) {
            OpenCard(ui.loading, onPickVideo)
        } else {
            SourceCard(src, !ui.busy, onPickVideo)
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Thumb("START", if (ui.snapMs >= 0) ui.snapMs else ui.startMs, ui.startThumb, Modifier.weight(1f))
                Thumb("END", ui.endMs, ui.endThumb, Modifier.weight(1f))
            }
            TimePanel(ui, src, vm)
            SnapPanel(ui, vm)
            FolderRow(ui.folder, onPickFolder)
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Pill("+ QUEUE", Modifier.weight(1f), enabled = !ui.busy) { vm.addToQueue() }
                Pill("CUT NOW", Modifier.weight(1.4f), solid = true, enabled = !ui.busy) { vm.cutNow() }
            }
            if (ui.busy) ProgressPanel(ui, vm)
            if (ui.queue.isNotEmpty()) QueuePanel(ui, vm)
            if (ui.results.isNotEmpty()) ResultsPanel(ui.results)
            Spacer(Modifier.height(24.dp))
        }
    }
}

@Composable
private fun Header() {
    Row(verticalAlignment = Alignment.Bottom) {
        Text("BIT", color = BC.Ink, fontSize = 30.sp, fontWeight = FontWeight.Black, letterSpacing = 4.sp)
        Text("CUT", color = BC.Volt, fontSize = 30.sp, fontWeight = FontWeight.Black, letterSpacing = 4.sp)
        Spacer(Modifier.weight(1f))
        Text("LOSSLESS", color = BC.Dim, fontSize = 11.sp, letterSpacing = 3.sp, modifier = Modifier.padding(bottom = 6.dp))
    }
}

@Composable
private fun ErrorBanner(msg: String, onDismiss: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().glass(16.dp, BC.Danger).padding(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(msg, color = BC.Ink, fontSize = 13.sp, modifier = Modifier.weight(1f))
        Text("✕", color = BC.Dim, fontSize = 16.sp, modifier = Modifier.tactile { onDismiss() }.padding(8.dp))
    }
}

@Composable
private fun OpenCard(loading: Boolean, onPick: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().tactile(!loading, onPick).glass(26.dp).padding(vertical = 56.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(if (loading) "…" else "+", color = BC.Volt, fontSize = 56.sp, fontWeight = FontWeight.Light)
        Text(if (loading) "READING FILE" else "OPEN VIDEO", color = BC.Ink, fontSize = 15.sp, fontWeight = FontWeight.Bold, letterSpacing = 3.sp)
        Text("MKV · MP4 · MOV · WebM — no re-encoding", color = BC.Dim, fontSize = 12.sp)
    }
}

@Composable
private fun SourceCard(s: Source, enabled: Boolean, onChange: () -> Unit) {
    Column(Modifier.fillMaxWidth().glass(24.dp).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.Top) {
            Column(Modifier.weight(1f).padding(end = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(s.name, color = BC.Ink, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(
                    "${s.container.uppercase()} · ${fmtSize(s.sizeBytes)} · ${rememberTime(s.durationMs)}",
                    color = BC.Dim, fontSize = 12.sp, fontFamily = Mono,
                )
            }
            Pill("CHANGE", enabled = enabled, small = true, onClick = onChange)
        }
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            s.tracks.forEach { t ->
                val c = when (t.kind) {
                    "video" -> BC.Volt
                    "audio" -> BC.Ink
                    else -> BC.Dim
                }
                Text(t.label, color = c, fontSize = 11.sp, maxLines = 1, modifier = Modifier.glass(10.dp).padding(horizontal = 10.dp, vertical = 6.dp))
            }
        }
    }
}

@Composable
private fun Thumb(label: String, ms: Long, bmp: Bitmap?, modifier: Modifier) {
    Box(modifier.aspectRatio(16f / 9f).glass(16.dp)) {
        if (bmp != null) {
            Image(bmp.asImageBitmap(), contentDescription = null, modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        }
        Row(
            Modifier.align(Alignment.BottomStart).padding(6.dp).clip(RoundedCornerShape(8.dp))
                .background(Color(0xB3000000)).padding(horizontal = 7.dp, vertical = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(label, color = BC.Volt, fontSize = 9.sp, fontWeight = FontWeight.Bold, letterSpacing = 1.5.sp)
            Spacer(Modifier.width(6.dp))
            Text(rememberTime(ms), color = BC.Ink, fontSize = 10.sp, fontFamily = Mono, maxLines = 1)
        }
    }
}

@Composable
private fun Readout(label: String, ms: Long, active: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().tactile(onClick = onClick).glass(16.dp, if (active) BC.Volt else Color.White)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(label, color = if (active) BC.Volt else BC.Dim, fontSize = 11.sp, fontWeight = FontWeight.Bold, letterSpacing = 2.sp)
            if (active) Text("tap to type", color = BC.Dim, fontSize = 10.sp)
        }
        Text(rememberTime(ms), color = BC.Ink, fontFamily = Mono, fontSize = 26.sp, fontWeight = FontWeight.Bold, maxLines = 1)
    }
}

@Composable
private fun TimePanel(ui: UiState, src: Source, vm: CutViewModel) {
    var editing by remember { mutableStateOf(false) }
    val startActive = ui.active == Handle.Start
    Column(Modifier.fillMaxWidth().glass(24.dp).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Readout("START", ui.startMs, startActive) { if (startActive) editing = true else vm.select(Handle.Start) }
        Readout("END", ui.endMs, !startActive) { if (!startActive) editing = true else vm.select(Handle.End) }
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(horizontal = 4.dp)) {
            Label("DURATION")
            Spacer(Modifier.weight(1f))
            Text(rememberTime(ui.endMs - ui.startMs), color = BC.Volt, fontFamily = Mono, fontSize = 20.sp, fontWeight = FontWeight.Bold)
        }
        RangeSlider(
            value = ui.startMs.toFloat()..ui.endMs.toFloat(),
            onValueChange = { vm.setRange(it.start.toLong(), it.endInclusive.toLong()) },
            valueRange = 0f..src.durationMs.coerceAtLeast(1).toFloat(),
            colors = SliderDefaults.colors(thumbColor = BC.Volt, activeTrackColor = BC.Volt, inactiveTrackColor = BC.Line),
        )
        Label(if (startActive) "NUDGE START" else "NUDGE END")
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Pill("◀ KEY", small = true) { vm.jumpKey(false) }
            Pill("−10s", small = true) { vm.nudge(-10_000) }
            Pill("−1s", small = true) { vm.nudge(-1_000) }
            Pill("−1f", small = true) { vm.nudgeFrames(-1) }
            Pill("+1f", small = true) { vm.nudgeFrames(1) }
            Pill("+1s", small = true) { vm.nudge(1_000) }
            Pill("+10s", small = true) { vm.nudge(10_000) }
            Pill("KEY ▶", small = true) { vm.jumpKey(true) }
        }
    }
    if (editing) {
        EditDialog(if (startActive) "START" else "END", if (startActive) ui.startMs else ui.endMs, { editing = false }, vm::applyTyped)
    }
}

@Composable
private fun EditDialog(label: String, initial: Long, onDismiss: () -> Unit, onApply: (String) -> Boolean) {
    var text by remember { mutableStateOf(Native.formatTime(initial)) }
    var bad by remember { mutableStateOf(false) }
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Color(0xFF0B0B0B),
        title = { Text("Set $label time", color = BC.Ink) },
        text = {
            OutlinedTextField(
                value = text,
                onValueChange = { text = it; bad = false },
                singleLine = true,
                isError = bad,
                textStyle = TextStyle(fontFamily = Mono, fontSize = 22.sp, color = BC.Ink),
                supportingText = { Text(if (bad) "Not a valid time" else "e.g. 1:02:03.5 or 90", color = if (bad) BC.Danger else BC.Dim) },
            )
        },
        confirmButton = { TextButton(onClick = { if (onApply(text)) onDismiss() else bad = true }) { Text("SET", color = BC.Volt, fontWeight = FontWeight.Bold) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("CANCEL", color = BC.Dim) } },
    )
}

@Composable
private fun SnapPanel(ui: UiState, vm: CutViewModel) {
    Column(Modifier.fillMaxWidth().glass(24.dp).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Label("KEYFRAME SNAP")
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf("BEFORE", "NEAREST", "AFTER").forEachIndexed { i, n ->
                Pill(n, Modifier.weight(1f), selected = ui.snap == i, small = true) { vm.setSnap(i) }
            }
        }
        Text(
            when (ui.snap) {
                0 -> "Starts at the keyframe just before your start, so nothing you chose is lost."
                1 -> "Starts at whichever keyframe is closest to your start."
                else -> "Starts at the first keyframe after your start, with no extra lead-in."
            },
            color = BC.Dim, fontSize = 12.sp,
        )
        if (ui.snapMs >= 0) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Label("CLIP STARTS AT")
                Spacer(Modifier.weight(1f))
                Text(rememberTime(ui.snapMs), color = BC.Volt, fontFamily = Mono, fontSize = 15.sp, fontWeight = FontWeight.Bold)
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Keep subtitles", color = BC.Ink, fontSize = 14.sp, modifier = Modifier.weight(1f))
            Switch(
                checked = ui.subs,
                onCheckedChange = vm::setSubs,
                colors = SwitchDefaults.colors(
                    checkedThumbColor = BC.Black, checkedTrackColor = BC.Volt,
                    uncheckedThumbColor = BC.Dim, uncheckedTrackColor = BC.Faint,
                ),
            )
        }
    }
}

@Composable
private fun FolderRow(folder: String?, onPick: () -> Unit) {
    Row(Modifier.fillMaxWidth().glass(20.dp).padding(start = 16.dp, top = 10.dp, bottom = 10.dp, end = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(end = 10.dp)) {
            Label("SAVE TO")
            Text(folder ?: "No folder chosen", color = if (folder == null) BC.Danger else BC.Ink, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Pill(if (folder == null) "CHOOSE" else "CHANGE", small = true, onClick = onPick)
    }
}

@Composable
private fun ProgressPanel(ui: UiState, vm: CutViewModel) {
    Column(Modifier.fillMaxWidth().glass(24.dp, BC.Volt).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(ui.status, color = BC.Ink, fontWeight = FontWeight.Bold, fontSize = 14.sp, modifier = Modifier.weight(1f))
            Text("${(ui.progress * 100).toInt()}%", color = BC.Volt, fontFamily = Mono, fontWeight = FontWeight.Bold, fontSize = 18.sp)
        }
        LinearProgressIndicator(
            progress = { ui.progress.coerceIn(0f, 1f) },
            modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)),
            color = BC.Volt,
            trackColor = BC.Line,
        )
        Pill("CANCEL", Modifier.fillMaxWidth(), small = true) { vm.cancel() }
    }
}

@Composable
private fun QueuePanel(ui: UiState, vm: CutViewModel) {
    Column(Modifier.fillMaxWidth().glass(24.dp).padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Label("QUEUE · ${ui.queue.size}")
        ui.queue.forEachIndexed { i, c ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("%02d".format(i + 1), color = BC.Volt, fontFamily = Mono, fontWeight = FontWeight.Bold, fontSize = 14.sp)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text("${rememberTime(c.startMs)} → ${rememberTime(c.endMs)}", color = BC.Ink, fontFamily = Mono, fontSize = 12.sp, maxLines = 1)
                    Text("length ${rememberTime(c.endMs - c.startMs)}", color = BC.Dim, fontSize = 11.sp, fontFamily = Mono)
                }
                Text("✕", color = BC.Dim, fontSize = 16.sp, modifier = Modifier.tactile(!ui.busy) { vm.removeClip(c.id) }.padding(10.dp))
            }
        }
        Pill("CUT ALL (${ui.queue.size})", Modifier.fillMaxWidth(), solid = true, enabled = !ui.busy) { vm.cutQueue() }
    }
}

@Composable
private fun ResultsPanel(results: List<Outcome>) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Label("RESULT")
        results.forEach { r ->
            Row(Modifier.fillMaxWidth().glass(16.dp, if (r.ok) Color.White else BC.Danger).padding(12.dp), verticalAlignment = Alignment.Top) {
                Text(if (r.ok) "✓" else "✕", color = if (r.ok) BC.Volt else BC.Danger, fontSize = 16.sp, fontWeight = FontWeight.Bold)
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(r.title, color = BC.Ink, fontSize = 13.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Text(r.detail, color = BC.Dim, fontSize = 11.sp, fontFamily = Mono)
                }
            }
        }
    }
}
