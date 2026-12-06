package network.hone.app.data

import network.hone.app.fw.Pb
import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest
import java.util.Base64

/**
 * The Meshtastic phone API, written from Hone's clean-room spec only (_project/specs/meshtastic-compat
 * 05-phone-client.md and the field tables 05a). Pure Kotlin on the app's own [Pb] codec: no Meshtastic code,
 * library or generated protobufs. Field numbers below are 05a's; "§n" refers to spec 05.
 */
object MeshProto {
    const val STAGE1_NONCE = 69420L        // §3: config download
    const val STAGE2_NONCE = 69421L        // §3: node list
    const val BROADCAST = 0xFFFFFFFFL
    const val PORT_ADMIN = 6

    /** 05a A7, enum PortNum. */
    val PORTS = mapOf(0 to "UNKNOWN_APP", 1 to "TEXT_MESSAGE_APP", 2 to "REMOTE_HARDWARE_APP", 3 to "POSITION_APP",
        4 to "NODEINFO_APP", 5 to "ROUTING_APP", 6 to "ADMIN_APP", 7 to "TEXT_MESSAGE_COMPRESSED_APP", 8 to "WAYPOINT_APP",
        9 to "AUDIO_APP", 10 to "DETECTION_SENSOR_APP", 11 to "ALERT_APP", 12 to "KEY_VERIFICATION_APP", 13 to "REMOTE_SHELL_APP",
        32 to "REPLY_APP", 33 to "IP_TUNNEL_APP", 34 to "PAXCOUNTER_APP", 35 to "STORE_FORWARD_PLUSPLUS_APP",
        36 to "NODE_STATUS_APP", 37 to "MESH_BEACON_APP", 38 to "PAGING_APP", 64 to "SERIAL_APP", 65 to "STORE_FORWARD_APP",
        66 to "RANGE_TEST_APP", 67 to "TELEMETRY_APP", 68 to "ZPS_APP", 69 to "SIMULATOR_APP", 70 to "TRACEROUTE_APP",
        71 to "NEIGHBORINFO_APP", 72 to "ATAK_PLUGIN", 73 to "MAP_REPORT_APP", 74 to "POWERSTRESS_APP", 75 to "LORAWAN_BRIDGE",
        76 to "RETICULUM_TUNNEL_APP", 77 to "CAYENNE_APP", 78 to "ATAK_PLUGIN_V2", 79 to "LORA_OTA_APP", 112 to "GROUPALARM_APP",
        256 to "PRIVATE_APP", 257 to "ATAK_FORWARDER", 511 to "MAX")

    /** 05a A1, FromRadio oneof. */
    val VARIANTS = mapOf(2 to "packet", 3 to "my_info", 4 to "node_info", 5 to "config", 6 to "log_record",
        7 to "config_complete", 8 to "rebooted", 9 to "module_config", 10 to "channel", 11 to "queue_status",
        12 to "xmodem", 13 to "metadata", 14 to "mqtt_proxy", 15 to "file_info", 16 to "client_notification",
        17 to "device_ui_config", 18 to "lockdown_status", 19 to "region_presets", 21 to "display_frame", 22 to "display_palette")

    /** Variants whose bytes can hold channel keys, private keys or passwords (§6): recorded by hash only. */
    private val SECRET_VARIANTS = setOf(5, 9, 10)

