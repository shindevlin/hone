package network.hone.app.data

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothManager
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.bouncycastle.crypto.params.Ed25519PublicKeyParameters
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.json.JSONObject
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** A HONE device heard over BLE (e.g. the Flipper), from its signed announce. */
data class HoneDevice(
    val deviceId: String,          // first 8 bytes of the pubkey, hex
    val pubkey: String,
    val owner: String,             // as claimed in the announce
    val signatureOk: Boolean,
    val chainOwnerOk: Boolean?,    // null = not checked yet / no node reachable
    val batteryPct: Int,
    val caps: List<String>,
    val extPower: Boolean,
    val paused: Boolean,
    val counter: Long,
    val newestReading: Long,
    val rssi: Int,
    val lastSeenMs: Long,
    val relayed: Int = 0,          // batch commits this phone submitted to the chain
    val queued: Int = 0,           // heard but not yet accepted (no node reachable, etc.)
    val historyMismatch: Boolean = false, // fw >= 2.3.0: chain head not in its history, commits paused
    val syncOn: Boolean = false,          // fw >= 2.3.0: signs seq'd 'HS' commits (sync before submit)
)

/**
 * Listens for HONE announces: BLE manufacturer data, company 0xFFFF, "HA", seq,
 * idx<<4|total, then up to 23 bytes of a signed v2 frame (type 8). Fragments with
 * the same (address, seq) are joined, the ed25519 signature is checked against the
 * pubkey inside the body, and the claimed owner is checked against the chain: the
 * device's sensors must be enrolled to that owner.
 */
object HoneAnnounceScanner {
    private const val TAG = "HoneAnnounce"
    private const val COMPANY = 0xFFFF
    private val CAPS = listOf("subghz", "nfc", "rfid", "ibutton", "ir", "wifi")

    private val _devices = MutableStateFlow<Map<String, HoneDevice>>(emptyMap())
    val devices: StateFlow<Map<String, HoneDevice>> = _devices.asStateFlow()

    /** Announces repeat for 30 s under one seq; a partial older than a minute is from another frame. */
    private val annAsm = FlipperFrames.Assembler(ttlMs = 60_000, doneMs = 25_000)
    private val chainChecked = HashMap<String, Pair<Boolean?, Long>>() // deviceId -> (ok, at)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    @Volatile private var running = false

    fun hasPermission(ctx: Context): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
            ctx.checkSelfPermission(Manifest.permission.BLUETOOTH_SCAN) == PackageManager.PERMISSION_GRANTED
        else
            ctx.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED

    @SuppressLint("MissingPermission")
    @Synchronized
    fun start(ctx: Context) {
        // The queue (and its flush loop) runs even without Bluetooth: commits heard earlier still go out.
        if (appCtx == null) { loadPending(ctx); watchBluetooth(ctx) }
        if (running || !hasPermission(ctx)) return
        if (!network.hone.app.sightings.SensorSwitches.on(ctx, network.hone.app.sightings.SensorSwitches.BLUETOOTH)) return
        val scanner = ctx.getSystemService(BluetoothManager::class.java)?.adapter?.bluetoothLeScanner
        if (scanner == null) { if (!btOffLogged) Log.w(TAG, "no BLE scanner (Bluetooth off?)"); btOffLogged = true; return }
        btOffLogged = false
        // 'HA' = announce, 'HC' = signed batch commit. One exact 2-byte filter each:
        // a 1-byte prefix filter is silently never matched on some phones (moto g).
        fun f(k: Char) = ScanFilter.Builder()
            .setManufacturerData(COMPANY, byteArrayOf('H'.code.toByte(), k.code.toByte()),
                byteArrayOf(0xFF.toByte(), 0xFF.toByte()))
            .build()
        val mode = wantedMode(ctx)
        val settings = ScanSettings.Builder()
            .setScanMode(mode)
            .build()
        runCatching { scanner.startScan(listOf(f('A'), f('C'), f('S')), settings, callback) }
            .onSuccess { running = true; scanMode = mode; Log.i(TAG, "scanning for HONE announces (mode $mode)") }
            .onFailure { Log.e(TAG, "startScan failed", it) }
    }

    @Volatile private var btOffLogged = false

