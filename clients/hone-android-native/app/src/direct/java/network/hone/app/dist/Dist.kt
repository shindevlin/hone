package network.hone.app.dist

import android.content.Context
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.runtime.Composable
import network.hone.app.data.BridgeNodeRepository
import network.hone.app.data.NodeRepository
import network.hone.app.storage.StorageSettings
import network.hone.app.update.UpdateSettings

/**
 * Direct build (APK and PWA from honemesh.net): the on-phone node, the honemesh.net self-updater and invite
 * rewards. The store flavor's Dist leaves all of them out (store plan section 7).
 */
object Dist {
    const val STORE = false
    fun nodeRepository(ctx: Context): NodeRepository = BridgeNodeRepository(ctx)
    @Composable fun UpdateBanner() = network.hone.app.update.UpdateBanner()
    val updateSettings: (@Composable ColumnScope.() -> Unit)? = { UpdateSettings() }
    /** Chain history kept on the phone for pay (opt-in). */
    val storageSettings: (@Composable ColumnScope.() -> Unit)? = { StorageSettings() }
    /** The node tab: the on-phone node dashboard. */
    const val NODE_LABEL = "Node"
    @Composable fun NodeTab() = network.hone.app.ui.screens.NodeScreen()
    /** Foreground service base type: special use (the node runs all the time). */
    const val FGS_BASE = android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
}
