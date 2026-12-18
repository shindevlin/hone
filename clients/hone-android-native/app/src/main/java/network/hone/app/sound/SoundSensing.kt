package network.hone.app.sound

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioManager
import android.os.Build
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.BatteryManager
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import network.hone.app.sightings.Cells
import network.hone.app.sightings.SightingsEngine
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import kotlin.math.log10
import kotlin.math.max

/** [emb]: Perch embedding of the frame, kept only while an encounter is open (replay check). */
data class Detection(val name: String, val conf: Float, val atMs: Long, val emb: FloatArray? = null)

data class SoundLive(
    val enabled: Boolean = false,
    val listening: Boolean = false,
    val status: String = "",
    val framesHeard: Int = 0,
    val framesHuman: Int = 0,
    val lastLeq: Double? = null,
    val lastTop: List<Detection> = emptyList(),
    val windowSpecies: List<Detection> = emptyList(),
    val recent: List<Detection> = emptyList(),
    /** Encounter only (focus listening): every species call at 30%+, with its embedding. Never logged or sent. */
    val focus: List<Detection> = emptyList(),
    val reportsStored: Int = 0,
    /** ok | silenced | other_app | low_battery */
    val mic: String = "ok",
    val silencedFrames: Int = 0,
    val otherAppPauses: Int = 0,
    val batteryPct: Int? = null,
)

/**
 * Sound sensing (sightings spec §2d/§2e/§2f): bird check + ambient noise, on the phone.
 *
 * Privacy rules this file enforces:
 *  - Audio lives only in RAM, one 5 s frame at a time, and is zeroed after use. Never written.
 *  - Smart listening (SmartListen.kt) may record a 3 s probe first; it is checked for bird-band sounds
 *    in RAM, zeroed at once, and only a yes/no comes out (no levels, no species).
 *  - Perch classifies the frame first. If any human class (speech, singing, crowd…) is present,
 *    the whole frame is dropped: no levels, no species, only a counter goes up.
 *  - What leaves this object is a per-window report: species names with confidence, noise
 *    levels in dBFS, listening seconds and the dropped-frame count. Nothing else.
 *
 * Off by default. Enabled only after the user accepts the notice (see [notice]).
 */
object SoundSensing {
    private const val TAG = "HoneSound"
    private const val PREFS = "hone_sound"
    const val NOTICE_VERSION = 1
    const val CODE_URL = "https://github.com/shindevlin/hone/tree/main/clients/hone-android-native/app/src/main/java/network/hone/app/sound"
    /** The notice the owner accepts (strings_mic.xml, in every app language). */
    fun notice(ctx: Context): String = ctx.getString(network.hone.app.R.string.sound_notice, CODE_URL)

    internal const val SPECIES_MIN = 0.50f      // softmax prob to count a species (raised from 0.30, Josh)
    internal const val HUMAN_MAX = 0.05f        // any human class above this drops the frame
    private const val FRAMES_PER_BURST = 2     // 10 s of listening …
    private const val BURST_EVERY_MS = 60_000L // … every minute on battery; continuous on power
    private const val WINDOW_MS = 900_000L     // UTC quarter-hours, same as sightings

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var job: Job? = null
    private var perch: Perch? = null

    private val _live = MutableStateFlow(SoundLive())
    val live: StateFlow<SoundLive> = _live.asStateFlow()

    /** Focus listening (Ornigo encounter): every frame, no pause between bursts, until this time. */
    @Volatile var focusUntilMs: Long = 0L
    /** Focus mode bought with energy (an hour); kept apart so closing an encounter doesn't end it. */
    @Volatile var paidFocusUntilMs: Long = 0L
    private fun focused() = System.currentTimeMillis().let { it < focusUntilMs || it < paidFocusUntilMs }

    // Reports waiting for NodeService to commit (hash on chain, report kept on the device).
    private val pending = ArrayDeque<JSONObject>()

