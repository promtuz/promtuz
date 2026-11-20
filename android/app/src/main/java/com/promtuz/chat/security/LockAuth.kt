package com.promtuz.chat.security

import android.app.Activity
import android.app.KeyguardManager
import android.content.Context
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_STRONG
import android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine

internal fun Context.hasScreenLock(): Boolean = getSystemService(KeyguardManager::class.java)?.isDeviceSecure == true

/** Asks for the device's screen lock, then runs the action. API 30+ use the prompt, older ones the system screen. */
@Composable
internal fun rememberScreenLockCheck(): (title: String, onPassed: () -> Unit) -> Unit {
    val context = LocalContext.current
    val pending = remember { java.util.concurrent.atomic.AtomicReference<(() -> Unit)?>(null) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        val action = pending.getAndSet(null)
        if (it.resultCode == Activity.RESULT_OK) action?.invoke()
    }
    return remember(context) {
        { title, onPassed ->
            if (!context.hasScreenLock()) onPassed()
            else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                BiometricPrompt.Builder(context).setTitle(title)
                    .setAllowedAuthenticators(BIOMETRIC_STRONG or DEVICE_CREDENTIAL).build()
                    .authenticate(CancellationSignal(), context.mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) = onPassed()
                    })
            } else {
                @Suppress("DEPRECATION")
                context.getSystemService(KeyguardManager::class.java)?.createConfirmDeviceCredentialIntent(title, null)
                    ?.let { pending.set(onPassed); launcher.launch(it) }
            }
        }
    }
}

/**
 * A chat's code sealed by a Keystore key that only a strong biometric releases. The chat id is
 * bound in, so a sealed code can't be moved onto another chat.
 */
internal object BiometricUnlock {
    private const val ALIAS = "private_chat_unlock"
    private const val IV = 12

    fun available(context: Context): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
        context.getSystemService(BiometricManager::class.java)?.canAuthenticate(BIOMETRIC_STRONG) == BiometricManager.BIOMETRIC_SUCCESS

    @RequiresApi(Build.VERSION_CODES.R)
    suspend fun seal(context: Context, conversation: ByteArray, code: String): ByteArray? {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        try { cipher.init(Cipher.ENCRYPT_MODE, key(create = true)) }
        catch (_: KeyPermanentlyInvalidatedException) { drop(); cipher.init(Cipher.ENCRYPT_MODE, key(create = true)) }
        val ready = prompt(context, cipher, "Turn on fingerprint unlock") ?: return null
        ready.updateAAD(conversation)
        return ready.iv + ready.doFinal(code.toByteArray())
    }

    /** Null when cancelled. Throws [KeyPermanentlyInvalidatedException] once fingerprints change. */
    @RequiresApi(Build.VERSION_CODES.R)
    suspend fun open(context: Context, conversation: ByteArray, sealed: ByteArray): String? {
        val key = key(create = false) ?: throw KeyPermanentlyInvalidatedException()
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed, 0, IV))
        val ready = prompt(context, cipher, "Unlock chat") ?: return null
        ready.updateAAD(conversation)
        return String(ready.doFinal(sealed, IV, sealed.size - IV))
    }

    private fun store() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    private fun drop() = store().deleteEntry(ALIAS)

    @RequiresApi(Build.VERSION_CODES.R)
    private fun key(create: Boolean): SecretKey? {
        (store().getKey(ALIAS, null) as? SecretKey)?.let { return it }
        if (!create) return null
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setUserAuthenticationRequired(true)
                .setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
                .setInvalidatedByBiometricEnrollment(true)
                .build())
        }.generateKey()
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private suspend fun prompt(context: Context, cipher: Cipher, title: String): Cipher? =
        suspendCancellableCoroutine { done ->
            val cancel = CancellationSignal()
            done.invokeOnCancellation { cancel.cancel() }
            BiometricPrompt.Builder(context).setTitle(title)
                .setAllowedAuthenticators(BIOMETRIC_STRONG)
                .setNegativeButton("Use code", context.mainExecutor) { _, _ -> if (done.isActive) done.resume(null) }
                .build()
                .authenticate(BiometricPrompt.CryptoObject(cipher), cancel, context.mainExecutor,
                    object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) {
                            if (done.isActive) done.resume(result?.cryptoObject?.cipher)
                        }
                        override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
                            if (done.isActive) done.resume(null)
                        }
                    })
        }
}