    /** Android stops every scan when Bluetooth goes off and never restarts it: scan again when it comes back. */
    private fun watchBluetooth(ctx: Context) {
        val app = ctx.applicationContext
        val r = object : android.content.BroadcastReceiver() {
            override fun onReceive(c: Context, i: android.content.Intent) {
                when (i.getIntExtra(android.bluetooth.BluetoothAdapter.EXTRA_STATE, -1)) {
                    android.bluetooth.BluetoothAdapter.STATE_OFF -> { running = false; Log.i(TAG, "Bluetooth off: scan stopped") }
                    android.bluetooth.BluetoothAdapter.STATE_ON -> { Log.i(TAG, "Bluetooth on: scanning again"); start(app) }
                }
            }
        }
        runCatching { app.registerReceiver(r, android.content.IntentFilter(android.bluetooth.BluetoothAdapter.ACTION_STATE_CHANGED)) }
    }

    // Battery (22 Nov): the scan ran BALANCED all day. With the screen off and no HONE device heard
    // for 10 min it drops to LOW_POWER (the radio's own duty cycle); back to BALANCED on screen-on
    // or a hit. NodeService calls retune() every loop.
    @Volatile private var scanMode = -1
    @Volatile private var lastHitMs = 0L

    private fun wantedMode(ctx: Context): Int {
        val on = ctx.getSystemService(android.os.PowerManager::class.java)?.isInteractive ?: true
        val recent = System.currentTimeMillis() - lastHitMs < 10 * 60_000L
        return if (on || recent) ScanSettings.SCAN_MODE_BALANCED else ScanSettings.SCAN_MODE_LOW_POWER
    }

