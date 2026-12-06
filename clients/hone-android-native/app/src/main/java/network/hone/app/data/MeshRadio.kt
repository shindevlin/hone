package network.hone.app.data

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * A Meshtastic radio carried with the phone, over Bluetooth LE, in the background.
 *
 * The owner picks the (already paired) board once in Devices; the phone reconnects by itself whenever the board
 * is in range (connectGatt autoConnect), with no app open. The protocol lives in [MeshLink] / [MeshProto]
 * (clean-room spec 05); this object is only the Bluetooth side: MTU 517, fromNum (and fromRadio) notifications as
 * wake signals, the drain loop (read fromRadio until an empty read; a wake while draining drains again), one GATT
 * operation at a time, writes with response, 200 ms after a heartbeat before draining, sleep-aware reconnect.
 * Nothing is sent to the mesh: only want_config, heartbeats and get_owner to the radio itself (spec 05 §3).
 *
 * Every frame in and out becomes a record ([MeshLink.ingest]) in a no-drop on-disk queue ([MeshRecordQueue]);
 * every [BATCH_MS] the queue becomes one signed batch on sensor <owner>/mesh-<node>-phone through [CommitQueue],
 * and records leave the queue only once that batch is stored. An empty interval is recorded as quiet.
 */
object MeshRadio {
    private const val TAG = "HoneMesh"
    val SERVICE: UUID = UUID.fromString("6ba1b218-15a8-461f-9fa8-5dcae273eafd")
    val TO_RADIO: UUID = UUID.fromString("f75c76d2-129e-4dad-a1dd-7866124401e7")
    val FROM_RADIO: UUID = UUID.fromString("2c55e69e-4993-11ed-b878-0242ac120002")
    val FROM_NUM: UUID = UUID.fromString("ed9da18c-a800-4f66-a670-aa7547e34453")
    private val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    const val BATCH_MS = 5 * 60_000L
    private const val MTU = 517
    private const val MAX_BATCH = 2_000

    // ── Pairing (Devices screen) ──────────────────────────────────────────────────────────────
    private fun prefs(ctx: Context) = ctx.getSharedPreferences("hone_mesh", Context.MODE_PRIVATE)
    fun savedAddress(ctx: Context): String? = prefs(ctx).getString("mac", null)
    fun savedName(ctx: Context): String? = prefs(ctx).getString("name", null)
    private fun savedNode(ctx: Context): String? = prefs(ctx).getString("node", null)

    fun canConnect(ctx: Context) = Build.VERSION.SDK_INT < 31 ||
        ctx.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

    /** Paired devices that look like Meshtastic radios (names default to "Meshtastic_xxxx"; others can be picked too). */
    @SuppressLint("MissingPermission")
    fun bonded(ctx: Context): List<BluetoothDevice> = runCatching {
        ctx.getSystemService(BluetoothManager::class.java)?.adapter?.bondedDevices?.toList()
            ?.filterNot { (it.name ?: "").startsWith("Flipper") }
            ?.sortedByDescending { n -> listOf("mesh", "heltec", "t1000", "rak", "tbeam", "t-echo").any { (n.name ?: "").lowercase().contains(it) } }
    }.getOrNull().orEmpty()

    /** The owner picked this board: remember it, allow enrolling its sensor, and connect. */
    @SuppressLint("MissingPermission")
    fun pair(ctx: Context, d: BluetoothDevice) {
        if (savedAddress(ctx) != d.address) prefs(ctx).edit().remove("node").apply()
        prefs(ctx).edit().putString("mac", d.address).putString("name", d.name ?: d.address).putBoolean("enroll_ok", true).apply()
        appCtx = ctx.applicationContext
        h.post { close(); nextConnectMs = 0; failures = 0; link(ctx, System.currentTimeMillis()) }
    }

    fun forget(ctx: Context) {
        prefs(ctx).edit().clear().apply()
        disconnect()
    }

    // ── Link ──────────────────────────────────────────────────────────────────────────────────
    data class Status(val link: String = "not paired", val node: String? = null, val lastConnectMs: Long = 0,
                      val lastPacketMs: Long = 0, val packets: Long = 0, val errors: Long = 0, val lastError: String = "",
                      val lastBatchMs: Long = 0, val sensorId: String? = null, val queued: Int = 0)
    @Volatile var status = Status()
        private set