    fun isEnabled(ctx: Context) = prefs(ctx).getBoolean("enabled", false) &&
        prefs(ctx).getInt("notice_version", 0) >= NOTICE_VERSION

    fun hasMic(ctx: Context) =
        ctx.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    /** Called after the user ticked the notice box. Stores the acknowledgment on the device. */
    fun acceptNoticeAndEnable(ctx: Context) {
        val now = System.currentTimeMillis()
        prefs(ctx).edit()
            .putInt("notice_version", NOTICE_VERSION)
            .putLong("notice_accepted_ms", now)
            .putBoolean("enabled", true)
            .putLong("changed_ms", now)
            .commit()
        start(ctx)
        MicSync.tellPartner(ctx, true, now)
    }

    /** The mic switch went off: the microphone is released now, not at the end of the clip. */
    fun disable(ctx: Context) {
        val now = System.currentTimeMillis()
        prefs(ctx).edit().putBoolean("enabled", false).putLong("changed_ms", now).commit()
        stop()
        MicSync.tellPartner(ctx, false, now)
    }

    /** When the switch last changed in either app (Birderlands keeps the same clock): newer wins. */
    fun changedMs(ctx: Context): Long = prefs(ctx).getLong("changed_ms", 0)

    /**
     * Birderlands' mic switch changed ([changedMs] = when). Applied only when newer than ours, and never
     * echoed back. Turning on counts Birderlands' own sound notice as the notice (same text, same owner).
     */
    fun fromPartner(ctx: Context, on: Boolean, changedMs: Long): Boolean {
        if (!MicSync.applies(changedMs, changedMs(ctx), System.currentTimeMillis())) return false
        val e = prefs(ctx).edit().putBoolean("enabled", on).putLong("changed_ms", changedMs)
        if (on && prefs(ctx).getInt("notice_version", 0) < NOTICE_VERSION)
            e.putInt("notice_version", NOTICE_VERSION).putLong("notice_accepted_ms", changedMs).putString("notice_via", "birderlands")
        e.commit()
        if (on) { start(ctx); runCatching { network.hone.app.service.NodeService.start(ctx) } }
        else stop()
        return true
    }

    private fun mayRecord(ctx: Context) = job?.isActive == true &&
        MicSync.mayOpenMic(isEnabled(ctx), hasMic(ctx), network.hone.app.service.AppOff.visible, background(ctx))

    /** "Listen in the background": the owner's opt-in, off by default. */
    fun background(ctx: Context) = prefs(ctx).getBoolean("background", false)

    /** Saves the opt-in; the node service re-enters the foreground with (or without) the microphone type. */
    fun setBackground(ctx: Context, on: Boolean) {
        prefs(ctx).edit().putBoolean("background", on).commit()
        if (!on && !network.hone.app.service.AppOff.visible) appHidden(ctx)
        runCatching { network.hone.app.service.NodeService.start(ctx) }
    }

    /** HONE left the screen (back, home, recents swipe, screen off): without the opt-in, end the clip now. */
    fun appHidden(ctx: Context) {
        if (background(ctx)) return
        current?.let { runCatching { it.stop() } }
        if (_live.value.enabled) _live.value = _live.value.copy(listening = false, status = "paused: HONE is not on screen")
    }

    /** HONE is on screen again: the loop resumes within a second. */
    fun appShown() {}

    fun start(ctx: Context) {
        val app = ctx.applicationContext
        appCtx = app
        if (!isEnabled(app)) { _live.value = SoundLive(enabled = false); return }
        if (job?.isActive == true) return
        _live.value = _live.value.copy(enabled = true, status = "starting…")
        job = scope.launch { runCatching { loop(app) }.onFailure {
            Log.e(TAG, "sound loop failed", it)
            _live.value = _live.value.copy(listening = false, status = "error: ${it.message}")
        } }
    }

    fun stop() {
        job?.cancel(); job = null
        focusUntilMs = 0L; paidFocusUntilMs = 0L
        // A read in progress returns at once; the loop's finally then releases the AudioRecord.
        current?.let { runCatching { it.stop() } }
        _live.value = _live.value.copy(enabled = false, listening = false, status = "off")
    }

