package com.promtuz.chat.security

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import androidx.annotation.RequiresApi
import timber.log.Timber
import uniffi.core.CoreException
import uniffi.core.SecureStore
import java.security.KeyStore
import java.security.ProviderException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec

/** Blob layout: `[iv:12][ciphertext+tag:16]`, or `PTK2` then that for a TEE-sealed blob. No
 *  setUnlockedDeviceRequired, because core opens the sealed secret on background threads while the
 *  device is locked. */
object KeyManager : SecureStore {
    private const val KEY_ALIAS = "master_key"
    private const val TEE_ALIAS = "master_key_tee"
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private val MAGIC = byteArrayOf('P'.code.toByte(), 'T'.code.toByte(), 'K'.code.toByte(), '2'.code.toByte())

    private val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
    private val lock = Any()
    @Volatile
    private var tee: Boolean? = null

    private fun usingTee(): Boolean = tee ?: synchronized(lock) {
        tee ?: keyStore.containsAlias(TEE_ALIAS).also { tee = it }
    }

    private fun masterKey(): SecretKey = synchronized(lock) {
        (keyStore.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        val key = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) strongBoxOrTee() else newKey(KEY_ALIAS, strongBox = false)
        logSecurityLevel(key)
        key
    }

    private fun teeKey(): SecretKey = synchronized(lock) {
        (keyStore.getKey(TEE_ALIAS, null) as? SecretKey)?.let {
            tee = true
            return it
        }
        val key = newKey(TEE_ALIAS, strongBox = false)
        logSecurityLevel(key)
        tee = true
        key
    }

    @RequiresApi(Build.VERSION_CODES.P)
    private fun strongBoxOrTee(): SecretKey = try {
        newKey(KEY_ALIAS, strongBox = true)
    } catch (_: StrongBoxUnavailableException) {
        newKey(KEY_ALIAS, strongBox = false)
    } catch (_: ProviderException) {
        newKey(KEY_ALIAS, strongBox = false)
    }

    private fun newKey(alias: String, strongBox: Boolean): SecretKey {
        val spec = KeyGenParameterSpec.Builder(
            alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        ).apply {
            setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            setKeySize(256)
            setUserAuthenticationRequired(false)
            if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) setIsStrongBoxBacked(true)
        }.build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
            .apply { init(spec) }.generateKey()
    }

    private fun logSecurityLevel(key: SecretKey) {
        try {
            val info = SecretKeyFactory.getInstance(key.algorithm, ANDROID_KEYSTORE)
                .getKeySpec(key, KeyInfo::class.java) as KeyInfo
            Timber.tag("KeyManager").i("identity key securityLevel=${info.securityLevel}")
        } catch (_: Exception) {}
    }

    private fun busy(e: Exception): Boolean {
        val message = e.message.orEmpty()
        return message.contains("Keystore operation failed") || message.contains("Too many operations", ignoreCase = true)
    }

    private fun switchToTee() {
        try { teeKey() } catch (_: Exception) {}
    }

    private fun <T> busyRetry(switchOnBusy: Boolean, block: () -> T): T {
        var waited = 0L
        while (true) {
            try {
                return block()
            } catch (e: Exception) {
                if (!busy(e)) throw e
                if (switchOnBusy) switchToTee()
                if (waited >= 15_000) throw e
                Thread.sleep(250)
                waited += 250
            }
        }
    }

    private fun teeSeal(plaintext: ByteArray): ByteArray = synchronized(lock) {
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            init(Cipher.ENCRYPT_MODE, teeKey())
        }
        val iv = cipher.iv
        val body = cipher.doFinal(plaintext)
        ByteArray(MAGIC.size + iv.size + body.size).apply {
            MAGIC.copyInto(this, 0)
            iv.copyInto(this, MAGIC.size)
            body.copyInto(this, MAGIC.size + iv.size)
        }
    }

    private fun teeOpen(ciphertext: ByteArray): ByteArray = synchronized(lock) {
        val iv = ciphertext.copyOfRange(MAGIC.size, MAGIC.size + 12)
        val body = ciphertext.copyOfRange(MAGIC.size + 12, ciphertext.size)
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            init(Cipher.DECRYPT_MODE, teeKey(), GCMParameterSpec(128, iv))
        }
        cipher.doFinal(body)
    }

    private fun rawSeal(plaintext: ByteArray): ByteArray = synchronized(lock) {
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            init(Cipher.ENCRYPT_MODE, masterKey())
        }
        cipher.iv + cipher.doFinal(plaintext)
    }

    private fun rawOpen(ciphertext: ByteArray): ByteArray = synchronized(lock) {
        val iv = ciphertext.copyOfRange(0, 12)
        val body = ciphertext.copyOfRange(12, ciphertext.size)
        val cipher = Cipher.getInstance(TRANSFORMATION).apply {
            init(Cipher.DECRYPT_MODE, masterKey(), GCMParameterSpec(128, iv))
        }
        cipher.doFinal(body)
    }

    override fun seal(plaintext: ByteArray): ByteArray = try {
        busyRetry(switchOnBusy = true) { if (usingTee()) teeSeal(plaintext) else rawSeal(plaintext) }
    } catch (e: Exception) {
        throw CoreException.Internal("seal: ${e.message}")
    }

    override fun open(ciphertext: ByteArray): ByteArray = try {
        val tee = ciphertext.size >= MAGIC.size && MAGIC.indices.all { ciphertext[it] == MAGIC[it] }
        busyRetry(switchOnBusy = !tee) { if (tee) teeOpen(ciphertext) else rawOpen(ciphertext) }
    } catch (e: Exception) {
        throw CoreException.Internal("open: ${e.message}")
    }
}
