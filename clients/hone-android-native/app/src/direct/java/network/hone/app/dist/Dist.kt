package network.hone.app.dist

import android.content.Context
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.runtime.Composable
import network.hone.app.data.BridgeNodeRepository
import network.hone.app.data.NodeRepository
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
}