    // ── reference-call playback: the mic must not hear the phone's own speaker ──
    @Volatile private var playbackPaused = false
    @Volatile private var quietUntilMs = 0L
    @Volatile private var pauseEpoch = 0L

    /** The bird detail player is about to play audio: stop listening until resumed. */
    fun pauseForPlayback() {
        playbackPaused = true; pauseEpoch++
        if (_live.value.enabled) _live.value = _live.value.copy(listening = false, status = "paused: playing a reference call")
    }

    /** Playback stopped: resume after a short tail so the speaker's last sound is not heard. */
    fun resumeAfterPlayback() {
        if (!playbackPaused) return
        playbackPaused = false; quietUntilMs = System.currentTimeMillis() + 1_500; pauseEpoch++
    }

    private fun playbackHold() = playbackPaused || System.currentTimeMillis() < quietUntilMs

    /** NodeService takes finished window reports to commit. */
    @Synchronized fun drainReports(): List<JSONObject> = pending.toList().also { pending.clear() }

    // ── loop ────────────────────────────────────────────────────────────────────

    private class Window(val index: Long) {
        val species = HashMap<String, Pair<Float, Int>>()   // name -> (max conf, frames)
        var frames = 0
        var framesHuman = 0
        val blockDb = ArrayList<Double>()                   // 100 ms block levels, non-human frames
        var peak = -200.0
        /** Distinct vocal events: successive frames of one call count once; a gap starts a new one. */
        val events = HashMap<String, Int>()
        val lastSeq = HashMap<String, Long>()
        var silenced = 0
        var probes = 0
    }

    /** Frame sequence: +1 per analysed frame, +2 across any gap (burst end, pause), so a call
     *  that continues into the next contiguous frame is one event and anything after a gap is new. */
    @Volatile private var frameSeq = 0L

