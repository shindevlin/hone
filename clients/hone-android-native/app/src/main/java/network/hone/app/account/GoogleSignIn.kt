package network.hone.app.account

import android.content.Context
import androidx.credentials.CredentialManager
import androidx.credentials.CustomCredential
import androidx.credentials.GetCredentialRequest
import androidx.credentials.exceptions.GetCredentialException
import com.google.android.libraries.identity.googleid.GetSignInWithGoogleOption
import com.google.android.libraries.identity.googleid.GoogleIdTokenCredential
import network.hone.app.BuildConfig
import network.hone.app.R

/** Credential acquisition only; AccountStore constructs the seat and submits the token. */
object GoogleSignIn {
    suspend fun get(context: Context): GoogleIdTokenCredential {
        if (BuildConfig.GOOGLE_WEB_CLIENT_ID.isBlank()) throw AccountStore.Failure(context.getString(R.string.acc_google_not_setup))
        try {
            val option = GetSignInWithGoogleOption.Builder(BuildConfig.GOOGLE_WEB_CLIENT_ID).build()
            val request = GetCredentialRequest.Builder().addCredentialOption(option).build()
            val credential = CredentialManager.create(context).getCredential(context, request).credential
            if (credential !is CustomCredential || credential.type != GoogleIdTokenCredential.TYPE_GOOGLE_ID_TOKEN_CREDENTIAL)
                throw AccountStore.Failure(context.getString(R.string.acc_google_failed))
            return GoogleIdTokenCredential.createFrom(credential.data)
        } catch (e: GetCredentialException) {
            throw AccountStore.Failure(context.getString(R.string.acc_google_cancelled))
        }
    }
}