    // All GATT work runs on this one thread, in order.
    private val h by lazy { android.os.Handler(android.os.HandlerThread("hone-mesh").apply { start() }.looper) }
    private var gatt: BluetoothGatt? = null
    private var mtu = 23
    private var link = MeshLink("ble")
    @Volatile private var appCtx: Context? = null
    @Volatile private var lastFlushMs = 0L
    private var failures = 0
    private var nextConnectMs = 0L
    private val ops = ArrayDeque<(BluetoothGatt) -> Boolean>()
    private var opBusy = false
    private var draining = false
    private var wake = false
    private var ticking = false

    private fun set(f: (Status) -> Status) { status = f(status) }
    private fun err(e: String) { set { it.copy(errors = it.errors + 1, lastError = e.take(120)) }; Log.w(TAG, e) }
    private fun queue(ctx: Context) = MeshRecordQueue(java.io.File(java.io.File(ctx.filesDir, "hone-node").apply { mkdirs() }, "mesh_records.jsonl"))

    /** Called every service loop: connect if paired, commit a batch when due. */
    fun ensure(ctx: Context) {
        appCtx = ctx.applicationContext
        if (savedAddress(ctx) == null) { set { it.copy(link = "not paired") }; return }
        val now = System.currentTimeMillis()
        if (lastFlushMs == 0L) lastFlushMs = now
        if (now - lastFlushMs >= BATCH_MS) { lastFlushMs = now; runCatching { flush(ctx) }.onFailure { err("batch: ${it.message}") } }
        h.post { link(ctx, System.currentTimeMillis()) }
    }

    @SuppressLint("MissingPermission")
    private fun link(ctx: Context, now: Long) {
        val mac = savedAddress(ctx) ?: return
        val adapter = ctx.getSystemService(BluetoothManager::class.java)?.adapter
        when {
            !canConnect(ctx) -> { set { it.copy(link = "no Bluetooth permission") }; return }
            adapter == null || !adapter.isEnabled -> {
                if (gatt != null) close()
                set { it.copy(link = "Bluetooth off") }; return
            }
        }
        if (gatt != null || now < nextConnectMs) return
        val dev = runCatching { adapter!!.getRemoteDevice(mac) }.getOrNull() ?: run { err("bad address $mac"); return }
        set { it.copy(link = "waiting for the radio") }
        // autoConnect: Android connects whenever the radio comes in range, and again after each plain drop.
        gatt = runCatching { dev.connectGatt(ctx.applicationContext, true, callback, BluetoothDevice.TRANSPORT_LE) }
            .onFailure { err("connect: ${it.message}") }.getOrNull()
        Log.i(TAG, "watching for radio ${status.node ?: mac}")
    }

    @SuppressLint("MissingPermission")
    private fun close() {
        gatt?.let { runCatching { it.disconnect(); it.close() } }
        gatt = null
        link.onDisconnected(); ops.clear(); opBusy = false; draining = false; wake = false
    }

    private fun disconnect() = h.post { close() }

    /** A failed link: close it and try again after a growing wait (spec 05 §3: a stalled stage gets a new connection). */
    private fun restart(why: String) {
        err(why); close()
        nextConnectMs = System.currentTimeMillis() + MeshLink.backoffMs(failures++)
    }

    // One GATT operation at a time: each op returns true when it started (its callback calls opDone).
    private fun enqueue(op: (BluetoothGatt) -> Boolean) { ops.addLast(op); pump() }
    private fun pump() {
        val g = gatt ?: return
        while (!opBusy && ops.isNotEmpty()) if (ops.removeFirst()(g)) opBusy = true
    }
    private fun opDone() { opBusy = false; pump() }

    private fun phoneFix(): MeshProto.Fix? = network.hone.app.sightings.SightingsEngine.lastFix()?.let { l ->
        val ageMs = (android.os.SystemClock.elapsedRealtimeNanos() - l.elapsedRealtimeNanos) / 1_000_000
        MeshProto.Fix(l.latitude, l.longitude, if (l.hasAccuracy()) l.accuracy.toDouble() else null, System.currentTimeMillis() - ageMs, "phone")
    }

    private fun run(acts: List<MeshLink.Act>) {
        for (a in acts) when (a) {
            is MeshLink.Act.Send -> send(a.bytes, a.what)
            MeshLink.Act.Drain -> drain()
            MeshLink.Act.Reconnect -> restart("radio stalled in ${link.state.name.lowercase()}")
            is MeshLink.Act.Done -> appCtx?.let { record(it, link.outRecord(ByteArray(0), a.what, System.currentTimeMillis(), phoneFix())
                .put("dir", "result").put("packet_id", a.id).put("result", a.result)) }
            else -> {}
        }
    }