    private suspend fun loop(ctx: Context) {
        if (!hasMic(ctx)) { _live.value = _live.value.copy(status = "microphone permission needed"); return }
        val p = perch ?: runCatching { Perch(ctx) }.getOrElse {
            _live.value = _live.value.copy(status = "model missing: ${it.message}"); return
        }.also { perch = it }

        var win = Window(System.currentTimeMillis() / WINDOW_MS)
        val frame = FloatArray(Perch.FRAME)
        val probe = FloatArray(SmartListen.PROBE_S * Perch.SAMPLE_RATE)
        var quiet = 0                 // rounds since a new species (SmartListen back-off)
        var lastFullMs = 0L
        var probeMisses = 0           // probe said bird-like, Perch heard nothing (in a row)
        var lastMissMs = 0L
        var fromProbe = false
        network.hone.app.birds.Energy.restore(ctx)
        while (currentCoroutineContext().isActive) {
            // The mic is open only while HONE is on screen; otherwise wait, holding nothing.
            if (!mayRecord(ctx)) {
                _live.value = _live.value.copy(listening = false, status = "paused: HONE is not on screen")
                while (currentCoroutineContext().isActive && !mayRecord(ctx)) delay(1000)
                continue
            }
            val plugged = onPower(ctx)
            val burst = if (plugged || focused()) 6 else FRAMES_PER_BURST
            val started = System.currentTimeMillis()
            var pauseMs = 0L
            val pct = batteryPct(ctx)
            MicAlerts.battery(ctx, pct, plugged)
            if (pct != null && pct < LOW_BATTERY_PCT && !plugged) {
                _live.value = _live.value.copy(listening = false, mic = "low_battery", batteryPct = pct,
                    status = "paused: battery low ($pct%)")
                delay(60_000); continue
            }
            // Smart listening: in a vehicle nothing is worth hearing (on battery or on power).
            if (!focused() && SmartListen.inVehicle(System.currentTimeMillis())) {
                _live.value = _live.value.copy(listening = false, status = "paused: moving fast (vehicle)")
                delay(60_000); continue
            }
            // On battery while backed off: a 3 s probe decides whether a full burst is worth it.
            fromProbe = false
            if (!plugged && !focused() && !SmartListen.fullNeeded(quiet, started - lastFullMs) && !playbackHold() &&
                !otherAppRecording(ctx)) {
                val nowP = System.currentTimeMillis()
                if (nowP / WINDOW_MS != win.index) { closeWindow(ctx, win); win = Window(nowP / WINDOW_MS) }
                _live.value = _live.value.copy(listening = true, status = "checking for birds", batteryPct = pct)
                currentCoroutineContext().ensureActive()
                val got = record(probe)
                val birdy = got == REC_OK && !isSilent(probe) && BirdBand.active(probe) &&
                    SmartListen.probeTrusted(probeMisses, started - lastMissMs)
                currentCoroutineContext().ensureActive()
                if (probeMisses >= SmartListen.PROBE_MISSES_MAX && started - lastMissMs > SmartListen.PROBE_DISTRUST_MS) probeMisses = 0
                probe.fill(0f)
                win.probes++
                if (!birdy) {
                    quiet = SmartListen.afterQuietProbe(quiet)
                    val wait = SmartListen.intervalMs(quiet)
                    _live.value = _live.value.copy(listening = false, status = "quiet: next check in ${wait / 60_000} min")
                    while (!focused() && System.currentTimeMillis() - started < wait) delay(1000)
                    continue
                }
                fromProbe = true
            }
            val before = win.species.keys.toSet()
            val burstWin = win.index
            var heardAny = false
            for (i in 0 until burst) {
                val now = System.currentTimeMillis()
                if (now / WINDOW_MS != win.index) { closeWindow(ctx, win); win = Window(now / WINDOW_MS) }
                if (playbackHold()) {
                    _live.value = _live.value.copy(listening = false, status = "paused: playing a reference call")
                    while (playbackHold() && currentCoroutineContext().isActive) delay(300)
                }
                if (!mayRecord(ctx)) break
                // Another app (a call, a voice note) has the microphone: step aside, count nothing.
                if (otherAppRecording(ctx)) {
                    _live.value = _live.value.copy(listening = false, mic = "other_app",
                        otherAppPauses = _live.value.otherAppPauses + 1, status = "paused: microphone in use by another app")
                    pauseMs = 30_000; break
                }
                _live.value = _live.value.copy(listening = true, status = "listening", batteryPct = pct)
                val epoch = pauseEpoch
                currentCoroutineContext().ensureActive()
                val got = record(frame)
                if (got == REC_FAIL) { currentCoroutineContext().ensureActive(); if (!mayRecord(ctx)) break; _live.value = _live.value.copy(status = "mic busy or blocked"); pauseMs = 30_000; break }
                // Playback started (or just ended) while this frame was recording: drop it.
                if (epoch != pauseEpoch || playbackHold()) { frame.fill(0f); continue }
                if (got == REC_SILENCED || isSilent(frame)) {
                    // Android hands a silenced app zeros (another app took priority, or HONE just left the
                    // screen): wait it out. Silent frames are never listening time. HONE never asks to be
                    // reopened to keep listening: the mic is for while it is on screen.
                    _live.value = _live.value.copy(listening = false, mic = "silenced",
                        silencedFrames = _live.value.silencedFrames + 1,
                        status = "paused: microphone silenced")
                    win.silenced++
                    frame.fill(0f); pauseMs = 5_000; break
                }
                if (_live.value.mic != "ok") { _live.value = _live.value.copy(mic = "ok"); MicAlerts.clearSilenced(ctx) }
                if (processFrame(p, frame, win).isNotEmpty()) heardAny = true
                frame.fill(0f)
            }
            frameSeq += 2
            lastFullMs = started
            val heardNew = win.species.keys.any { it !in before } || (heardAny && win.index != burstWin)
            quiet = SmartListen.afterFull(quiet, heardNew, heardAny)
            if (heardAny) probeMisses = 0 else if (fromProbe) { probeMisses++; lastMissMs = started }
            if (pauseMs > 0) { delay(pauseMs); continue }
            // Between bursts on battery, by the back-off; an encounter opening ends the wait within a second.
            val wait = if (focused()) 0L else SmartListen.intervalMs(quiet)
            _live.value = _live.value.copy(listening = false,
                status = if (wait > BURST_EVERY_MS) "quiet: next check in ${wait / 60_000} min" else "waiting")
            if (!plugged) while (!focused() && System.currentTimeMillis() - started < wait) delay(1000)
        }
    }

