package network.hone.app.birds

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import java.security.MessageDigest

/**
 * The partner allowlist for the Hone hub: which partner apps may hand rows to Hone and which
 * `via` value each is stored under, matched by Android package name and release-certificate
 * SHA-256. From the cross-collection design (claude/hone-hub-cross-collection-2026-11-23.md):
 * Birderlands (Ornigo is part of Birderlands) and Fieldwork Scout. Both are counted once, shared
 * by all; Hone is primary when installed.
 *
 * Never take a row from a uid that is not one of these packages signed with its release key:
 * the `via` value is derived from this allowlist, not from anything the caller claims.
 */
object HubPartners {
    data class Partner(val via: String, val pkg: String, val certSha256: String)

    val ALL = listOf(
        Partner(
            via = "birderlands",
            pkg = "net.honemesh.birderlands",
            certSha256 = "d1eff2f8e16c279684c0925c6ce34f01f280e378c8a8a1acf1a8925fb1b335f9",
        ),
        // Fieldwork Scout's release certificate: Ash to confirm before this authorizes anyone.
        // The all-zero hash matches no real signing key, so Fieldwork Scout stays refused until
        // the real SHA-256 is filled in here.
        Partner(
            via = "fieldwork_scout",
            pkg = "net.honemesh.fieldworkscout",
            certSha256 = "0000000000000000000000000000000000000000000000000000000000000000",
        ),
    )

    val VIAS: Set<String> = ALL.map { it.via }.toSet()

    fun viaAllowed(via: String?): Boolean = via != null && via in VIAS

    /** The allowlisted partner that owns this uid, or null when the caller is not authorized. */
    fun partnerFor(ctx: Context, uid: Int): Partner? {
        val pm = ctx.packageManager
        val pkgs = pm.getPackagesForUid(uid) ?: return null
        for (p in ALL) {
            if (p.pkg in pkgs && certMatches(pm, p.pkg, p.certSha256)) return p
        }
        return null
    }

    private fun certMatches(pm: PackageManager, pkg: String, wantHex: String): Boolean {
        val want = wantHex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        return runCatching {
            if (Build.VERSION.SDK_INT >= 28) {
                pm.hasSigningCertificate(pkg, want, PackageManager.CERT_INPUT_SHA256)
            } else {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkg, PackageManager.GET_SIGNATURES).signatures.orEmpty()
                    .any { MessageDigest.getInstance("SHA-256").digest(it.toByteArray()).contentEquals(want) }
            }
        }.getOrDefault(false)
    }
}