    /**
     * An owner action on the link (send a message, request a position, change settings): runs [f] on the radio
     * thread with the current time; what it queues leaves paced by the link's outbox. Nothing calls this in the background.
     */
    // ── Store review demo (store plan section 7) ─────────────────────────────────────────────
    /** What the demo has shown, newest last: names (other people's replaced), messages, readings. Empty when no demo ran. */
    @Volatile var demoLog: List<String> = emptyList()
        private set
    @Volatile var demoRunning = false
        private set

    /**
     * Replays the bundled session (assets/[MeshDemo.ASSET]) through its own link at the recorded pace. Sends nothing,
     * records nothing, touches no radio: the status shows "demo".
     */
    fun startDemo(ctx: Context) {
        if (demoRunning) return
        val demo = runCatching { MeshDemo(ctx.assets.open(MeshDemo.ASSET).bufferedReader().readLines()) }.getOrNull() ?: return
        demoRunning = true; demoLog = listOf(if (demo.fixture) "Demo: sample session" else "Demo: recorded session")
        val l = MeshLink("demo", seed = 1)
        val t0 = android.os.SystemClock.uptimeMillis()
        l.onConnected(0); l.onDrained(0)
        set { it.copy(link = "demo", packets = 0) }
        demo.frames.forEach { (at, raw) ->
            h.postAtTime({
                l.tick(at)
                val rec = l.ingest(raw, at, null).record
                set { it.copy(link = "demo (${l.state.name.lowercase()})", node = l.ownNode?.let(MeshProto::nodeId), packets = it.packets + 1, lastPacketMs = System.currentTimeMillis()) }
                demoLine(rec)?.let { demoLog = (demoLog + it).takeLast(30) }
            }, t0 + at)
        }
        h.postAtTime({ demoRunning = false; set { it.copy(link = "demo finished") } }, t0 + (demo.frames.lastOrNull()?.first ?: 0) + 1_000)
    }

    private fun demoLine(r: JSONObject): String? {
        r.optJSONObject("node_info")?.optJSONObject("user")?.let { return "Node in list: ${it.optString("long_name")}" }
        val p = r.optJSONObject("packet") ?: return null
        return when {
            p.has("text") -> "${p.optString("from")}: ${p.optString("text")}"
            p.optJSONObject("decoded")?.has("long_name") == true -> "${p.optString("from")} is ${p.getJSONObject("decoded").optString("long_name")}"
            else -> "${p.optString("from")}: ${p.optString("port")}"
        }
    }

    fun act(f: (MeshLink, Long) -> Unit) { h.post { val now = System.currentTimeMillis(); f(link, now); run(link.tick(now)) } }

    @SuppressLint("MissingPermission")
    private fun send(v: ByteArray, what: String) {
        if (v.size > mtu - 3) { err("$what: ${v.size} bytes over MTU $mtu"); return }
        appCtx?.let { record(it, link.outRecord(v, what, System.currentTimeMillis(), phoneFix())) }
        enqueue { g ->
            val c = g.getService(SERVICE)?.getCharacteristic(TO_RADIO) ?: run { err("no toRadio"); return@enqueue false }
            val ok = if (Build.VERSION.SDK_INT >= 33) g.writeCharacteristic(c, v, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) == BluetoothGatt.GATT_SUCCESS
                else @Suppress("DEPRECATION") run { c.value = v; c.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT; g.writeCharacteristic(c) }
            if (!ok) err("$what write refused")
            lastWrite = what
            ok
        }
    }
    private var lastWrite = ""

    @SuppressLint("MissingPermission")
    private fun drain() {
        if (draining) { wake = true; return }
        draining = true
        enqueue { g ->
            val c = g.getService(SERVICE)?.getCharacteristic(FROM_RADIO)
            val ok = c != null && g.readCharacteristic(c)
            if (!ok) { draining = false; err("fromRadio read refused") }
            ok
        }
    }

    private fun tick() {
        if (gatt == null || link.state == MeshLink.State.DISCONNECTED) { ticking = false; return }
        run(link.tick(System.currentTimeMillis()))
        set { it.copy(link = when (link.state) { MeshLink.State.READY -> "connected"; else -> "handshake (${link.state.name.lowercase()})" }) }
        h.postDelayed(::tick, if (link.state == MeshLink.State.READY) 1_000L else 100L)
    }