    private fun processFrame(p: Perch, frame: FloatArray, win: Window): List<Detection> {
        val probs = p.classify(frame)
        win.frames++
        val seq = ++frameSeq
        val human = p.humanIdx.maxOfOrNull { probs[it] } ?: 0f
        if (human > HUMAN_MAX) {
            win.framesHuman++
            runCatching { network.hone.app.raw.RawRecorder.onSpeechDropped(System.currentTimeMillis()) }   // marker only; no audio kept
            _live.value = _live.value.copy(
                framesHeard = _live.value.framesHeard + 1,
                framesHuman = _live.value.framesHuman + 1,
            )
            return emptyList()
        }
        // Noise levels, 100 ms blocks, dBFS (uncalibrated; per-device offset comes later).
        val block = Perch.SAMPLE_RATE / 10
        var sumE = 0.0
        for (b in 0 until Perch.FRAME / block) {
            var e = 0.0
            for (k in b * block until (b + 1) * block) { val v = frame[k].toDouble(); e += v * v }
            val db = 10 * log10(e / block + 1e-12)
            win.blockDb.add(db); sumE += e
        }
        var pk = 0f
        for (v in frame) pk = max(pk, kotlin.math.abs(v))
        win.peak = max(win.peak, 20 * log10(pk.toDouble() + 1e-9))
        val leq = 10 * log10(sumE / Perch.FRAME + 1e-12)

        val now = System.currentTimeMillis()
        val ctx = appCtx
        val top = probs.indices.filter {
            p.isSpecies[it] && probs[it] >= SPECIES_MIN &&
                (ctx == null || network.hone.app.birds.Range.allowed(ctx, p.names[it], probs[it]))
        }
            .sortedByDescending { probs[it] }.take(5)
            .map { Detection(p.names[it], probs[it], now) }
        for (d in top) {
            val prev = win.species[d.name]
            win.species[d.name] = Pair(max(prev?.first ?: 0f, d.conf), (prev?.second ?: 0) + 1)
            val ls = win.lastSeq[d.name]
            if (ls == null || seq - ls > 1) win.events[d.name] = (win.events[d.name] ?: 0) + 1
            win.lastSeq[d.name] = seq
        }
        // Speaker signature of this frame (shadow mode, hard-birds §1.2): goes with the detections, no audio kept.
        if (top.isNotEmpty()) logDetections(top, p.lastEmbedding, Playback.score(frame))
        // Voiceprints, shadow mode: after the human-speech check, nothing shown or sent.
        if (ctx != null) for (d in top) VoiceprintShadow.observe(ctx, d.name, p.lastEmbedding, d.atMs, d.conf)
        val s = _live.value
        _live.value = s.copy(
            framesHeard = s.framesHeard + 1,
            lastLeq = leq,
            lastTop = top,
            windowSpecies = win.species.map { (k, v) -> Detection(k, v.first, now) }.sortedByDescending { it.conf },
            recent = (top + s.recent).take(20),
            focus = if (!focused()) emptyList() else (probs.indices
                .filter { p.isSpecies[it] && probs[it] >= network.hone.app.birds.Catches.CALL_FLOOR }
                .sortedByDescending { probs[it] }.take(3)
                .map { Detection(p.names[it], probs[it], now, p.lastEmbedding.copyOf()) } + s.focus).take(60),
        )
        return top
    }

