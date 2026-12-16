package network.hone.app.dist

import android.content.Context
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.runtime.Composable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import network.hone.app.data.ChainHttp
import network.hone.app.data.NodeRepository
import network.hone.app.data.NodeSnapshot

/**
 * Store build (Google Play, later the App Store). Store plan section 7: no on-phone node or miner library, no paid
 * AI work on the phone, no self-updater or install-packages permissions (the store updates the app), no invite
 * rewards. The phone records and signs readings and talks to public HONE nodes only. A build check
 * (checkStoreApk in app/build.gradle.kts) fails any store APK that still carries those parts.
 */
object Dist {
    const val STORE = true
    fun nodeRepository(ctx: Context): NodeRepository = PublicNodeRepository
    @Composable fun UpdateBanner() {}
    val updateSettings: (@Composable ColumnScope.() -> Unit)? = null
    val storageSettings: (@Composable ColumnScope.() -> Unit)? = null
    /** No node on the phone and no node wording: a read-only view of the public network instead. */
    const val NODE_LABEL = "Network"
    @Composable fun NodeTab() = network.hone.app.ui.screens.NetworkScreen()
    /** Foreground service base type: connected device (the radio, Flipper and camera links). No special use. */
    const val FGS_BASE = android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
}

/** Chain state from the public nodes: no node runs on the phone, so start and stop do nothing. */
private object PublicNodeRepository : NodeRepository {
    override fun observe(): Flow<NodeSnapshot> = flow {
        while (true) {
            val epoch = ChainHttp.get("/api/node/info")?.let { b -> runCatching { org.json.JSONObject(b).getLong("epoch").toULong() }.getOrNull() }
            emit(NodeSnapshot(running = false, statusText = "Uses public HONE nodes", epoch = epoch, balanceHunits = null,
                peers = 0, isMiner = false, isClock = false))
            delay(30_000)
        }
    }.flowOn(Dispatchers.IO)
    override suspend fun start(isMiner: Boolean, isClock: Boolean) {}
    override suspend fun stop() {}
    override suspend fun balanceOf(account: String): ULong =
        kotlinx.coroutines.withContext(Dispatchers.IO) { ChainHttp.balanceHunits(account) ?: 0UL }
}