    fun nodeId(num: Long): String = "!%08x".format(num and 0xFFFFFFFFL)
    fun b64(b: ByteArray): String = Base64.getEncoder().encodeToString(b)
    fun sha256(b: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(b).joinToString("") { "%02x".format(it) }

    // ── ToRadio (§2) ─────────────────────────────────────────────────────────────────────────
    fun wantConfig(nonce: Long): ByteArray = Pb.W().uAlways(3, nonce and 0xFFFFFFFFL).toBytes()
    fun heartbeat(nonce: Long): ByteArray = Pb.W().msg(7, Pb.W().u(1, nonce and 0xFFFFFFFFL)).toBytes()
    fun disconnect(): ByteArray = Pb.W().uAlways(4, 1).toBytes()

    /**
     * §3 step 4: ADMIN get_owner_request to the radio itself (to = own node), want_response set. from = 0
     * (the radio fills it), hop_limit 0 and no want_ack: addressed to the local radio, never relayed.
     */
    fun getOwner(ownNode: Long, packetId: Long): ByteArray {
        val admin = Pb.W().uAlways(3, 1).toBytes()
        val data = Pb.W().u(1, PORT_ADMIN.toLong()).bytes(2, admin).b(3, true)
        val pkt = Pb.W().fx32(2, ownNode and 0xFFFFFFFFL).msg(4, data).fx32(6, packetId and 0xFFFFFFFFL)
        return Pb.W().msg(1, pkt).toBytes()
    }

    // ── Field schemas (05a) for decoding to named JSON. Unknown fields are kept as "f<number>". ──
    private class S(spec: String) {
        val f: Map<Int, Pair<String, String>> = spec.split(',').associate { e ->
            val (n, name, t) = e.trim().split(' '); n.toInt() to (name to t)
        }
    }
    // types: v uint varint, i int32, s sint32, b bool, f float, x fixed32, sx sfixed32, str, by bytes, m:<schema>
    private val POSITION = S("1 latitude_i sx,2 longitude_i sx,3 altitude i,4 time x,5 location_source v,6 altitude_source v," +
        "7 timestamp x,8 timestamp_millis_adjust i,9 altitude_hae s,10 altitude_geoidal_separation s,11 PDOP v,12 HDOP v," +
        "13 VDOP v,14 gps_accuracy v,15 ground_speed v,16 ground_track v,17 fix_quality v,18 fix_type v,19 sats_in_view v," +
        "20 sensor_id v,21 next_update v,22 seq_number v,23 precision_bits v")
    private val USER = S("1 id str,2 long_name str,3 short_name str,4 macaddr by,5 hw_model v,6 is_licensed b,7 role v," +
        "8 public_key by,9 is_unmessagable b")
    private val ROUTE = S("1 route x,2 snr_towards i,3 route_back x,4 snr_back i")
    private val ROUTING = S("1 route_request m:ROUTE,2 route_reply m:ROUTE,3 error_reason v,4 ack_proof by")
    private val DEVICE_METRICS = S("1 battery_level v,2 voltage f,3 channel_utilization f,4 air_util_tx f,5 uptime_seconds v")
    private val ENV = S("1 temperature f,2 relative_humidity f,3 barometric_pressure f,4 gas_resistance f,5 voltage f,6 current f," +
        "7 iaq v,8 distance f,9 lux f,10 white_lux f,11 ir_lux f,12 uv_lux f,13 wind_direction v,14 wind_speed f,15 weight f," +
        "16 wind_gust f,17 wind_lull f,18 radiation f,19 rainfall_1h f,20 rainfall_24h f,21 soil_moisture v,22 soil_temperature f," +
        "23 one_wire_temperature f,24 adc_voltage_ch0 f,25 adc_voltage_ch1 f,26 adc_voltage_ch2 f,27 adc_voltage_ch3 f," +
        "28 adc_voltage_ch4 f,29 adc_voltage_ch5 f,30 adc_voltage_ch6 f,31 adc_voltage_ch7 f,32 one_wire_temperature_ch0 f," +
        "33 one_wire_temperature_ch1 f,34 one_wire_temperature_ch2 f,35 one_wire_temperature_ch3 f,36 one_wire_temperature_ch4 f," +
        "37 one_wire_temperature_ch5 f,38 one_wire_temperature_ch6 f,39 one_wire_temperature_ch7 f," +
        "40 lightning_strike_count_1h v,41 lightning_distance_km f")
    private val LOCAL_STATS = S("1 uptime_seconds v,2 channel_utilization f,3 air_util_tx f,4 num_packets_tx v,5 num_packets_rx v," +
        "6 num_packets_rx_bad v,7 num_online_nodes v,8 num_total_nodes v,9 num_rx_dupe v,10 num_tx_relay v," +
        "11 num_tx_relay_canceled v,12 heap_total_bytes v,13 heap_free_bytes v,14 num_tx_dropped v,15 noise_floor i")
    private val TELEMETRY = S("1 time x,2 device_metrics m:DEVICE_METRICS,3 environment_metrics m:ENV,6 local_stats m:LOCAL_STATS")
    private val PAXCOUNT = S("1 wifi v,2 ble v,3 uptime v")
    private val MY_INFO = S("1 my_node_num v,8 reboot_count v,11 min_app_version v,12 device_id by,13 pio_env str," +
        "14 firmware_edition v,15 nodedb_count v")
    private val NODE_INFO = S("1 num v,2 user m:USER,3 position m:POSITION,4 snr f,5 last_heard x,6 device_metrics m:DEVICE_METRICS," +
        "7 channel v,8 via_mqtt b,9 hops_away v,10 is_favorite b,11 is_ignored b,12 is_key_manually_verified b,13 is_muted b," +
        "14 has_xeddsa_signed b,15 heard_on_current_lora b")
    private val LOG = S("1 message str,2 time x,3 source str,4 level v")
    private val QUEUE = S("1 res i,2 free v,3 maxlen v,4 mesh_packet_id v")
    private val METADATA = S("1 firmware_version str,2 device_state_version v,3 canShutdown b,4 hasWifi b,5 hasBluetooth b," +
        "6 hasEthernet b,7 role v,8 position_flags v,9 hw_model v,10 hasRemoteHardware b,11 hasPKC b,12 excluded_modules v," +
        "14 has_xeddsa b,17 ble_address str,19 bootloader_version v")
    private val FILE_INFO = S("1 file_name str,2 size_bytes v")
    private val SCHEMAS = mapOf("ROUTE" to ROUTE, "DEVICE_METRICS" to DEVICE_METRICS, "ENV" to ENV, "LOCAL_STATS" to LOCAL_STATS,
        "USER" to USER, "POSITION" to POSITION)

    /** Port -> payload schema, only where spec 05/05a names the payload message (others: raw only, see questions file). */
    private val PORT_SCHEMA = mapOf(3 to POSITION, 4 to USER, 5 to ROUTING, 34 to PAXCOUNT, 67 to TELEMETRY, 70 to ROUTE)
    private val VARIANT_SCHEMA = mapOf(3 to MY_INFO, 4 to NODE_INFO, 6 to LOG, 11 to QUEUE, 13 to METADATA, 15 to FILE_INFO)

    private fun scalar(t: String, v: Long): Any = when (t) {
        "i" -> v.toInt()
        "s" -> ((v ushr 1) xor -(v and 1)).toInt()
        "b" -> v != 0L
        "f" -> java.lang.Float.intBitsToFloat(v.toInt()).toDouble()
        "sx" -> v.toInt()
        else -> v and 0xFFFFFFFFL   // v / x: uint32
    }

    /** Packed repeated numbers (wire type 2 where a number is expected). */
    private fun unpack(t: String, b: ByteArray): List<Long> {
        val out = ArrayList<Long>(); var i = 0
        if (t == "f" || t == "x" || t == "sx") {
            while (i + 4 <= b.size) { var r = 0L; for (k in 0 until 4) r = r or ((b[i + k].toLong() and 0xFF) shl (8 * k)); out.add(r); i += 4 }
        } else while (i < b.size) {
            var s = 0; var r = 0L
            while (true) { val x = b[i++].toInt() and 0xFF; r = r or ((x and 0x7F).toLong() shl s); if (x < 0x80) break; s += 7 }
            out.add(r)
        }
        return out
    }

    /** Wire-level dump with no schema: numbers as numbers, length-delimited as base64. Nothing is dropped. */
    fun generic(b: ByteArray): JSONObject = decode(b, S("0 _ v"))

    private fun decode(b: ByteArray, s: S): JSONObject {
        val o = JSONObject()
        for ((n, vals) in Pb.read(b)) {
            val (name, t) = s.f[n] ?: ("f$n" to "?")
            val out = vals.flatMap { v ->
                when {
                    t.startsWith("m:") && v is ByteArray -> listOf(decode(v, SCHEMAS[t.substring(2)]!!))
                    t == "str" && v is ByteArray -> listOf(v.toString(Charsets.UTF_8))
                    t == "?" && v is ByteArray -> listOf(b64(v))
                    t == "by" && v is ByteArray -> listOf(b64(v))
                    v is ByteArray -> unpack(t, v).map { scalar(t, it) }
                    t == "?" -> listOf(v)
                    else -> listOf(scalar(t, v as Long))
                }
            }
            o.put(name, if (out.size == 1) out[0] else JSONArray(out))
        }
        return o
    }

    // ── Decoded FromRadio ─────────────────────────────────────────────────────────────────────
    /** One FromRadio frame: its oneof variant, the variant's bytes or value, and the per-session id. */
    class Frame(val raw: ByteArray, val variant: Int, val body: Any?, val id: Long?) {
        val kind: String get() = VARIANTS[variant] ?: "variant_$variant"
        val packet: Packet? by lazy { (body as? ByteArray)?.takeIf { variant == 2 }?.let(::packet) }
    }

    fun fromRadio(raw: ByteArray): Frame {
        val m = Pb.read(raw)
        val id = m[1]?.firstOrNull() as? Long
        val (v, body) = m.entries.firstOrNull { it.key != 1 }?.let { it.key to it.value.first() } ?: (0 to null)
        return Frame(raw, v, body, id)
    }

    class Packet(val m: Map<Int, List<Any>>, val data: Map<Int, List<Any>>?) {
        private fun l(f: Int) = m[f]?.firstOrNull() as? Long
        val from get() = l(1) ?: 0L
        val to get() = l(2)
        val id get() = l(6)
        val rxTime get() = l(7)?.takeIf { it > 0 }
        val rxRssi get() = l(12)?.toInt()
        val hopLimit get() = l(9) ?: 0L
        val hopStart get() = l(15) ?: 0L
        val relayByte get() = l(19)?.toInt()?.and(0xFF) ?: 0
        val port get() = (data?.get(1)?.firstOrNull() as? Long)?.toInt()
        val payload get() = data?.get(2)?.firstOrNull() as? ByteArray
        /** §4: hops only when hop_start >= hop_limit and (hop_start != 0 or the sender set Data.bitfield). */
        val hops: Long? get() = if (hopStart >= hopLimit && (hopStart != 0L || data?.containsKey(9) == true)) hopStart - hopLimit else null
    }

    fun packet(b: ByteArray): Packet { val m = Pb.read(b); return Packet(m, (m[4]?.firstOrNull() as? ByteArray)?.let(Pb::read)) }

    /**
     * §4 relay_node: only the last byte of the transmitting node. "direct" when no hop was used; the one known node
     * with that last byte; or "ambiguous" with the candidates; or "unknown" (byte 0 or no match).
     */
    fun relayedBy(p: Packet, known: Collection<Long>): JSONObject {
        val o = JSONObject().put("byte", p.relayByte)
        if (p.hops == 0L) return o.put("by", "direct").put("id", nodeId(p.from))
        if (p.relayByte == 0) return o.put("by", "unknown")
        val c = known.filter { (it and 0xFF).toInt() == p.relayByte }.distinct()
        return when (c.size) {
            1 -> o.put("by", "node").put("id", nodeId(c[0]))
            0 -> o.put("by", "unknown")
            else -> o.put("by", "ambiguous").put("candidates", JSONArray(c.map(::nodeId)))
        }
    }

    /** MeshPacket header and payload as named fields (05a MeshPacket, Data). */
    fun packetJson(p: Packet): JSONObject {
        val o = JSONObject()
        fun l(f: Int) = p.m[f]?.firstOrNull() as? Long
        o.put("from", nodeId(p.from)).put("to", nodeId(p.to ?: 0L))
        l(3)?.let { o.put("channel", it) }
        p.id?.let { o.put("id", it) }
        l(8)?.let { o.put("rx_snr", scalar("f", it)) }
        p.rxRssi?.let { o.put("rx_rssi", it) }
        o.put("hop_limit", p.hopLimit).put("hop_start", p.hopStart).put("hops", p.hops ?: JSONObject.NULL)
        l(10)?.let { o.put("want_ack", it != 0L) }
        l(11)?.let { o.put("priority", it) }
        l(14)?.let { o.put("via_mqtt", it != 0L) }
        l(17)?.let { o.put("pki_encrypted", it != 0L) }
        l(18)?.let { o.put("next_hop", it) }
        l(21)?.let { o.put("transport_mechanism", it) }
        (p.m[16]?.firstOrNull() as? ByteArray)?.let { o.put("public_key", b64(it)) }
        (p.m[5]?.firstOrNull() as? ByteArray)?.let { o.put("encrypted", b64(it)) }
        val d = p.data ?: return o
        val port = p.port ?: 0
        o.put("portnum", port).put("port", PORTS[port] ?: "PORT_$port")
        for ((f, n) in listOf(3 to "want_response", 4 to "dest", 5 to "source", 6 to "request_id", 7 to "reply_id", 8 to "emoji", 9 to "bitfield"))
            (d[f]?.firstOrNull() as? Long)?.let { o.put(n, if (f == 3) it != 0L else it) }
        val pl = p.payload ?: ByteArray(0)
        if (port == PORT_ADMIN) return o.put("payload_sha256", sha256(pl)).put("payload_len", pl.size)   // session passkey, keys
        o.put("payload", b64(pl))
        PORT_SCHEMA[port]?.let { s -> runCatching { decode(pl, s) }.getOrNull()?.let { o.put("decoded", it) } }
        return o
    }

    /** A fix in time: from the radio's own Position or the phone's GNSS. */
    data class Fix(val lat: Double, val lon: Double, val accM: Double?, val atMs: Long, val src: String)

    /** Position payload -> fix, timed by its own time field when set (radio clock) else [rxMs]. Null with no lat/lon. */
    fun positionFix(payload: ByteArray, rxMs: Long): Fix? = runCatching {
        val m = Pb.read(payload)
        val lat = (m[1]?.firstOrNull() as? Long)?.toInt() ?: return null
        val lon = (m[2]?.firstOrNull() as? Long)?.toInt() ?: return null
        if (lat == 0 && lon == 0) return null
        val t = (m[4]?.firstOrNull() as? Long)?.takeIf { it > 0 }?.times(1000) ?: rxMs
        Fix(lat * 1e-7, lon * 1e-7, null, t, "radio")
    }.getOrNull()

    const val FIX_FRESH_MS = 15_000L

    /** §8: the radio's fix if under 15 s old, else the phone's, else no_fix with the last known fix and its age. */
    fun gps(radio: Fix?, phone: Fix?, nowMs: Long): JSONObject {
        fun j(f: Fix) = JSONObject().put("lat", f.lat).put("lon", f.lon).put("acc_m", f.accM ?: JSONObject.NULL)
            .put("age_s", (nowMs - f.atMs) / 1000).put("src", f.src)
        val fresh = listOfNotNull(radio, phone).firstOrNull { nowMs - it.atMs in 0..FIX_FRESH_MS }
        if (fresh != null) return JSONObject().put("fix", j(fresh))
        val last = listOfNotNull(radio, phone).maxByOrNull { it.atMs }
        return JSONObject().put("no_fix", true).put("last_fix", last?.let(::j) ?: JSONObject.NULL)
            .put("last_fix_age_s", last?.let { (nowMs - it.atMs) / 1000 } ?: JSONObject.NULL)
    }

    /** Frame fields for the record (raw bytes unless the frame can hold secrets). */
    fun frameJson(f: Frame): JSONObject {
        val o = JSONObject().put("variant", f.variant).put("kind", f.kind)
        f.id?.let { o.put("frame_id", it) }
        val secret = f.variant in SECRET_VARIANTS || f.packet?.port == PORT_ADMIN
        if (secret) o.put("redacted", true).put("raw_sha256", sha256(f.raw)).put("raw_len", f.raw.size)
        else o.put("raw", b64(f.raw))
        when (val b = f.body) {
            is ByteArray -> when {
                f.variant == 2 -> o.put("packet", packetJson(f.packet!!))
                f.variant in SECRET_VARIANTS -> Pb.read(b).keys.firstOrNull()?.let { o.put("section", it) }
                else -> o.put(f.kind, runCatching { decode(b, VARIANT_SCHEMA[f.variant] ?: S("0 _ v")) }.getOrElse { JSONObject() })
            }
            is Long -> o.put(f.kind, if (f.variant == 8) b != 0L else b)
        }
        return o
    }
}
