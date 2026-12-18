package network.hone.app.data

import org.json.JSONObject

/** One-time codes for linking a computer (rust/hone-node/src/device_link.rs). Blocking; run on Dispatchers.IO. */
object DeviceLink {
    const val CODE_LEN = 8
    private val SEAT_KEY = Regex("[0-9a-f]{64}")

    /** `rolesOpen`: the chain lets a linked computer store data or do AI work too (LINKED_DEVICE_ROLES_EPOCH),
     *  for `roleStake` set aside per job. Off until then. */
    data class Ask(val seat: String, val approved: Boolean, val stake: Long, val rolesOpen: Boolean = false, val roleStake: Long = 0)

    /** Jobs a linked computer can do: chain role to the words shown. "miner" is the chain's name for AI work. */
    val JOBS = listOf("clock" to "Timekeeper (clock)", "storage" to "Storage", "miner" to "AI work")

    fun clean(code: String) = code.filter { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' }.uppercase()

    /** The start of the device key, in fours. The computer shows the same. 64 bits: too many to make a lookalike. */
    fun check(seat: String) = seat.substringAfter('@').take(16).chunked(4).joinToString(" ")

    /** The computer waiting under `code`, for this account only. Throws with words to show. */
    fun find(account: String, code: String): Ask {
        val (status, body) = ChainHttp.getWithCode("/api/device/link/$account/${clean(code)}") ?: error("No HONE node reachable")
        if (status == 429) error("Too many wrong codes. Wait ten minutes and try again.")
        if (status == 404 || body == null) error("No computer is waiting with that code. Check it, or get a new one on the computer: a code lasts ten minutes.")
        return read(account, body)
    }

    /** What is signed is built from this answer, so a seat of anyone else, or a missing amount, is refused. */
    fun read(account: String, body: String): Ask {
        val o = JSONObject(body)
        val seat = o.getString("seat")
        val open = o.optBoolean("roles_open", false)
        val ask = Ask(seat, o.getBoolean("approved"), o.getLong("stake"), open, if (open) o.optLong("role_stake", 0) else 0)
        require(!open || ask.roleStake > 0) { "The network gave no amount to set aside. Try again." }
        require(seat.startsWith("$account@") && SEAT_KEY.matches(seat.removePrefix("$account@"))) { "That computer asked for another account" }
        require(ask.approved || ask.stake > 0) { "The network gave no amount to set aside. Try again." }
        return ask
    }
}