    private fun closeWindow(ctx: Context, w: Window) {
        if (w.frames == 0 && w.silenced == 0) return
        val sorted = w.blockDb.sorted()
        fun pct(q: Double) = if (sorted.isEmpty()) null else sorted[((1 - q) * (sorted.size - 1)).toInt()]
        val leq = if (w.blockDb.isEmpty()) null
            else 10 * log10(w.blockDb.sumOf { Math.pow(10.0, it / 10) } / w.blockDb.size)
        val fix = network.hone.app.home.HomeState.fixOrHome(ctx)
        val cell = fix?.let { Cells.cell(it.latitude, it.longitude, 9) }
        val r = JSONObject().apply {
            put("v", 1)
            put("window", w.index)
            put("cell", cell ?: JSONObject.NULL)
            put("model", Perch.MODEL_ID)
            put("model_sha256", Perch.MODEL_SHA256)
            put("listen_seconds", w.frames * 5)
            put("frames", w.frames)
            put("frames_discarded_human", w.framesHuman)
            put("silenced_frames", w.silenced)
            put("probes", w.probes)
            put("tz_min", java.util.TimeZone.getDefault().getOffset(w.index * WINDOW_MS) / 60_000)
            put("species", JSONArray().apply {
                w.species.entries.sortedByDescending { it.value.first }.forEach { (k, v) ->
                    put(JSONObject().put("name", k).put("conf_q8", (v.first * 255).toInt()).put("frames", v.second)
                        .put("events", w.events[k] ?: 1))
                }
            })
            put("noise", JSONObject().apply {
                put("unit", "dBFS")
                leq?.let { put("leq", round1(it)) }
                pct(0.10)?.let { put("l10", round1(it)) }
                pct(0.50)?.let { put("l50", round1(it)) }
                pct(0.90)?.let { put("l90", round1(it)) }
                if (w.peak > -199) put("peak", round1(w.peak))
            })
        }
        runCatching {
            val dir = File(ctx.filesDir, "hone-node/sound").apply { mkdirs() }
            File(dir, "reports.jsonl").appendText(r.toString() + "\n")
        }
        if (w.frames > 0) synchronized(this) { pending.addLast(r); while (pending.size > 96) pending.removeFirst() }
        _live.value = _live.value.copy(reportsStored = _live.value.reportsStored + 1)
        Log.i(TAG, "window ${w.index}: ${w.frames} frames, ${w.framesHuman} dropped, ${w.species.size} species")
    }

    @Volatile private var appCtx: Context? = null

    /** Private detection history for the Birds tab: time, species, confidence, fix. Device only. */
    private fun logDetections(top: List<Detection>, emb: FloatArray, playback: Float) {
        val ctx = appCtx ?: return
        val fix = network.hone.app.home.HomeState.fixOrHome(ctx)
        runCatching {
            // Perch's embedding of this frame, kept on the phone for training a local layer once the
            // user confirms or rejects the detection. Not audio: it can't be played back.
            val ed = File(ctx.filesDir, "hone-node/sound/emb").apply { mkdirs() }
            val bb = java.nio.ByteBuffer.allocate(4 * emb.size).order(java.nio.ByteOrder.LITTLE_ENDIAN)
            bb.asFloatBuffer().put(emb)
            File(ed, "${top[0].atMs}.f32").writeBytes(bb.array())
            val f = File(ctx.filesDir, "hone-node/sound/detections.jsonl").apply { parentFile?.mkdirs() }
            val sb = StringBuilder()
            for (d in top) {
                val j = JSONObject().put("t", d.atMs).put("name", d.name).put("conf", round1(d.conf * 100.0))
                if (network.hone.app.birds.Range.isRare(ctx, d.name)) j.put("rare", true)
                j.put("pb", Math.round(playback * 100) / 100.0)
                if (fix != null) j.put("lat", fix.latitude).put("lon", fix.longitude).put("acc", fix.accuracy.toDouble())
                sb.append(j.toString()).append('\n')
            }
            f.appendText(sb.toString())
            network.hone.app.telemetry.Telemetry.birdDetection()
            for (d in top) runCatching { network.hone.app.raw.RawRecorder.onBird(d.name, d.conf, "perch-v2", d.atMs) }
            for (d in top) network.hone.app.engage.Engagement.onDetection(ctx, d.name, d.atMs, d.conf)
        }
    }

