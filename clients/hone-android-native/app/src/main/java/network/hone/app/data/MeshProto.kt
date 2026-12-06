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
    const val PORT_ROUTING = 5
    const val PORT_POSITION = 3
    const val PORT_NODEINFO = 4
    const val PORT_TEXT = 1
    const val PORT_TRACEROUTE = 70
    const val PORT_HONE = 256
    const val PORT_MESH_BEACON = 37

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
    /** 05a enum Routing.Error. */
    val ROUTING_ERRORS = mapOf(0 to "NONE", 1 to "NO_ROUTE", 2 to "GOT_NAK", 3 to "TIMEOUT", 4 to "NO_INTERFACE", 5 to "MAX_RETRANSMIT",
        6 to "NO_CHANNEL", 7 to "TOO_LARGE", 8 to "NO_RESPONSE", 9 to "DUTY_CYCLE_LIMIT", 32 to "BAD_REQUEST", 33 to "NOT_AUTHORIZED",
        34 to "PKI_FAILED", 35 to "PKI_UNKNOWN_PUBKEY", 36 to "ADMIN_BAD_SESSION_KEY", 37 to "ADMIN_PUBLIC_KEY_UNAUTHORIZED",
        38 to "RATE_LIMIT_EXCEEDED", 39 to "PKI_SEND_FAIL_PUBLIC_KEY")
    const val CFG_DEVICE = 1; const val CFG_POSITION = 2; const val CFG_LORA = 6; const val CFG_SECURITY = 8

    val VARIANTS = mapOf(2 to "packet", 3 to "my_info", 4 to "node_info", 5 to "config", 6 to "log_record",
        7 to "config_complete", 8 to "rebooted", 9 to "module_config", 10 to "channel", 11 to "queue_status",
        12 to "xmodem", 13 to "metadata", 14 to "mqtt_proxy", 15 to "file_info", 16 to "client_notification",
        17 to "device_ui_config", 18 to "lockdown_status", 19 to "region_presets", 21 to "display_frame", 22 to "display_palette")

    fun nodeId(num: Long): String = "!%08x".format(num and 0xFFFFFFFFL)
    fun b64(b: ByteArray): String = Base64.getEncoder().encodeToString(b)
    fun sha256(b: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(b).joinToString("") { "%02x".format(it) }

    // ── ToRadio (§2) ─────────────────────────────────────────────────────────────────────────
    fun wantConfig(nonce: Long): ByteArray = Pb.W().uAlways(3, nonce and 0xFFFFFFFFL).toBytes()
    fun heartbeat(nonce: Long): ByteArray = Pb.W().msg(7, Pb.W().u(1, nonce and 0xFFFFFFFFL)).toBytes()
    fun disconnect(): ByteArray = Pb.W().uAlways(4, 1).toBytes()

    const val MAX_PAYLOAD = 233   // 05a Constants DATA_PAYLOAD_LEN
    const val PRIORITY_BACKGROUND = 10

    /**
     * ToRadio{packet} (spec 05 §5): from = 0 (the radio fills it), our session-unique [id], [hopLimit] from the radio's
     * lora.hop_limit. Refuses payloads over 233 bytes rather than splitting them.
     */
    fun meshPacket(to: Long, port: Int, payload: ByteArray, id: Long, hopLimit: Int, wantAck: Boolean = false,
                   wantResponse: Boolean = false, channel: Int = 0, priority: Int = 0): ByteArray {
        require(payload.size <= MAX_PAYLOAD) { "payload ${payload.size} bytes, over $MAX_PAYLOAD" }
        val data = Pb.W().u(1, port.toLong()).apply { if (payload.isNotEmpty()) bytes(2, payload) }.b(3, wantResponse)
        val pkt = Pb.W().fx32(2, to and 0xFFFFFFFFL).u(3, channel.toLong()).msg(4, data).fx32(6, id and 0xFFFFFFFFL)
            .u(9, hopLimit.toLong()).b(10, wantAck).u(11, priority.toLong())
        return Pb.W().msg(1, pkt).toBytes()
    }

    /** AdminMessage builders (05a A5); [admin] adds the session passkey (field 101) when one is held. */
    object Admin {
        fun getOwner() = Pb.W().uAlways(3, 1).toBytes()
        fun setTimeOnly(unixS: Long) = Pb.W().fx32(43, unixS and 0xFFFFFFFFL).toBytes()
        fun beginEdit() = Pb.W().uAlways(64, 1).toBytes()
        fun commitEdit() = Pb.W().uAlways(65, 1).toBytes()
        fun setConfig(section: Int, body: ByteArray) = Pb.W().msg(34, Pb.W().bytes(section, body)).toBytes()
        fun setModuleConfig(section: Int, body: ByteArray) = Pb.W().msg(35, Pb.W().bytes(section, body)).toBytes()
        fun setChannel(channel: ByteArray) = Pb.W().bytes(33, channel).toBytes()
        /** get_config_request / get_module_config_request take the oneof field number minus 1; channels index + 1 (spec 08 §17). */
        fun getConfig(type: Long) = Pb.W().uAlways(5, type).toBytes()
        fun getModuleConfig(type: Long) = Pb.W().uAlways(7, type).toBytes()
        fun getChannel(indexPlusOne: Long) = Pb.W().uAlways(1, indexPlusOne).toBytes()
        fun withPasskey(admin: ByteArray, passkey: ByteArray?) = if (passkey == null) admin else admin + Pb.W().bytes(101, passkey).toBytes()
    }

    /** §3 step 4: ADMIN get_owner_request to the radio itself, want_response, hop_limit 0, no ack (spec 06 §5). */
    fun getOwner(ownNode: Long, packetId: Long): ByteArray =
        meshPacket(ownNode, PORT_ADMIN, Admin.getOwner(), packetId, hopLimit = 0, wantResponse = true)

    /** [msg] with the varint fields in [set] replaced (others byte-for-byte unchanged), e.g. lora region and preset. */
    fun withFields(msg: ByteArray, set: Map<Int, Long>): ByteArray =
        strip(msg, emptyList(), set.keys) + set.entries.fold(Pb.W()) { w, (f, v) -> w.uAlways(f, v) }.toBytes()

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
    private val SOIL = S("1 soil_ph f,2 ph f,3 electrical_conductivity f,4 salinity f,5 nitrogen f,6 phosphorus f,7 potassium f," +
        "8 dissolved_oxygen f,9 orp f,10 chemical_oxygen_demand f,11 turbidity f,12 nitrate f,13 ammonium f," +
        "14 biochemical_oxygen_demand f,15 solar_irradiance f")
    private val POWER = S((1..8).joinToString(",") { "${2 * it - 1} ch${it}_voltage f,${2 * it} ch${it}_current f" })
    private val AIR = S("1 pm10_standard v,2 pm25_standard v,3 pm100_standard v,4 pm10_environmental v,5 pm25_environmental v," +
        "6 pm100_environmental v,7 particles_03um v,8 particles_05um v,9 particles_10um v,10 particles_25um v,11 particles_50um v," +
        "12 particles_100um v,13 co2 v,14 co2_temperature f,15 co2_humidity f,16 form_formaldehyde f,17 form_humidity f," +
        "18 form_temperature f,19 pm40_standard v,20 particles_40um v,21 pm_temperature f,22 pm_humidity f,23 pm_voc_idx f," +
        "24 pm_nox_idx f,25 particles_tps f,26 pm_status_flags v")
    private val TRAFFIC = S("1 packets_inspected v,2 position_dedup_drops v,3 nodeinfo_cache_hits v,4 rate_limit_drops v," +
        "5 unknown_packet_drops v,6 hop_exhausted_packets v,7 router_hops_preserved v")
    private val HEALTH = S("1 heart_bpm v,2 spO2 v,3 temperature f")
    private val HOST = S("1 uptime_seconds v,2 freemem_bytes u64,3 diskfree1_bytes u64,4 diskfree2_bytes u64,5 diskfree3_bytes u64," +
        "6 load1 v,7 load5 v,8 load15 v,9 user_string str")
    private val TELEMETRY = S("1 time x,2 device_metrics m:DEVICE_METRICS,3 environment_metrics m:ENV,4 air_quality_metrics m:AIR," +
        "5 power_metrics m:POWER,6 local_stats m:LOCAL_STATS,7 health_metrics m:HEALTH,8 host_metrics m:HOST," +
        "9 traffic_management_stats m:TRAFFIC,11 soil_water_metrics m:SOIL")
    private val WAYPOINT = S("1 id v,2 latitude_i sx,3 longitude_i sx,4 expire v,5 locked_to v,6 name str,7 description str,8 icon x," +
        "9 geofence_radius v,10 bounding_box ?,11 notify_on_enter b,12 notify_on_exit b,13 notify_favorites_only b")
    private val KEY_VERIFICATION = S("1 nonce u64,2 hash1 by,3 hash2 by")
    private val REMOTE_SHELL = S("1 op v,2 session_id v,3 seq v,4 ack_seq v,5 payload by,6 cols v,7 rows v")
    private val SFPP = S("1 sfpp_message_type v,2 message_hash by,3 commit_hash by,4 root_hash by,5 message by,6 encapsulated_id v," +
        "7 encapsulated_to v,8 encapsulated_from v,9 encapsulated_rxtime v,10 chain_count v")
    private val STATUS_MESSAGE = S("1 status str")
    private val CHANNEL_SETTINGS = S("1 channel_num v,2 psk by,3 name str,4 id x,5 uplink_enabled b,6 downlink_enabled b," +
        "7 module_settings ?,8 use_aead b")
    private val MESH_BEACON = S("1 message str,2 offer_channel m:CHANNEL_SETTINGS,3 offer_region v,4 offer_preset v,5 offer_frequency_slot v")
    private val SF_STATS = S("1 messages_total v,2 messages_saved v,3 messages_max v,4 up_time v,5 requests v,6 requests_history v," +
        "7 heartbeat b,8 return_max v,9 return_window v")
    private val SF_HISTORY = S("1 history_messages v,2 window v,3 last_request v")
    private val SF_HEARTBEAT = S("1 period v,2 secondary v")
    private val STORE_FORWARD = S("1 rr v,2 stats m:SF_STATS,3 history m:SF_HISTORY,4 heartbeat m:SF_HEARTBEAT,5 text by,6 original_id v")
    private val NEIGHBOR = S("1 node_id v,2 snr f,3 last_rx_time x,4 node_broadcast_interval_secs v")
    private val NEIGHBOR_INFO = S("1 node_id v,2 last_sent_by_id v,3 node_broadcast_interval_secs v,4 neighbors m:NEIGHBOR")
    private val MAP_REPORT = S("1 long_name str,2 short_name str,3 role v,4 hw_model v,5 firmware_version str,6 region v," +
        "7 modem_preset v,8 has_default_channel b,9 latitude_i sx,10 longitude_i sx,11 altitude i,12 position_precision v," +
        "13 num_online_local_nodes v,14 has_opted_report_location b")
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
    /** Hone readings on PRIVATE_APP (256): HoneMsg v2 (memory hone-mesh-packet, v2.1). */
    private val HONE_MSG = S("1 ver v,2 sensor_id str,3 owner str,4 sensor_type str,5 reading_count v,6 batch by,7 value f,8 sig by," +
        "9 kind v,14 status str,15 acked_seq v")
    private val SCHEMAS = mapOf("ROUTE" to ROUTE, "DEVICE_METRICS" to DEVICE_METRICS, "ENV" to ENV, "LOCAL_STATS" to LOCAL_STATS,
        "USER" to USER, "POSITION" to POSITION, "AIR" to AIR, "POWER" to POWER, "HEALTH" to HEALTH, "HOST" to HOST,
        "TRAFFIC" to TRAFFIC, "SOIL" to SOIL, "CHANNEL_SETTINGS" to CHANNEL_SETTINGS, "SF_STATS" to SF_STATS,
        "SF_HISTORY" to SF_HISTORY, "SF_HEARTBEAT" to SF_HEARTBEAT, "NEIGHBOR" to NEIGHBOR)

    /** Port -> payload schema (spec 06 §1). Ports not listed are kept raw only; raw bytes are always kept too. */
    private val PORT_SCHEMA = mapOf(3 to POSITION, 4 to USER, 5 to ROUTING, 8 to WAYPOINT, 12 to KEY_VERIFICATION,
        13 to REMOTE_SHELL, 34 to PAXCOUNT, 35 to SFPP, 36 to STATUS_MESSAGE, 37 to MESH_BEACON, 65 to STORE_FORWARD,
        67 to TELEMETRY, 70 to ROUTE, 71 to NEIGHBOR_INFO, 73 to MAP_REPORT, PORT_HONE to HONE_MSG)
    /** Ports whose payload is plain UTF-8 text (spec 06 §1). */
    val TEXT_PORTS = setOf(1, 10, 11, 66)
    private val VARIANT_SCHEMA = mapOf(3 to MY_INFO, 4 to NODE_INFO, 6 to LOG, 11 to QUEUE, 13 to METADATA, 15 to FILE_INFO)

    private fun scalar(t: String, v: Long): Any = when (t) {
        "i" -> v.toInt()
        "s" -> ((v ushr 1) xor -(v and 1)).toInt()
        "b" -> v != 0L
        "f" -> java.lang.Float.intBitsToFloat(v.toInt()).toDouble()
        "sx" -> v.toInt()
        "u64" -> v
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
        val requestId get() = data?.get(6)?.firstOrNull() as? Long
        /** §4: hops only when hop_start >= hop_limit and (hop_start != 0 or the sender set Data.bitfield). */
        val hops: Long? get() = if (hopStart >= hopLimit && (hopStart != 0L || data?.containsKey(9) == true)) hopStart - hopLimit else null
        /** Spec 06 §3: stored history the radio replays has transport LoRa (field 21 = 1) and no rx_rssi, whenever it arrives. */
        val isReplay: Boolean get() = l(21) == 1L && (rxRssi ?: 0) == 0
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
        val pl = (p.payload ?: ByteArray(0)).let { if (port == PORT_MESH_BEACON) runCatching { strip(it, listOf(2), setOf(2)) }.getOrDefault(ByteArray(0)) else it }
        if (port == PORT_ADMIN) {   // spec 06 §4: passkeys, whole channels and configs: hash, length and admin variant only
            o.put("payload_sha256", sha256(pl)).put("payload_len", pl.size)
            runCatching { Pb.read(pl).keys.firstOrNull { it != 101 } }.getOrNull()?.let { o.put("admin_variant", it) }
            return o
        }
        o.put("payload", b64(pl))
        if (port in TEXT_PORTS) o.put("text", pl.toString(Charsets.UTF_8))
        PORT_SCHEMA[port]?.let { s -> runCatching { decode(pl, s) }.getOrNull()?.let { o.put("decoded", it) } }
        if (port == PORT_HONE) honeReading(pl)?.let { o.put("hone", JSONObject().put("sensor_id", it.sensorId).put("batch_hash", it.batchHash)
            .put("reading_count", it.count).put("kind", it.kind).put("signed", it.sig != null)) }
        return o
    }

    /**
     * A fix in time: from the radio's own Position or the phone's GNSS. [fixed] = a set position, never a fresh fix;
     * [ageUnknown] = the position had no time of its own (spec 06 §6).
     */
    data class Fix(val lat: Double, val lon: Double, val accM: Double?, val atMs: Long, val src: String,
                   val fixed: Boolean = false, val ageUnknown: Boolean = false)

    /**
     * Position -> fix (spec 06 §6). Position.time is satellite time: no clock offset applied. location_source 1 (manual) or
     * a radio with a fixed position gives a fixed position. No time: phone receive time for a live packet, age marked
     * unknown; a replay with no time gives nothing fresh (atMs 0). Null with no lat/lon.
     */
    fun positionFix(payload: ByteArray, rxMs: Long, replay: Boolean = false, fixedConfig: Boolean = false): Fix? = runCatching {
        val m = Pb.read(payload)
        val lat = (m[1]?.firstOrNull() as? Long)?.toInt() ?: return null
        val lon = (m[2]?.firstOrNull() as? Long)?.toInt() ?: return null
        if (lat == 0 && lon == 0) return null
        val src = (m[5]?.firstOrNull() as? Long) ?: 0L
        val t = (m[4]?.firstOrNull() as? Long)?.takeIf { it > 0 }?.times(1000)
        val fixed = src == 1L || fixedConfig
        // spec 07 §14: only 2 (internal) and 3 (external GPS) are a GPS fix; 0 is "unknown", never fresh
        val label = when { fixed -> "fixed"; src == 2L || src == 3L -> "radio"; else -> "unknown" }
        Fix(lat * 1e-7, lon * 1e-7, null, t ?: if (replay) 0L else rxMs, label,
            fixed = fixed, ageUnknown = t == null)
    }.getOrNull()

    const val FIX_FRESH_MS = 15_000L

    /** §8: the radio's fix if under 15 s old, else the phone's, else no_fix with the last known fix and its age. */
    fun gps(radio: Fix?, phone: Fix?, nowMs: Long): JSONObject {
        fun j(f: Fix) = JSONObject().put("lat", f.lat).put("lon", f.lon).put("acc_m", f.accM ?: JSONObject.NULL)
            .put("age_s", if (f.atMs > 0) (nowMs - f.atMs) / 1000 else JSONObject.NULL).put("src", f.src)
            .apply { if (f.ageUnknown) put("age_upper_bound_unknown", true) }
        val fresh = listOfNotNull(radio, phone).firstOrNull { !it.fixed && it.src != "unknown" && it.atMs > 0 && nowMs - it.atMs in 0..FIX_FRESH_MS }
        if (fresh != null) return JSONObject().put("fix", j(fresh))
        val last = listOfNotNull(radio, phone).maxByOrNull { it.atMs }
        return JSONObject().put("no_fix", true).put("last_fix", last?.let(::j) ?: JSONObject.NULL)
            .put("last_fix_age_s", last?.takeIf { it.atMs > 0 }?.let { (nowMs - it.atMs) / 1000 } ?: JSONObject.NULL)
    }

    // ── Secrets (spec 06 §4): strip these fields, keep the rest of the frame raw ─────────────
    /** (FromRadio variant, section field) -> fields to strip inside that section, with their names. */
    private val STRIP: Map<Pair<Int, Int>, Map<Int, String>> = mapOf(
        (5 to 4) to mapOf(3 to "wifi_ssid", 4 to "wifi_psk"),
        (5 to 7) to mapOf(3 to "fixed_pin"),
        (5 to 8) to mapOf(2 to "private_key", 3 to "admin_key"),
        (9 to 1) to mapOf(2 to "address", 3 to "username", 4 to "password", 8 to "root"),
        (10 to 2) to mapOf(2 to "psk"),
    )

    /** One field's place in a message: number, wire type, and the bytes of its tag+value. */
    private class Field(val num: Int, val wt: Int, val start: Int, val valueStart: Int, val end: Int)

    private fun fields(b: ByteArray): List<Field> {
        val out = ArrayList<Field>(); var i = 0
        fun vr(): Long { var s = 0; var r = 0L; while (true) { val x = b[i++].toInt() and 0xFF; r = r or ((x and 0x7F).toLong() shl s); if (x < 0x80) return r; s += 7 } }
        while (i < b.size) {
            val start = i; val t = vr(); val wt = (t and 7).toInt()
            val vs = i
            when (wt) { 0 -> vr(); 1 -> i += 8; 5 -> i += 4; 2 -> { val n = vr().toInt(); i += n }; else -> error("wire type $wt") }
            if (i > b.size) error("truncated")
            out.add(Field((t ushr 3).toInt(), wt, start, vs, i))
        }
        return out
    }

    /** [b] with [drop] removed from the message at [path] (a chain of length-delimited field numbers). Other bytes unchanged. */
    fun strip(b: ByteArray, path: List<Int>, drop: Set<Int>, found: MutableSet<Int> = HashSet()): ByteArray {
        val o = java.io.ByteArrayOutputStream()
        for (f in fields(b)) {
            if (path.isEmpty() && f.num in drop) { found.add(f.num); continue }
            if (path.isNotEmpty() && f.num == path[0] && f.wt == 2) {
                var j = f.valueStart; while (b[j].toInt() and 0x80 != 0) j++; j++   // past the length varint
                val inner = strip(b.copyOfRange(j, f.end), path.drop(1), drop, found)
                o.write(b, f.start, f.valueStart - f.start)
                o.write(Pb.W().varint(inner.size.toLong()).toBytes()); o.write(inner)
            } else o.write(b, f.start, f.end - f.start)
        }
        return o.toByteArray()
    }

    /** [b] with the message at [path] (length-delimited field numbers) replaced by [fn] of it. Other bytes unchanged. */
    fun rewrite(b: ByteArray, path: List<Int>, fn: (ByteArray) -> ByteArray): ByteArray {
        if (path.isEmpty()) return fn(b)
        val o = java.io.ByteArrayOutputStream()
        for (f in fields(b)) {
            if (f.num == path[0] && f.wt == 2) {
                var j = f.valueStart; while (b[j].toInt() and 0x80 != 0) j++; j++
                val inner = rewrite(b.copyOfRange(j, f.end), path.drop(1), fn)
                o.write(b, f.start, f.valueStart - f.start)
                o.write(Pb.W().varint(inner.size.toLong()).toBytes()); o.write(inner)
            } else o.write(b, f.start, f.end - f.start)
        }
        return o.toByteArray()
    }

    /**
     * [b] with each field passed through [fn] (number, wire type, value: Long for varint/fixed, ByteArray for
     * length-delimited); a returned value is written back with the same number and wire type, null drops the field.
     * Packed repeated scalars arrive as one ByteArray. Field order is kept.
     */
    fun editFields(b: ByteArray, fn: (Int, Int, Any) -> Any?): ByteArray {
        val o = java.io.ByteArrayOutputStream()
        fun vw(x0: Long) { var x = x0; while (true) { if (x and 0x7F.inv().toLong() == 0L) { o.write(x.toInt()); return }; o.write(((x and 0x7F) or 0x80).toInt()); x = x ushr 7 } }
        for ((num, list) in typedOrdered(b)) for ((wt, v) in list) {
            val r = fn(num, wt, v) ?: continue
            vw(((num shl 3) or wt).toLong())
            when (wt) {
                0 -> vw(r as Long)
                1, 5 -> for (k in 0 until (if (wt == 1) 8 else 4)) o.write((((r as Long) ushr (8 * k)) and 0xFF).toInt())
                else -> { val bb = r as ByteArray; vw(bb.size.toLong()); o.write(bb) }
            }
        }
        return o.toByteArray()
    }

    /** Fields in wire order (each as its own entry), for [editFields]. */
    private fun typedOrdered(b: ByteArray): List<Pair<Int, List<Pair<Int, Any>>>> =
        fields(b).map { f -> f.num to (typed(b.copyOfRange(f.start, f.end))[f.num] ?: emptyList()) }

    /** Fields [frameJson] strips for a settings key ("config:4", "module:1", "channel:0"): (path inside the value, names). */
    fun secretsOf(key: String): Pair<List<Int>, Map<Int, String>> {
        val (kind, n) = key.split(":").let { it[0] to it[1].toInt() }
        return when (kind) {
            "config" -> emptyList<Int>() to (STRIP[5 to n] ?: emptyMap())
            "module" -> emptyList<Int>() to (STRIP[9 to n] ?: emptyMap())
            else -> listOf(2) to (STRIP[10 to 2] ?: emptyMap())
        }
    }

    /** Frame fields for the record: raw bytes, secret fields stripped (config, module config, channel), ADMIN by hash only. */
    fun frameJson(f: Frame): JSONObject {
        val o = JSONObject().put("variant", f.variant).put("kind", f.kind)
        f.id?.let { o.put("frame_id", it) }
        // config / module config: the oneof section; channel: its settings (field 2) hold the psk
        val section = (f.body as? ByteArray)?.let { b -> when (f.variant) {
            5, 9 -> runCatching { fields(b).firstOrNull()?.num }.getOrNull()
            10 -> 2
            else -> null
        } }
        val beacon = f.packet?.port == PORT_MESH_BEACON   // spec 07 §13: offer_channel (2) psk (2) never recorded
        val rule = if (beacon) mapOf(2 to "offer_channel.psk") else section?.let { STRIP[f.variant to it] }
        val path = if (beacon) listOf(2, 4, 2, 2) else listOf(f.variant, section ?: 0)
        when {
            f.packet?.port == PORT_ADMIN -> o.put("redacted", true).put("raw_sha256", sha256(f.raw)).put("raw_len", f.raw.size)
            rule != null -> {
                val found = HashSet<Int>()
                val kept = runCatching { strip(f.raw, path, rule.keys, found) }.getOrNull()
                if (kept == null) o.put("redacted", true).put("raw_sha256", sha256(f.raw)).put("raw_len", f.raw.size)
                else {
                    o.put("raw", b64(kept))
                    if (found.isNotEmpty()) o.put("stripped", JSONArray(found.sorted().map { rule[it] })).put("orig_sha256", sha256(f.raw))
                }
            }
            else -> o.put("raw", b64(f.raw))
        }
        if (f.variant == 5 || f.variant == 9) section?.let { o.put("section", it) }
        when (val b = f.body) {
            is ByteArray -> when {
                f.variant == 2 -> o.put("packet", packetJson(f.packet!!))
                f.variant in setOf(5, 9, 10) -> {}
                else -> o.put(f.kind, runCatching { decode(b, VARIANT_SCHEMA[f.variant] ?: S("0 _ v")) }.getOrElse { JSONObject() })
            }
            is Long -> o.put(f.kind, if (f.variant == 8) b != 0L else b)
        }
        return o
    }

    // ── Hone readings over the mesh (port 256, HoneMsg v2) ──────────────────────────────────
    class HoneReading(val sensorId: String, val owner: String, val sensorType: String, val count: Long, val batch: ByteArray,
                      val sig: ByteArray?, val kind: Long) {
        /** batch_hash = sha256 hex of field 6's exact bytes (not sent: recomputed). */
        val batchHash: String get() = sha256(batch)
    }

    /** A kind-0 reading with its signature, or null (acks, info, or not HoneMsg v2). Defaults: sensor_type "sampled". */
    fun honeReading(payload: ByteArray): HoneReading? = runCatching {
        val m = Pb.read(payload)
        fun str(f: Int) = (m[f]?.firstOrNull() as? ByteArray)?.toString(Charsets.UTF_8)
        if ((m[1]?.firstOrNull() as? Long) != 2L) return null
        HoneReading(str(2) ?: return null, str(3) ?: "", str(4) ?: "sampled", (m[5]?.firstOrNull() as? Long) ?: 0L,
            (m[6]?.firstOrNull() as? ByteArray) ?: ByteArray(0), m[8]?.firstOrNull() as? ByteArray, (m[9]?.firstOrNull() as? Long) ?: 0L)
    }.getOrNull()

    /** The card's Ed25519 signature over the SENSOR_DATA_COMMIT message, checked against its enrolled device key. */
    fun honeVerify(r: HoneReading, devicePubkey: ByteArray, chainId: String = "hone"): Boolean {
        val sig = r.sig ?: return false
        val msg = SensorWire.sensorDataCommit(chainId, SensorReadingBatch(r.sensorId, r.owner, r.batchHash, r.count, r.sensorType))
        return FlipperFrames.verify(devicePubkey, msg.toByteArray(), sig)
    }

    // ── Settings read-back (spec 08 §18, 09 §22): decoded values, field by field, never bytes ──
    /**
     * Fields of [sent] whose value in [back] differs, as (top-level field, "path sent x got y"). Missing = zero value;
     * nested messages compared recursively; repeated as ordered lists; a repeated scalar may come packed, unpacked or
     * mixed on either side (varint, fixed32, fixed64), joined in order; fields not sent are not compared.
     */
    fun diffFields(sent: ByteArray, back: ByteArray): List<Pair<Int, String>> {
        val out = ArrayList<Pair<Int, String>>()
        diffMsg(typed(sent), typed(back), "", -1, out)
        return out
    }

    /** field -> (wire type, value): Long for varint / fixed32 / fixed64, ByteArray for length-delimited. */
    private fun typed(b: ByteArray): Map<Int, List<Pair<Int, Any>>> {
        val m = LinkedHashMap<Int, MutableList<Pair<Int, Any>>>()
        for (f in fields(b)) {
            val v: Any = when (f.wt) {
                0 -> { var s = 0; var r = 0L; var i = f.valueStart; while (true) { val x = b[i++].toInt() and 0xFF; r = r or ((x and 0x7F).toLong() shl s); if (x < 0x80) break; s += 7 }; r }
                1, 5 -> { var r = 0L; for (k in 0 until (if (f.wt == 1) 8 else 4)) r = r or ((b[f.valueStart + k].toLong() and 0xFF) shl (8 * k)); r }
                else -> { var j = f.valueStart; while (b[j].toInt() and 0x80 != 0) j++; b.copyOfRange(j + 1, f.end) }
            }
            m.getOrPut(f.num) { ArrayList() } += f.wt to v
        }
        return m
    }

    private fun msgOrNull(b: ByteArray): Map<Int, List<Pair<Int, Any>>>? =
        runCatching { if (b.isNotEmpty() && fields(b).isEmpty()) null else typed(b) }.getOrNull()

    /** A packed blob as scalars of wire type [wt]. */
    private fun unpackWire(b: ByteArray, wt: Int): List<Long> {
        val out = ArrayList<Long>(); var i = 0
        if (wt == 0) while (i < b.size) {
            var s = 0; var r = 0L
            while (true) { val x = b[i++].toInt() and 0xFF; r = r or ((x and 0x7F).toLong() shl s); if (x < 0x80) break; s += 7 }
            out += r
        } else { val n = if (wt == 1) 8 else 4
            while (i + n <= b.size) { var r = 0L; for (k in 0 until n) r = r or ((b[i + k].toLong() and 0xFF) shl (8 * k)); out += r; i += n } }
        return out
    }

    private fun isZero(v: Any): Boolean = v == 0L || (v is ByteArray && (v.isEmpty() || msgOrNull(v)?.values?.all { l -> l.all { isZero(it.second) } } == true))

    private fun show(v: Any?): String = when (v) {
        null -> "nothing"; is ByteArray -> runCatching { v.toString(Charsets.UTF_8).takeIf { s -> s.all { it.code in 32..126 } } }.getOrNull()
            ?.let { "\"$it\"" } ?: "${v.size} bytes"
        else -> v.toString()
    }

    private fun diffMsg(sent: Map<Int, List<Pair<Int, Any>>>, back: Map<Int, List<Pair<Int, Any>>>, path: String, top: Int,
                        out: MutableList<Pair<Int, String>>) {
        for ((f, s0) in sent) {
            val t = if (top < 0) f else top
            val b0 = back[f] ?: emptyList()
            // a scalar wire type on either side: the field is a repeated (or single) scalar; expand packed blobs
            val wt = (s0 + b0).firstOrNull { it.first != 2 }?.first
            val sv: List<Any> = if (wt == null) s0.map { it.second } else s0.flatMap { (w, v) -> if (w == 2) unpackWire(v as ByteArray, wt) else listOf(v) }
            val bv: List<Any> = if (wt == null) b0.map { it.second } else b0.flatMap { (w, v) -> if (w == 2) unpackWire(v as ByteArray, wt) else listOf(v) }
            if (bv.isEmpty()) { if (!sv.all(::isZero)) out += t to "$path$f sent ${show(sv.singleOrNull() ?: sv)} got nothing"; continue }
            if (sv.size != bv.size) { out += t to "$path$f sent ${sv.size} values got ${bv.size}"; continue }
            for (i in sv.indices) {
                val x = sv[i]; val y = bv[i]
                if (x is ByteArray && y is ByteArray) {
                    if (x.contentEquals(y)) continue
                    val mx = msgOrNull(x); val my = msgOrNull(y)
                    if (mx != null && my != null) diffMsg(mx, my, "$path$f.", t, out) else out += t to "$path$f sent ${show(x)} got ${show(y)}"
                } else if (x != y) out += t to "$path$f sent ${show(x)} got ${show(y)}"
            }
        }
    }
}