    /** The Bluetooth switch went off: stop listening for HONE devices. */
    @SuppressLint("MissingPermission")
    @Synchronized
    fun stop(ctx: Context) {
        if (!running) return
        runCatching { ctx.getSystemService(BluetoothManager::class.java)?.adapter?.bluetoothLeScanner?.stopScan(callback) }
        running = false
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    fun retune(ctx: Context) {
        if (!running || wantedMode(ctx) == scanMode) return
        val scanner = ctx.getSystemService(BluetoothManager::class.java)?.adapter?.bluetoothLeScanner ?: return
        runCatching { scanner.stopScan(callback) }
        running = false
        start(ctx)
    }

    private val callback = object : ScanCallback() {
        override fun onScanResult(callbackType: Int, result: ScanResult) {
            val md = result.scanRecord?.getManufacturerSpecificData(COMPANY) ?: return
            if (md.size < 5 || md[0] != 'H'.code.toByte()) return
            lastHitMs = System.currentTimeMillis()
            if (md[1] == 'C'.code.toByte() || md[1] == 'S'.code.toByte()) { onCommitFragment(result, md); return }
            if (md[1] != 'A'.code.toByte()) return
            val seq = md[2].toInt() and 0xFF
            val idx = (md[3].toInt() and 0xFF) shr 4
            val total = md[3].toInt() and 0x0F
            if (total == 0 || idx >= total) return
            val key = "${result.device.address}/$seq"
            val now = System.currentTimeMillis()
            synchronized(this@HoneAnnounceScanner) {
                if (annAsm.isDone(key, now)) { touch(result); return }
                val frame = annAsm.add(key, idx, total, md.copyOfRange(4, md.size), now) ?: return
                val it = parse(frame, result.rssi) ?: return
                if (!it.signatureOk) {
                    // never publish an unverified announce; a clean copy repeats within seconds
                    annAsm.reject(key)
                    appCtx?.let { c -> FlipperHealth.record(c, it.deviceId, false) }
                    Log.w(TAG, "announce ${it.deviceId}: bad signature, dropped (will retry)")
                    return
                }
                appCtx?.let { c -> FlipperHealth.record(c, it.deviceId, true) }
                addrToId[result.device.address] = it.deviceId
                publish(it, result.device.address)
                network.hone.app.sightings.SightingsEngine.onFlipperFrame(it.deviceId, "announce", result.rssi)
                runCatching { network.hone.app.raw.RawRecorder.onFlipperSigned(it.deviceId, "announce", frame, result.rssi, it.owner.ifEmpty { null }) }
            }
        }
        override fun onScanFailed(errorCode: Int) {
            Log.e(TAG, "scan failed: $errorCode"); running = false
        }
    }

    private val addrToId = HashMap<String, String>()

    // ── Batch commits ('HC'): the Flipper signs the chain's SENSOR_DATA_COMMIT
    // message itself; this phone only carries it to a node, so it can do that from
    // anywhere with a connection. Queue survives restarts (relay_queue.json).
    // All six groups (subghz, wifi, tags, ir, blecrowd, sightings): earlier versions knew only four and
    // silently dropped blecrowd and sightings commits.
    private val GROUPS = FlipperFrames.GROUPS
    private val GROUP_TYPE = FlipperFrames.TYPES
    /** A commit is re-broadcast for 15 min, one slot per announce cycle: its fragments may take minutes. */
    private val commitAsm = FlipperFrames.Assembler(ttlMs = 5 * 60_000, doneMs = 16 * 60_000)
    private val seenBatches = LinkedHashSet<String>()       // batch hashes handled
    private val pending = ArrayList<JSONObject>()            // signed commits awaiting a node
    private val relayedBy = HashMap<String, Int>()
    @Volatile private var appCtx: Context? = null
    @Volatile private var account: String = ""

    private fun onCommitFragment(result: ScanResult, md: ByteArray) {
        val seq = md[2].toInt() and 0xFF
        val idx = (md[3].toInt() and 0xFF) shr 4
        val total = md[3].toInt() and 0x0F
        if (total == 0 || idx >= total) return
        val key = "${md[1].toInt().toChar()}/${result.device.address}/$seq"
        val data = commitAsm.add(key, idx, total, md.copyOfRange(4, md.size), System.currentTimeMillis()) ?: return
        if (md[1] == 'S'.code.toByte()) { onSyncedCommit(result, data, key); return }
        val lc = FlipperFrames.parseLegacy(data) ?: return
        val devId = lc.devId
        // Stamp the frame with this phone's location (private layer; relay unchanged).
        network.hone.app.sightings.SightingsEngine.onFlipperFrame(devId, "commit", result.rssi)
        // Any owner's Flipper: keep its signed commit frame unaltered in this phone's raw record (relay).
        runCatching { network.hone.app.raw.RawRecorder.onFlipperSigned(devId, "commit", data, result.rssi, _devices.value[devId]?.owner?.ifEmpty { null }) }
        val group = data[8].toInt() and 0xFF
        val count = (data[9].toInt() and 0xFF) or ((data[10].toInt() and 0xFF) shl 8)
        val hash = data.copyOfRange(11, 43).hex()
        val sig = data.copyOfRange(43, 107)
        if (group >= GROUPS.size) return
        synchronized(this) { if (hash in seenBatches) return }
        // Any Hone Flipper, anyone's: verified against the device key the chain holds (an announce's own key
        // counts only once the chain confirmed it). Unknown yet (offline, or not registered): park the frame
        // with where and when it was heard, and verify it later.
        val known = knownKey(devId)
        if (known == null) { park(devId, 'C', data, result.rssi, heardStamp("flipper-$devId-${GROUPS[group]}", hash, null, result.rssi)); return }
        verifyAndQueue(devId, group, count, hash, sig, known.first, known.second, key, result.rssi)
    }

    // ── Seq'd commits ('HS', firmware >= 2.3.0, sync before submit): the Flipper signs the chain
    // message with seq and prev_head (the chain head this phone's owner wrote to it); relayed as is.
    private fun onSyncedCommit(result: ScanResult, data: ByteArray, key: String) {
        val c = FlipperSync.parseS(data) ?: return
        network.hone.app.sightings.SightingsEngine.onFlipperFrame(c.devId, "commit", result.rssi)
        runCatching { network.hone.app.raw.RawRecorder.onFlipperSigned(c.devId, "commit", data, result.rssi, _devices.value[c.devId]?.owner?.ifEmpty { null }) }
        synchronized(this) { if ("${c.hash}/${c.seq}" in seenBatches) return }
        val known = knownKey(c.devId)
        if (known == null) { park(c.devId, 'S', data, result.rssi, heardStamp(c.sensorId, c.hash, c.seq.toLong(), result.rssi)); return }
        verifyAndQueueSynced(c, known.first, known.second, key, result.rssi)
    }

    // ── Any nearby device (6 Dec) ──────────────────────────────────────────────────────────────
    private val keys = RelayGuard.KeyCache()
    private val parked = ArrayList<JSONObject>()      // {dev, kind, frame, rssi, stamp, t}: key not known yet
    private const val PARK_PER_DEVICE = 500
    private const val PARK_TOTAL = 5_000

    /** A Flipper was just enrolled or came back after a silence: look its key up again now, not after the back-off. */
    fun fresh(ctx: Context, devId: String) {
        keys.forget(devId)
        BoardRelay.fresh(ctx, "flipper-$devId-")
        scope.launch { releaseParked() }
    }

    /** Relay other people's Hone devices too (Settings, default on). Own devices are always relayed. */
    fun relayNearby(ctx: Context) = ctx.getSharedPreferences("hone_relay", Context.MODE_PRIVATE).getBoolean("nearby", true)
    fun setRelayNearby(ctx: Context, on: Boolean) =
        ctx.getSharedPreferences("hone_relay", Context.MODE_PRIVATE).edit().putBoolean("nearby", on).apply()

    /** The device key and owner without a network call: cache, or an announce the chain already confirmed. */
    private fun knownKey(devId: String): Pair<String, String>? = keys.get(devId)
        ?: _devices.value[devId]?.takeIf { it.signatureOk && it.chainOwnerOk == true && it.owner.isNotEmpty() }?.let { it.pubkey to it.owner }

    private fun park(devId: String, kind: Char, frame: ByteArray, rssi: Int, stamp: JSONObject?) {
        val o = JSONObject().put("dev", devId).put("kind", kind.toString()).put("frame", frame.hex()).put("rssi", rssi)
            .put("t", System.currentTimeMillis()).put("stamp", stamp ?: JSONObject.NULL)
        synchronized(this) {
            if (parked.any { it.optString("frame") == o.optString("frame") }) return
            parked.add(o)
            // Own devices (by their announce) are never dropped here; unknown third-party ones are bounded.
            val mine = { o: JSONObject -> account.isNotEmpty() && _devices.value[o.optString("dev")]?.owner == account }
            val dropped = RelayGuard.capUnprotected(parked, { it.optString("dev") }, mine, PARK_PER_DEVICE, PARK_TOTAL)
            if (dropped > 0) { Log.w(TAG, "unverified frames full: dropped $dropped oldest"); appCtx?.let { RelayStats.add(it, "unverified_dropped", dropped) } }
            saveParked()
        }
        scope.launch { releaseParked() }
    }

    /** Ask the chain (cached, backing off for unknown devices) and verify parked frames whose key is now known. */
    private fun releaseParked() {
        val ids = synchronized(this) { parked.map { it.optString("dev") }.distinct() }
        for (id in ids) {
            val k = keys.get(id) ?: if (keys.due(id)) fetchKey(id) else null
            k ?: continue
            val mine = synchronized(this) { parked.filter { it.optString("dev") == id }.also { parked.removeAll(it.toSet()); saveParked() } }
            for (o in mine) {
                val f = o.optString("frame").unhex()
                val st = o.optJSONObject("stamp")
                val rssi = o.optInt("rssi")
                if (o.optString("kind") == "S") FlipperSync.parseS(f)?.let { verifyAndQueueSynced(it, k.first, k.second, "parked", rssi, st) }
                else FlipperFrames.parseLegacy(f)?.let { lc -> verifyAndQueue(id, f[8].toInt() and 0xFF, lc.count, lc.hash, lc.sig, k.first, k.second, "parked", rssi, st) }
            }
        }
    }

    private fun fetchKey(devId: String): Pair<String, String>? {
        val r = ChainHttp.getWithCode("/api/sensor/flipper-$devId-subghz")
        if (r == null || r.first >= 500 || r.first == 429) { keys.missing(devId, offline = true); return null }
        val j = runCatching { JSONObject(r.second ?: "") }.getOrNull()
        val pk = j?.optString("device_pubkey", "") ?: ""
        val owner = j?.optString("owner", "") ?: ""
        if (r.first != 200 || pk.length != 64 || !pk.startsWith(devId) || owner.isEmpty()) { keys.missing(devId, offline = false); return null }
        keys.found(devId, pk, owner)
        return pk to owner
    }

    private fun parkedFile() = appCtx?.filesDir?.resolve("hone-node/relay_unverified.json")
    private fun saveParked() { runCatching { parkedFile()?.writeText(org.json.JSONArray(parked).toString()) } }
    private fun loadParked() = runCatching {
        val arr = org.json.JSONArray(parkedFile()?.readText() ?: return@runCatching)
        synchronized(this) { for (i in 0 until arr.length()) parked.add(arr.getJSONObject(i)) }
    }
    fun parkedCount(): Int = synchronized(this) { parked.size }

    /** Other people's devices are relayed only while "Relay nearby Hone devices" is on (the rate cap is BoardRelay's). */
    private fun mayRelay(owner: String): Boolean {
        val ctx = appCtx ?: return false
        return owner == account || relayNearby(ctx)
    }

    /** The one submission path (BoardRelay): checked again against the sensor's enrolled key, rate-capped per
     *  board without dropping, queued durably. [stamp] = the stamp made when the frame was heard. */
    private fun submit(s: BoardRelay.Signed, rssi: Int?, stamp: JSONObject?) {
        val ctx = appCtx ?: return
        RelayStats.add(ctx, "heard")
        BoardRelay.offer(ctx, s, "ble", rssi, heardAt(stamp)?.first ?: System.currentTimeMillis(), stamp ?: heardStamp(s.sensorId, s.batchHash, s.seq, rssi))
    }

    private fun verifyAndQueueSynced(c: FlipperSync.SCommit, pubkey: String, owner: String, key: String, rssi: Int? = null,
                                     stamp: JSONObject? = null) {
        val type = FlipperSync.TYPES[c.group]
        if (!FlipperFrames.verifySynced(c, pubkey, owner)) {
            commitAsm.reject(key)
            appCtx?.let { ctx -> FlipperHealth.record(ctx, c.devId, false) }
            Log.w(TAG, "seq'd commit from ${c.devId}: bad signature, dropped (will retry)"); return
        }
        appCtx?.let { ctx -> FlipperHealth.record(ctx, c.devId, true) }
        if (!mayRelay(owner)) return
        synchronized(this) {
            if (!seenBatches.add("${c.hash}/${c.seq}")) return
            while (seenBatches.size > 4096) seenBatches.remove(seenBatches.first())
        }
        submit(BoardRelay.Signed(c.sensorId, owner, c.hash, c.count.toLong(), type, FlipperSync.hex(c.sig), c.seq, c.prevHead), rssi, stamp)
        // the owner's own Flipper waits for its new chain head (sync before submit)
        appCtx?.let { ctx -> FlipperSync.onRelayAccepted(ctx, c.devId, owner) }
        val group = FlipperSync.GROUPS[c.group]
        appCtx?.let { ctx ->
            runCatching { FlipperLog.add(ctx, c.devId, group, c.count, c.hash) }
            runCatching { network.hone.app.sightings.SightingsEngine.onFlipperCommit(group, c.count) }
            network.hone.app.telemetry.FlipperPublisher.record(ctx, c.sensorId, owner, c.hash, c.count, type,
                FlipperSync.hex(c.sig), pubkey, null, heardAt(stamp)?.first, heardAt(stamp)?.second)
        }
        Log.i(TAG, "commit ${c.sensorId} x${c.count} seq ${c.seq} heard, handed to BoardRelay")
        updateCounts(c.devId)
    }

    private fun verify(pubkey: String, msg: String, sig: ByteArray): Boolean = runCatching {
        Ed25519Signer().run {
            init(false, Ed25519PublicKeyParameters(pubkey.unhex(), 0))
            val b = msg.toByteArray()
            update(b, 0, b.size)
            verifySignature(sig)
        }
    }.getOrDefault(false)

    /** (observed_at, cell) from a stamp made earlier; null = no stamp (the frame was verified as it was heard). */
    private fun heardAt(stamp: JSONObject?): Pair<Long, String?>? = stamp?.optString("payload")?.let { p ->
        runCatching { JSONObject(p) }.getOrNull()?.let { j -> j.optLong("observed_at").takeIf { it > 0 }?.let { it to j.optString("cell").ifEmpty { null } } }
    }

    /** This phone's signed stamp (when, through what, where), made when the frame is heard. */
    private fun heardStamp(sensorId: String, hash: String, seq: Long?, rssi: Int?): JSONObject? = appCtx?.let { ctx ->
        HeardAt.stamp(ctx, sensorId, hash, seq, rssi, clockId = sensorId.split("-").getOrNull(1)?.let { "flipper-$it" })
    }

    private fun verifyAndQueue(
        devId: String, group: Int, count: Int, hash: String, sig: ByteArray,
        pubkey: String, owner: String, key: String, rssi: Int? = null, stamp: JSONObject? = null,
    ) {
        val sensorId = "flipper-$devId-${GROUPS[group]}"
        val ok = FlipperFrames.verifyLegacy(FlipperFrames.Legacy(devId, group, count, hash, sig), pubkey, owner)
        if (!ok) {
            commitAsm.reject(key)
            appCtx?.let { c -> FlipperHealth.record(c, devId, false) }
            Log.w(TAG, "commit from $devId: bad signature, dropped (will retry)"); return
        }
        appCtx?.let { c -> FlipperHealth.record(c, devId, true) }
        if (!mayRelay(owner)) return
        synchronized(this) {
            if (!seenBatches.add(hash)) return
            while (seenBatches.size > 4096) seenBatches.remove(seenBatches.first())
        }
        submit(BoardRelay.Signed(sensorId, owner, hash, count.toLong(), GROUP_TYPE[group], sig.hex()), rssi, stamp)
        appCtx?.let { c ->
            runCatching { FlipperLog.add(c, devId, GROUPS[group], count, hash) }
            runCatching { network.hone.app.sightings.SightingsEngine.onFlipperCommit(GROUPS[group], count) }
            network.hone.app.telemetry.FlipperPublisher.record(c, sensorId, owner, hash, count, GROUP_TYPE[group],
                sig.hex(), pubkey, null, heardAt(stamp)?.first, heardAt(stamp)?.second)
        }
        Log.i(TAG, "commit $sensorId x$count heard, handed to BoardRelay")
        updateCounts(devId)
    }

    // ── Held commits: the chain cannot verify them yet because their sensor has no device key
    // enrolled (the node then checks the owner's posting key and refuses). Kept, never dropped, and
    // posted again once GET /api/sensor/:id shows the device key (relay_held.json survives restarts).
    private val held = ArrayList<JSONObject>()
    private val regCache = HashMap<String, Pair<Long, Boolean>>()   // sensor id -> (at, has device key)

    /** Does the chain hold a device key for this sensor? null = no node reachable. Cached 10 min (1 min when not). */
    private fun deviceKeyOnChain(sensorId: String): Boolean? {
        synchronized(regCache) {
            regCache[sensorId]?.let { (t, v) -> if (System.currentTimeMillis() - t < (if (v) 600_000L else 60_000L)) return v }
        }
        val (code, body) = ChainHttp.getWithCode("/api/sensor/$sensorId") ?: return null
        if (code >= 500) return null
        val v = code in 200..299 && runCatching { JSONObject(body ?: "").optString("device_pubkey").length == 64 }.getOrDefault(false)
        synchronized(regCache) { regCache[sensorId] = System.currentTimeMillis() to v }
        return v
    }

    /** A refusal that means "this sensor is not enrolled", not "this commit is bad". */
    private fun isEnrollmentRefusal(body: String): Boolean {
        val b = body.lowercase()
        return "signature verification failed" in b || "neither a posting key nor an enrolled device key" in b ||
            "is enrolled to" in b || "signature required" in b
    }

    private fun groupOf(sensorId: String) = sensorId.substringAfterLast('-')

    private fun hold(b: JSONObject, why: String) {
        val sid = b.optString("sensor_id")
        val devId = sid.split("-").getOrNull(1) ?: ""
        synchronized(this) {
            pending.removeAll { it.optString("batch_hash") == b.optString("batch_hash") && it.optLong("seq", -1) == b.optLong("seq", -1) }
            if (held.none { it.optString("batch_hash") == b.optString("batch_hash") && it.optLong("seq", -1) == b.optLong("seq", -1) }) held.add(b)
            savePending()
        }
        appCtx?.let { c -> FlipperHealth.noteUnregistered(c, devId, groupOf(sid)) }
        Log.w(TAG, "commit $sid held: sensor ${groupOf(sid)} not registered on chain ($why)")
        updateCounts(devId)
    }

    /** Held commits whose sensor now has a device key go back to the queue. */
    private fun releaseHeld() {
        val ids = synchronized(this) { held.map { it.optString("sensor_id") }.distinct() }
        for (sid in ids) {
            if (deviceKeyOnChain(sid) != true) continue
            synchronized(this) {
                val back = held.filter { it.optString("sensor_id") == sid }
                held.removeAll(back.toSet()); pending.addAll(back); savePending()
            }
            appCtx?.let { c -> FlipperHealth.clearUnregistered(c, sid.split("-").getOrNull(1) ?: "", groupOf(sid)) }
            Log.i(TAG, "sensor $sid now registered: held commits queued again")
        }
    }

    /** Submit queued commits. Unregistered sensors: hold. 2xx: logged with the entry hash. Other 4xx: dropped. */
    private fun flush() {
        releaseParked()
        releaseHeld()
        val batch = synchronized(this) { ArrayList(pending) }
        for (b in batch) {
            val sid = b.optString("sensor_id")
            // check registration first: a commit for a sensor without a device key cannot verify on chain
            when (deviceKeyOnChain(sid)) {
                null -> break                      // offline
                false -> { hold(b, "no device key"); continue }
                true -> {}
            }
            val res = ChainHttp.postJson("/api/sensor/commit", b.toString()) ?: break // offline
            if (res.first == 429) break                                              // rate limited: keep, try later
            val devId = sid.split("-").getOrNull(1) ?: ""
            if (res.first in 400..499 && isEnrollmentRefusal(res.second)) {
                synchronized(regCache) { regCache.remove(sid) }
                if (deviceKeyOnChain(sid) != true) { hold(b, "refused ${res.first}"); continue }
                // the device key IS enrolled and still refused: a commit this key did not sign. Dropped below.
                appCtx?.let { c -> FlipperHealth.record(c, devId, false) }
            }
            if (res.first in 200..299) {
                val j = runCatching { JSONObject(res.second) }.getOrNull()
                Log.i(TAG, "commit $sid batch ${b.optString("batch_hash").take(16)} relayed: HTTP ${res.first} " +
                    "entry ${j?.optString("hash") ?: "?"} accepted=${j?.optBoolean("accepted")} body ${res.second.take(400)}")
            }
            if (res.first in 200..299 || res.first in 400..499) {
                synchronized(this) {
                    pending.removeAll { it.optString("batch_hash") == b.optString("batch_hash") && it.optLong("seq", -1) == b.optLong("seq", -1) }
                    savePending()
                }
                // seq'd commit: tell the owner's Flipper the new head (or that it must resync)
                if (b.has("seq")) appCtx?.let { c ->
                    if (res.first in 200..299) FlipperSync.onRelayAccepted(c, devId, b.optString("owner"))
                    else FlipperSync.onRelayRefused(c, devId, b.optString("owner"), res.second)
                }
                if (res.first in 200..299) relayedBy[devId] = (relayedBy[devId] ?: 0) + 1
                else {
                    // a permanent refusal is kept for inspection (relay_rejected.jsonl), never silently lost
                    Log.w(TAG, "commit ${b.optString("sensor_id")} refused ${res.first}: ${res.second.take(160)}")
                    runCatching { appCtx?.filesDir?.resolve("hone-node/relay_rejected.jsonl")
                        ?.appendText(JSONObject(b.toString()).put("status", res.first).put("answer", res.second.take(400)).toString() + "\n") }
                }
                appCtx?.let { c -> RelayStats.add(c, if (res.first in 200..299) "accepted" else "refused") }
                updateCounts(devId)
            }
        }
    }

    /** At most [MAX_PENDING] queued commits (about 25 MB on disk); the oldest go first, logged. */
    private fun capPending() {
        val over = pending.size - MAX_PENDING
        if (over > 0) { repeat(over) { pending.removeAt(0) }; Log.w(TAG, "relay queue full: dropped the $over oldest commits") }
    }
    private const val MAX_PENDING = 50_000

    /** Queued and held commit counts (health report). */
    fun queueCounts(): Pair<Int, Int> = synchronized(this) { pending.size to held.size }
    val scanning: Boolean get() = running

    private fun updateCounts(devId: String) {
        val q = synchronized(this) { (pending + held).count { it.optString("sensor_id").contains(devId) } }
        _devices.value[devId]?.let {
            _devices.value = _devices.value + (devId to it.copy(relayed = relayedBy[devId] ?: 0, queued = q))
        }
    }

    private fun queueFile() = appCtx?.filesDir?.resolve("hone-node/relay_queue.json")

    private fun heldFile() = appCtx?.filesDir?.resolve("hone-node/relay_held.json")

    private fun savePending() {
        runCatching { queueFile()?.writeText(org.json.JSONArray(pending).toString()) }
        runCatching { heldFile()?.writeText(org.json.JSONArray(held).toString()) }
    }

    private fun loadPending(ctx: Context) {
        appCtx = ctx.applicationContext
        account = runCatching { ctx.filesDir.resolve("hone-node/witness_account").readText().trim() }.getOrDefault("")
        loadParked()
        runCatching {
            val arr = org.json.JSONArray(heldFile()?.readText() ?: return@runCatching)
            synchronized(this) {
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    held.add(o); seenBatches.add(o.optString("batch_hash"))
                }
            }
        }
        runCatching {
            val arr = org.json.JSONArray(queueFile()?.readText() ?: return)
            synchronized(this) {
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    pending.add(o); seenBatches.add(o.optString("batch_hash"))
                }
            }
        }
        scope.launch {
            while (true) { flush(); kotlinx.coroutines.delay(60_000) }
        }
    }

    /** Refresh rssi / last-seen on every repeat fragment of an already-verified announce. */
    private fun touch(r: ScanResult) {
        val id = addrToId[r.device.address] ?: return
        val d = _devices.value[id]?.copy(rssi = r.rssi, lastSeenMs = System.currentTimeMillis()) ?: return
        _devices.value = _devices.value + (id to d)
        appCtx?.let { c -> runCatching { FlipperLog.seen(c, d) } }
    }

    private fun parse(f: ByteArray, rssi: Int): HoneDevice? {
        val a = FlipperFrames.parseAnnounce(f) ?: return null
        val id = a.devId.hex()
        // A signed announce carries the Flipper's RTC: one sample of how far its clock is from this phone's.
        if (a.sigOk) appCtx?.let { c -> runCatching { DeviceClock.sample(c, "flipper-$id", a.rtcUnix * 1000, localClock = true) } }
        return HoneDevice(
            deviceId = id, pubkey = a.pubkey.hex(), owner = a.owner, signatureOk = a.sigOk,
            chainOwnerOk = chainChecked[id]?.first,
            batteryPct = a.battery, caps = CAPS.filterIndexed { i, _ -> (a.caps shr i) and 1 == 1 },
            extPower = a.flags and 1 != 0, paused = a.flags and 2 != 0,
            historyMismatch = a.flags and FlipperSync.ANN_MISMATCH != 0, syncOn = a.flags and FlipperSync.ANN_SYNC_ON != 0,
            counter = a.counter, newestReading = a.newest, rssi = rssi,
            lastSeenMs = System.currentTimeMillis(),
        )
    }

    private fun publish(d0: HoneDevice, address: String) {
        val prev = _devices.value[d0.deviceId]
        if (d0.signatureOk && (prev == null || System.currentTimeMillis() - prev.lastSeenMs > BoardRelay.FRESH_AFTER_MS))
            appCtx?.let { c -> fresh(c, d0.deviceId) }
        val d = d0.copy(relayed = relayedBy[d0.deviceId] ?: 0, queued = prev?.queued ?: 0)
        _devices.value = _devices.value + (d.deviceId to d)
        appCtx?.let { c -> runCatching { FlipperLog.seen(c, d) } }
        Log.i(TAG, "announce ${d.deviceId} owner=${d.owner} sig=${d.signatureOk} batt=${d.batteryPct}%" +
            (if (d.syncOn) " sync" else "") + (if (d.historyMismatch) " HISTORY-MISMATCH" else ""))
        appCtx?.let { c -> runCatching { FlipperSync.onAnnounce(c, d, address) } }
        val last = chainChecked[d.deviceId]
        if (d.signatureOk && (last == null || System.currentTimeMillis() - last.second > 300_000)) {
            chainChecked[d.deviceId] = (last?.first) to System.currentTimeMillis()
            scope.launch {
                val ok = chainOwner(d)
                chainChecked[d.deviceId] = ok to System.currentTimeMillis()
                if (ok == true && last?.first != true) appCtx?.let { c -> fresh(c, d.deviceId) }   // enrolled since last look
                _devices.value[d.deviceId]?.let {
                    _devices.value = _devices.value + (d.deviceId to it.copy(chainOwnerOk = ok))
                }
            }
        }
    }

    /** The owner claim holds if one of the device's sensors is enrolled on chain to that
     *  owner (and, when the node reports it, to this exact device key). */
    private fun chainOwner(d: HoneDevice): Boolean? {
        var reached = false
        for (suffix in listOf("subghz", "tags", "ir", "wifi")) {
            val (code, body) = ChainHttp.getWithCode("/api/sensor/flipper-${d.deviceId}-$suffix") ?: continue
            reached = true
            if (code == 404 || body == null) continue
            val j = runCatching { JSONObject(body) }.getOrNull() ?: continue
            val owner = j.optString("owner")
            val devKey = j.optString("device_pubkey", "")
            if (owner == d.owner && (devKey.isEmpty() || devKey.equals(d.pubkey, ignoreCase = true))) return true
            if (owner.isNotEmpty() && owner != d.owner) return false
        }
        return if (reached) false else null
    }

    private fun ByteArray.hex(): String = joinToString("") { "%02x".format(it) }
    private fun String.unhex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()
}