    internal const val LOW_BATTERY_PCT = 15
    private const val REC_OK = 0
    private const val REC_FAIL = 1
    private const val REC_SILENCED = 2

    /** Digital silence: what a silenced client gets. Real rooms are far above 1e-6 RMS. */
    internal fun isSilent(frame: FloatArray): Boolean {
        var e = 0.0
        for (v in frame) e += v.toDouble() * v
        return Math.sqrt(e / frame.size) < 1e-6
    }

    /**
     * True while a phone or VoIP call (WhatsApp, Meet...) holds the audio mode. Android does not show
     * an ordinary app other apps' recordings (getActiveRecordingConfigurations lists only our own),
     * so a call is the one case we can see up front; a recorder that takes priority shows up as
     * isClientSilenced on our own capture instead.
     */
    private fun otherAppRecording(ctx: Context): Boolean {
        val am = ctx.getSystemService(AudioManager::class.java) ?: return false
        return when (am.mode) {
            AudioManager.MODE_IN_CALL, AudioManager.MODE_IN_COMMUNICATION -> true
            else -> Build.VERSION.SDK_INT >= 30 && am.mode == AudioManager.MODE_CALL_SCREENING
        }
    }

    private fun batteryPct(ctx: Context): Int? {
        val i: Intent = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return null
        val l = i.getIntExtra(BatteryManager.EXTRA_LEVEL, -1); val s = i.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
        return if (l < 0 || s <= 0) null else l * 100 / s
    }

    /** The AudioRecord open right now, so [stop] can end its read at once. */
    @Volatile private var current: AudioRecord? = null

    /** Records one frame into [out]: REC_OK, REC_FAIL (mic could not be opened) or REC_SILENCED. */
    private fun record(out: FloatArray): Int {
        val rate = Perch.SAMPLE_RATE
        val minBuf = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_FLOAT)
        if (minBuf <= 0) return REC_FAIL
        val rec = runCatching {
            @Suppress("MissingPermission")
            AudioRecord(
                MediaRecorder.AudioSource.UNPROCESSED, rate, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_FLOAT, max(minBuf, rate * 4),
            ).takeIf { it.state == AudioRecord.STATE_INITIALIZED } ?: AudioRecord(
                MediaRecorder.AudioSource.MIC, rate, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_FLOAT, max(minBuf, rate * 4),
            )
        }.getOrNull() ?: return REC_FAIL
        try {
            if (rec.state != AudioRecord.STATE_INITIALIZED) return REC_FAIL
            // Switched off, or HONE left the screen, while this frame was being set up.
            if (!network.hone.app.service.AppOff.visible || job?.isActive != true) return REC_FAIL
            current = rec
            rec.startRecording()
            var off = 0
            while (off < out.size) {
                val n = rec.read(out, off, out.size - off, AudioRecord.READ_BLOCKING)
                if (n <= 0) return REC_FAIL
                off += n
            }
            val silenced = Build.VERSION.SDK_INT >= 29 &&
                runCatching { rec.activeRecordingConfiguration?.isClientSilenced == true }.getOrDefault(false)
            return if (silenced) REC_SILENCED else REC_OK
        } finally {
            current = null
            runCatching { rec.stop() }; rec.release()
        }
    }

    private fun onPower(ctx: Context): Boolean {
        val i: Intent? = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        return (i?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
    }

    private fun round1(d: Double) = Math.round(d * 10) / 10.0

    private fun prefs(ctx: Context) = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    fun reportHash(r: JSONObject): String =
        MessageDigest.getInstance("SHA-256").digest(r.toString().toByteArray())
            .joinToString("") { "%02x".format(it) }
}
