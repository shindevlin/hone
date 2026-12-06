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
import android.util.Base64
import android.util.Log
import network.hone.app.fw.Pb
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * A Meshtastic radio carried with the phone, over Bluetooth LE, in the background.
 *
 * The owner picks the (already paired) board once in Devices; its address is kept and the phone
 * reconnects by itself whenever the board is in range (connectGatt autoConnect=true), with no app open.
 * It speaks the standard Meshtastic phone API: asks for the board's state (want_config_id), then reads
 * fromRadio each time fromNum notifies. Read-only towards the mesh: the only thing ever written is
 * want_config_id, which the board answers itself; nothing is sent to the mesh and no setting changes.
 *
 * Everything the board reports is recorded, like the nebra recorder (clients/hone-meshtastic):
 * every packet it receives (all ports, other people's nodes too), its own node info, telemetry and
 * position packets, and the node list. Board settings and channels (they hold keys) are skipped.
 * Every [BATCH_MS] the readings become one batch on sensor <owner>/mesh-<node>-phone; an interval with
 * nothing (or with the radio out of range) is recorded too, as quiet with the link state.
 * Batches go to the chain through [CommitQueue] (signed by this phone's device key for that sensor).
 */
object MeshRadio {
    private const val TAG = "HoneMesh"
    val SERVICE: UUID = UUID.fromString("6ba1b218-15a8-461f-9fa8-5dcae273eafd")
    val TO_RADIO: UUID = UUID.fromString("f75c76d2-129e-4dad-a1dd-7866124401e7")
    val FROM_RADIO: UUID = UUID.fromString("2c55e69e-4993-11ed-b878-0242ac120002")
    val FROM_NUM: UUID = UUID.fromString("ed9da18c-a800-4f66-a670-aa7547e34453")
    private val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    const val BATCH_MS = 5 * 60_000L
    private const val SNAPSHOT_MS = 15 * 60_000L
    private const val MAX_BUFFER = 5_000

    // ── Frame parsing (pure; tested in MeshFramesTest) ───────────────────────────────────────
    object Frames {
        val PORTS = mapOf(0 to "UNKNOWN_APP", 1 to "TEXT_MESSAGE_APP", 2 to "REMOTE_HARDWARE_APP", 3 to "POSITION_APP",
            4 to "NODEINFO_APP", 5 to "ROUTING_APP", 6 to "ADMIN_APP", 7 to "TEXT_MESSAGE_COMPRESSED_APP", 8 to "WAYPOINT_APP",
            9 to "AUDIO_APP", 10 to "DETECTION_SENSOR_APP", 11 to "ALERT_APP", 32 to "REPLY_APP", 33 to "IP_TUNNEL_APP",
            34 to "PAXCOUNTER_APP", 64 to "SERIAL_APP", 65 to "STORE_FORWARD_APP", 66 to "RANGE_TEST_APP",
            67 to "TELEMETRY_APP", 68 to "ZPS_APP", 69 to "SIMULATOR_APP", 70 to "TRACEROUTE_APP", 71 to "NEIGHBORINFO_APP",
            72 to "ATAK_PLUGIN", 73 to "MAP_REPORT_APP", 74 to "POWERSTRESS_APP", 256 to "PRIVATE_APP", 257 to "ATAK_FORWARDER")

        fun nodeId(num: Long): String = "!%08x".format(num and 0xFFFFFFFFL)

        /** ToRadio{want_config_id}: the board then streams its node info, node list and config. */
        fun wantConfig(id: Long): ByteArray = Pb.W().u(3, id and 0xFFFFFFFFL).toBytes()

        private fun b64(b: ByteArray) = Base64.encodeToString(b, Base64.NO_WRAP)
        private fun Map<Int, List<Any>>.long(f: Int): Long? = this[f]?.firstOrNull() as? Long
        private fun Map<Int, List<Any>>.bytes(f: Int): ByteArray? = this[f]?.firstOrNull() as? ByteArray
        private fun Map<Int, List<Any>>.str(f: Int): String? = bytes(f)?.toString(Charsets.UTF_8)
        private fun int32(v: Long) = v.toInt()   // varint int32 (negative values come as 64-bit two's complement)

        /** MeshPacket -> reading. Header fields decoded; the payload is kept whole (base64). */
        fun packet(b: ByteArray, b64: (ByteArray) -> String = ::b64): JSONObject {
            val m = Pb.read(b)
            val o = JSONObject().put("kind", "packet")
            m.long(1)?.let { o.put("from", nodeId(it)) }
            m.long(2)?.let { o.put("to", nodeId(it)) }
            m.long(3)?.let { o.put("channel", it) }
            m.long(6)?.let { o.put("id", it) }
            m.long(7)?.let { o.put("rx_time", it) }
            m.long(8)?.let { o.put("rx_snr", java.lang.Float.intBitsToFloat(it.toInt()).toDouble()) }
            m.long(9)?.let { o.put("hop_limit", it) }
            m.long(12)?.let { o.put("rx_rssi", int32(it)) }
            m.long(14)?.let { o.put("via_mqtt", it != 0L) }
            m.long(15)?.let { o.put("hop_start", it) }
            m.long(17)?.let { o.put("pki_encrypted", it != 0L) }
            m.long(19)?.let { o.put("relay_node", it) }
            m.bytes(4)?.let { d ->
                val data = Pb.read(d)
                val port = (data.long(1) ?: 0L).toInt()
                o.put("portnum", port).put("port", PORTS[port] ?: "PORT_$port")
                data.bytes(2)?.let { o.put("payload", b64(it)) }
                data.long(5)?.let { o.put("source", it) }
                data.long(6)?.let { o.put("request_id", it) }
            }
            m.bytes(5)?.let { o.put("encrypted", b64(it)) }
            return o
        }

        /** FromRadio -> reading, or null for parts that are not recorded (settings, channels: they hold keys). */
        fun fromRadio(b: ByteArray, b64: (ByteArray) -> String = ::b64): JSONObject? {
            val m = Pb.read(b)
            m.bytes(2)?.let { return packet(it, b64) }
            m.bytes(3)?.let { mi ->
                val n = Pb.read(mi).long(1) ?: 0L
                return JSONObject().put("kind", "my_info").put("node", nodeId(n)).put("raw", b64(mi))
            }
            m.bytes(4)?.let { ni ->
                val n = Pb.read(ni)
                val o = JSONObject().put("kind", "node_info")
                n.long(1)?.let { o.put("node", nodeId(it)) }
                n.bytes(2)?.let { u ->
                    val user = Pb.read(u)
                    user.str(1)?.let { o.put("user_id", it) }
                    user.str(2)?.let { o.put("long_name", it) }
                    user.str(3)?.let { o.put("short_name", it) }
                    user.long(5)?.let { o.put("hw_model", it) }
                }
                n.long(5)?.let { o.put("last_heard", it) }
                n.long(4)?.let { o.put("snr", java.lang.Float.intBitsToFloat(it.toInt()).toDouble()) }
                n.long(9)?.let { o.put("hops_away", it) }
                n.bytes(3)?.let { o.put("position", b64(it)) }
                n.bytes(6)?.let { o.put("device_metrics", b64(it)) }
                return o
            }
            m.long(7)?.let { return JSONObject().put("kind", "config_complete").put("id", it) }
            m.long(8)?.let { return JSONObject().put("kind", "rebooted") }
            m.bytes(6)?.let { return JSONObject().put("kind", "log").put("raw", b64(it)) }
            m.bytes(11)?.let { return JSONObject().put("kind", "queue_status").put("raw", b64(it)) }
            m.bytes(13)?.let { return JSONObject().put("kind", "metadata").put("raw", b64(it)) }
            return null   // 5 config, 9 module config, 10 channel (keys), 12 xmodem, 14 mqtt proxy, 15+ others
        }
    }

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
        disconnect()
        appCtx = ctx.applicationContext
        link(ctx, System.currentTimeMillis())   // no network here: may run on the main thread
    }

    fun forget(ctx: Context) {
        prefs(ctx).edit().clear().apply()
        disconnect()
    }

    // ── Link ──────────────────────────────────────────────────────────────────────────────────
    data class Status(val link: String = "not paired", val node: String? = null, val lastConnectMs: Long = 0,
                      val lastPacketMs: Long = 0, val packets: Long = 0, val errors: Long = 0, val lastError: String = "",
                      val lastBatchMs: Long = 0, val sensorId: String? = null)
    @Volatile var status = Status()
        private set

    private var gatt: BluetoothGatt? = null
    @Volatile private var appCtx: Context? = null
    @Volatile private var reading = false
    @Volatile private var more = false
    @Volatile private var lastConfigMs = 0L
    @Volatile private var lastFlushMs = 0L
    private val buffer = ArrayList<JSONObject>()

    private fun set(f: (Status) -> Status) { status = f(status) }
    private fun err(e: String) { set { it.copy(errors = it.errors + 1, lastError = e.take(120)) }; Log.w(TAG, e) }

    /** Called every service loop: connect if paired, ask for a fresh node list now and then, commit a batch when due. */
    fun ensure(ctx: Context) {
        appCtx = ctx.applicationContext
        if (savedAddress(ctx) == null) { set { it.copy(link = "not paired") }; return }
        val now = System.currentTimeMillis()
        if (lastFlushMs == 0L) lastFlushMs = now
        if (now - lastFlushMs >= BATCH_MS) { lastFlushMs = now; runCatching { flush(ctx) }.onFailure { err("batch: ${it.message}") } }
        link(ctx, now)
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    private fun link(ctx: Context, now: Long) {
        val mac = savedAddress(ctx) ?: return
        val adapter = ctx.getSystemService(BluetoothManager::class.java)?.adapter
        when {
            !canConnect(ctx) -> { set { it.copy(link = "no Bluetooth permission") }; return }
            adapter == null || !adapter.isEnabled -> {
                if (gatt != null) disconnect()
                set { it.copy(link = "Bluetooth off") }; return
            }
        }
        val g = gatt
        if (g == null) {
            val dev = runCatching { adapter!!.getRemoteDevice(mac) }.getOrNull() ?: run { err("bad address $mac"); return }
            set { it.copy(link = "waiting for the radio") }
            // autoConnect: Android connects whenever the radio comes in range, and again after each drop.
            gatt = runCatching { dev.connectGatt(ctx.applicationContext, true, callback, BluetoothDevice.TRANSPORT_LE) }
                .onFailure { err("connect: ${it.message}") }.getOrNull()
            Log.i(TAG, "watching for radio ${status.node ?: mac}")
        } else if (status.link == "connected" && now - lastConfigMs > SNAPSHOT_MS && !reading) {
            requestConfig(g)
        }
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    private fun disconnect() {
        gatt?.let { runCatching { it.disconnect(); it.close() } }
        gatt = null
        reading = false
    }

    @SuppressLint("MissingPermission")
    private fun requestConfig(g: BluetoothGatt) {
        val c = g.getService(SERVICE)?.getCharacteristic(TO_RADIO) ?: run { err("no toRadio"); return }
        lastConfigMs = System.currentTimeMillis()
        reading = true
        val v = Frames.wantConfig(System.currentTimeMillis() / 1000)
        val ok = if (Build.VERSION.SDK_INT >= 33) g.writeCharacteristic(c, v, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) == BluetoothGatt.GATT_SUCCESS
            else @Suppress("DEPRECATION") run { c.value = v; c.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT; g.writeCharacteristic(c) }
        if (!ok) { reading = false; err("want_config write refused") }
    }

    @SuppressLint("MissingPermission")
    private fun readNext(g: BluetoothGatt) {
        val c = g.getService(SERVICE)?.getCharacteristic(FROM_RADIO) ?: run { reading = false; return }
        reading = true
        if (!g.readCharacteristic(c)) { reading = false; err("fromRadio read refused") }
    }

    private val callback = object : BluetoothGattCallback() {
        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(g: BluetoothGatt, st: Int, state: Int) {
            if (state == BluetoothProfile.STATE_CONNECTED) {
                set { it.copy(link = "connecting", lastConnectMs = System.currentTimeMillis()) }
                Log.i(TAG, "radio connected; setting up")
                g.requestMtu(512)
            } else {
                reading = false
                set { it.copy(link = "out of range") }
                Log.i(TAG, "radio disconnected (status $st)")
                // A failed link (not a plain drop) can leave autoConnect stuck: start over on the next loop.
                if (st != BluetoothGatt.GATT_SUCCESS && st != 8 /* timeout: out of range */) {
                    err("link lost, status $st"); synchronized(this@MeshRadio) { if (gatt === g) { runCatching { g.close() }; gatt = null } }
                }
            }
        }
        @SuppressLint("MissingPermission")
        override fun onMtuChanged(g: BluetoothGatt, mtu: Int, st: Int) { g.discoverServices() }

        @SuppressLint("MissingPermission")
        override fun onServicesDiscovered(g: BluetoothGatt, st: Int) {
            val s = g.getService(SERVICE) ?: run { err("not a Meshtastic radio (no mesh service)"); return }
            val n = s.getCharacteristic(FROM_NUM) ?: run { err("no fromNum"); return }
            g.setCharacteristicNotification(n, true)
            val d = n.getDescriptor(CCCD) ?: run { requestConfig(g); return }
            val v = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
            if (Build.VERSION.SDK_INT >= 33) g.writeDescriptor(d, v)
            else @Suppress("DEPRECATION") run { d.value = v; g.writeDescriptor(d) }
        }

        override fun onDescriptorWrite(g: BluetoothGatt, d: BluetoothGattDescriptor, st: Int) {
            set { it.copy(link = "connected") }
            requestConfig(g)
        }

        override fun onCharacteristicWrite(g: BluetoothGatt, c: BluetoothGattCharacteristic, st: Int) {
            if (c.uuid == TO_RADIO) { if (st == BluetoothGatt.GATT_SUCCESS) readNext(g) else { reading = false; err("want_config write failed $st") } }
        }

        @Deprecated("API < 33")
        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, st: Int) {
            @Suppress("DEPRECATION") onRead(g, c.value ?: ByteArray(0), st)
        }
        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, v: ByteArray, st: Int) = onRead(g, v, st)

        @Deprecated("API < 33")
        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic) = onNotify(g)
        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic, v: ByteArray) = onNotify(g)
    }

    private fun onNotify(g: BluetoothGatt) { if (reading) more = true else readNext(g) }

    /** One fromRadio frame; an empty read means the board has nothing more for now. */
    private fun onRead(g: BluetoothGatt, v: ByteArray, st: Int) {
        if (st != BluetoothGatt.GATT_SUCCESS) { reading = false; err("fromRadio read failed $st"); return }
        if (v.isEmpty()) {
            reading = false
            if (more) { more = false; readNext(g) }
            return
        }
        val r = runCatching { Frames.fromRadio(v) }.onFailure { err("bad frame: ${it.message}") }.getOrNull()
        if (r != null) {
            if (r.optString("kind") == "my_info") onMyNode(r.optString("node"))
            record(r)
            if (r.optString("kind") == "packet") set { it.copy(lastPacketMs = System.currentTimeMillis(), packets = it.packets + 1) }
        }
        readNext(g)
    }

    private fun onMyNode(node: String) {
        val ctx = appCtx ?: return
        if (savedNode(ctx) != node) prefs(ctx).edit().putString("node", node).apply()
        set { it.copy(node = node) }
    }

    private fun record(r: JSONObject) {
        val now = System.currentTimeMillis()
        r.put("t", now / 1000)
        // when, which device (the radio, relayed by this phone over BLE) and where: mandatory on every reading
        // rx_time is the radio's own clock: kept as device_time, sampled for the radio's clock offset, and
        // (read back as UTC) is when the reading was taken, so a backlog the radio replays keeps its real time.
        appCtx?.let { c ->
            val node = status.node ?: savedAddress(c) ?: "radio"
            val clockId = "mesh-${node.trimStart('!').lowercase()}"
            val devMs = r.optLong("rx_time", 0L).takeIf { it > 0 }?.times(1000)
            devMs?.let { DeviceClock.sample(c, clockId, it, now) }
            val taken = devMs?.let { DeviceClock.toUtc(c, clockId, it) }?.coerceAtMost(now) ?: now
            for ((k, v) in HeardAt.plain(c, Observation.Device(node, "meshtastic", "lora+ble"), taken, clockId, devMs))
                r.put(k, JSONObject.wrap(v))
        }
        synchronized(buffer) {
            buffer.add(r)
            if (buffer.size > MAX_BUFFER) buffer.removeAt(0)   // only if batches cannot be made for hours (no account)
        }
    }

    fun sensorId(owner: String, node: String) = "$owner/mesh-${node.trimStart('!').lowercase()}-phone"

    /** Turns the interval's readings (or a quiet reading with the link state) into one signed batch. */
    private fun flush(ctx: Context) {
        val owner = network.hone.app.telemetry.Telemetry.account(ctx) ?: return    // kept in the buffer until signed in
        val node = savedNode(ctx) ?: return                                             // never connected yet: nothing to name
        val sid = sensorId(owner, node)
        val readings = synchronized(buffer) { ArrayList(buffer).also { buffer.clear() } }
        if (readings.isEmpty()) {
            val now = System.currentTimeMillis()
            val q = JSONObject().put("t", now / 1000).put("quiet", true).put("link", status.link)
            for ((k, v) in HeardAt.plain(ctx, Observation.Device(node, "meshtastic", "lora+ble"), now)) q.put(k, JSONObject.wrap(v))
            readings.add(q)
        }
        if (prefs(ctx).getBoolean("enroll_ok", false) && !prefs(ctx).getBoolean("enrolled", false)) {
            // The owner picked this radio in Devices: register its sensor with the posting key on this phone.
            val pk = CommitQueue.devicePubkey(sid)
            if (pk != null && (FlipperEnroll.enrollRawIfMissing(ctx, sid, owner, "mesh_radio", pk) ||
                    CommitQueue.deviceKeyOnChain(sid, pk) == true)) prefs(ctx).edit().putBoolean("enrolled", true).apply()
        }
        val batch = JSONObject().put("v", 1).put("sensor_id", sid).put("owner", owner).put("kind", "heard")
            .put("via", "phone").put("radio", status.node ?: node).put("readings", JSONArray(readings))
        CommitQueue.commitBatch(ctx, sid, owner, batch, readings.size.toLong(), transport = "lora+ble",
            observedAtMs = readings.minOf { it.optLong("observed_at", System.currentTimeMillis()) })
        set { it.copy(lastBatchMs = System.currentTimeMillis(), sensorId = sid) }
        Log.i(TAG, "$sid: batch of ${readings.size} queued")
    }
}