    @SuppressLint("MissingPermission")
    private fun subscribe(g: BluetoothGatt, c: BluetoothGattCharacteristic?) {
        if (c == null || c.properties and BluetoothGattCharacteristic.PROPERTY_NOTIFY == 0) return
        g.setCharacteristicNotification(c, true)
        val d = c.getDescriptor(CCCD) ?: return
        enqueue { gg ->
            val v = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
            if (Build.VERSION.SDK_INT >= 33) gg.writeDescriptor(d, v) == BluetoothGatt.GATT_SUCCESS
            else @Suppress("DEPRECATION") run { d.value = v; gg.writeDescriptor(d) }
        }
    }

    private val callback = object : BluetoothGattCallback() {
        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(g: BluetoothGatt, st: Int, state: Int) = h.post {
            if (g !== gatt) return@post
            if (state == BluetoothProfile.STATE_CONNECTED) {
                set { it.copy(link = "connecting", lastConnectMs = System.currentTimeMillis()) }
                Log.i(TAG, "radio connected; MTU $MTU")
                if (!g.requestMtu(MTU)) restart("MTU request refused")
            } else {
                link.onDisconnected(); ops.clear(); opBusy = false; draining = false; wake = false
                // Status 8 (supervision timeout) is a radio gone to sleep or out of range: not an error (spec 05 §1.1).
                set { it.copy(link = if (st == 8 || st == BluetoothGatt.GATT_SUCCESS) "sleeping or out of range" else "link lost") }
                Log.i(TAG, "radio disconnected (status $st)")
                if (st != BluetoothGatt.GATT_SUCCESS && st != 8) restart("link lost, status $st")   // autoConnect can stick: start over
            }
        }.let { }

        @SuppressLint("MissingPermission")
        override fun onMtuChanged(g: BluetoothGatt, m: Int, st: Int) = h.post {
            mtu = m
            if (m <= 23) restart("MTU $m: too small for the phone API") else g.discoverServices()
        }.let { }

        override fun onServicesDiscovered(g: BluetoothGatt, st: Int) = h.post {
            val s = g.getService(SERVICE) ?: run { restart("not a Meshtastic radio (no mesh service)"); return@post }
            if (s.getCharacteristic(TO_RADIO) == null || s.getCharacteristic(FROM_RADIO) == null) { restart("radio lacks toRadio/fromRadio"); return@post }
            failures = 0
            subscribe(g, s.getCharacteristic(FROM_NUM))
            subscribe(g, s.getCharacteristic(FROM_RADIO))
            run(link.onConnected(System.currentTimeMillis()))
            if (!ticking) { ticking = true; h.post(::tick) }
        }.let { }

        override fun onDescriptorWrite(g: BluetoothGatt, d: BluetoothGattDescriptor, st: Int) = h.post { opDone() }.let { }

        override fun onCharacteristicWrite(g: BluetoothGatt, c: BluetoothGattCharacteristic, st: Int) = h.post {
            val what = lastWrite
            opDone()
            if (st != BluetoothGatt.GATT_SUCCESS) err("$what write failed $st")
            if (what == "heartbeat") h.postDelayed(::drain, 200) else drain()
        }.let { }

        @Deprecated("API < 33")
        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, st: Int) {
            @Suppress("DEPRECATION") val v = c.value ?: ByteArray(0)
            h.post { onRead(v, st) }
        }
        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, v: ByteArray, st: Int) { h.post { onRead(v, st) } }

        @Deprecated("API < 33")
        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic) { h.post { drain() } }
        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic, v: ByteArray) { h.post { drain() } }
    }

    /** One fromRadio frame; an empty read means the radio's queue is drained for now. */
    private fun onRead(v: ByteArray, st: Int) {
        opDone()
        draining = false
        if (st != BluetoothGatt.GATT_SUCCESS) { err("fromRadio read failed $st"); return }
        val now = System.currentTimeMillis()
        if (v.isEmpty()) {
            if (wake) { wake = false; drain() } else run(link.onDrained(now))
            return
        }
        val r = link.ingest(v, now, phoneFix())
        link.ownNode?.let { onMyNode(MeshProto.nodeId(it)) }
        appCtx?.let { record(it, r.record); relayBoard(it, r.record, now) }
        if (r.record.optJSONObject("packet") != null) set { it.copy(lastPacketMs = now, packets = it.packets + 1) }
        run(r.acts)
        drain()
    }

    /** A Hone board's signed reading (port 256) heard over the mesh: any board, not only ours (BoardRelay). */
    private fun relayBoard(c: Context, rec: JSONObject, now: Long) {
        val p = rec.optJSONObject("packet")?.takeIf { it.optInt("portnum") == MeshProto.PORT_HONE } ?: return
        val pl = runCatching { java.util.Base64.getDecoder().decode(p.optString("payload")) }.getOrNull() ?: return
        val s = MeshProto.honeReading(pl)?.let { BoardRelay.Pure.fromMesh(it) } ?: return
        runCatching { BoardRelay.offer(c, s, "lora+ble", p.optInt("rx_rssi").takeIf { p.has("rx_rssi") }, now) }
            .onFailure { err("board relay: ${it.message}") }
    }

    private fun onMyNode(node: String) {
        if (status.node == node) return
        val ctx = appCtx ?: return
        if (savedNode(ctx) != node) prefs(ctx).edit().putString("node", node).apply()
        set { it.copy(node = node) }
    }

    /** Adds the chain-wide observation stamp (observed_at, device, phone, fix/no_fix, clock) and queues the record. */
    private fun record(c: Context, r: JSONObject) {
        val now = r.optLong("phone_rx_ms", System.currentTimeMillis())
        r.put("t", now / 1000)
        runCatching {
            val node = status.node ?: savedAddress(c) ?: "radio"
            val clockId = "mesh-${node.trimStart('!').lowercase()}"
            val devMs = r.optLong("device_time_s", 0L).takeIf { it > 0 }?.times(1000)
            if (devMs != null && !r.optBoolean("replay")) DeviceClock.sample(c, clockId, devMs, now)
            val taken = devMs?.let { DeviceClock.toUtc(c, clockId, it) }?.coerceAtMost(now) ?: now
            for ((k, v) in HeardAt.plain(c, Observation.Device(node, "meshtastic", "lora+ble"), taken, clockId, devMs))
                r.put(k, JSONObject.wrap(v))
        }.onFailure { err("stamp: ${it.message}") }
        runCatching { queue(c).add(r.toString()) }.onFailure { err("record not stored: ${it.message}") }
    }

    fun sensorId(owner: String, node: String) = "$owner/mesh-${node.trimStart('!').lowercase()}-phone"

    /** Turns the queued records (or a quiet reading with the link state) into signed batches; records leave the queue only once stored. */
    private fun flush(ctx: Context) {
        val owner = network.hone.app.telemetry.Telemetry.account(ctx) ?: return    // kept on disk until signed in
        val node = savedNode(ctx) ?: return                                             // never connected yet: nothing to name
        val sid = sensorId(owner, node)
        if (prefs(ctx).getBoolean("enroll_ok", false) && !prefs(ctx).getBoolean("enrolled", false)) {
            // The owner picked this radio in Devices: register its sensor with the posting key on this phone.
            val pk = CommitQueue.devicePubkey(sid)
            if (pk != null && (FlipperEnroll.enrollRawIfMissing(ctx, sid, owner, "mesh_radio", pk) ||
                    CommitQueue.deviceKeyOnChain(sid, pk) == true)) prefs(ctx).edit().putBoolean("enrolled", true).apply()
        }
        val q = queue(ctx)
        var first = true
        while (true) {
            val lines = q.peek(MAX_BATCH)
            if (lines.isEmpty() && !first) break
            first = false
            val readings = lines.mapNotNull { l -> runCatching { JSONObject(l) }.onFailure { Log.w(TAG, "torn record skipped") }.getOrNull() }.toMutableList()
            if (readings.isEmpty()) {
                val now = System.currentTimeMillis()
                val r = JSONObject().put("t", now / 1000).put("quiet", true).put("link", status.link).put("phone_rx_ms", now)
                for ((k, v) in HeardAt.plain(ctx, Observation.Device(node, "meshtastic", "lora+ble"), now)) r.put(k, JSONObject.wrap(v))
                readings.add(r)
            }
            val batch = JSONObject().put("v", 2).put("sensor_id", sid).put("owner", owner).put("kind", "heard")
                .put("via", "phone").put("radio", status.node ?: node).put("readings", JSONArray(readings))
            CommitQueue.commitBatch(ctx, sid, owner, batch, readings.size.toLong(), transport = "lora+ble",
                observedAtMs = readings.minOf { it.optLong("observed_at", System.currentTimeMillis()) }) ?: return  // cannot sign here: keep
            q.remove(lines.size)
            set { it.copy(lastBatchMs = System.currentTimeMillis(), sensorId = sid, queued = q.size()) }
            Log.i(TAG, "$sid: batch of ${readings.size} queued")
            if (lines.size < MAX_BATCH) break
        }
    }
}
