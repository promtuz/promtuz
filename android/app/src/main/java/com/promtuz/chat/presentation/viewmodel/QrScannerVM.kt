@file:androidx.annotation.OptIn(ExperimentalGetImage::class)

package com.promtuz.chat.presentation.viewmodel

import android.app.Application
import android.content.Context
import androidx.camera.core.ExperimentalGetImage
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.core.content.ContextCompat
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.google.mlkit.vision.barcode.BarcodeScanner
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import com.promtuz.chat.presentation.state.PermissionState
import com.promtuz.core.CoreBridge
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import timber.log.Timber
import uniffi.core.CoreException

class QrScannerVM(
    private val application: Application
) : ViewModel() {
    private val log = Timber.tag("QrScannerVM")

    var imageAnalysis = newAnalysis()
        private set

    private var barcodeScanner: BarcodeScanner? = null

    private val _isCameraAvailable = MutableStateFlow(false)
    val isCameraAvailable = _isCameraAvailable.asStateFlow()

    private val _cameraPermissionState = MutableStateFlow(PermissionState.NotRequested)
    val cameraPermissionState = _cameraPermissionState.asStateFlow()

    private val _cameraProviderState = MutableStateFlow<ProcessCameraProvider?>(null)
    val cameraProviderState = _cameraProviderState.asStateFlow()

    private val _scanError = MutableStateFlow<String?>(null)
    val scanError = _scanError.asStateFlow()

    private val _scanned = MutableStateFlow<ByteArray?>(null)
    val scanned = _scanned.asStateFlow()

    /** Set by the Devices scanner, which takes link codes instead of invites. */
    var linkMode = false

    private val _linkCode = MutableStateFlow<String?>(null)
    val linkCode = _linkCode.asStateFlow()

    private var lastError: Pair<String, Long>? = null

    // ML Kit delivers frames serially, so a plain flag guards against re-firing mid-validation.
    @Volatile
    private var processing = false

    private var session = 0
    private var scanJob: Job? = null

    private fun newAnalysis() =
        ImageAnalysis.Builder().setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()

    fun initScanner(context: Context) {
        if (barcodeScanner != null) return
        barcodeScanner = BarcodeScanning.getClient(
            BarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
        )
        val s = session
        val future = ProcessCameraProvider.getInstance(context)
        future.addListener({
            if (s != session) return@addListener
            _cameraProviderState.value = future.get()
            imageAnalysis.setAnalyzer(ContextCompat.getMainExecutor(context)) { analyze(it) }
        }, ContextCompat.getMainExecutor(context))
    }

    private fun analyze(imageProxy: ImageProxy) {
        val scanner = barcodeScanner
        val media = imageProxy.image
        if (scanner == null || media == null) {
            imageProxy.close()
            return
        }
        val s = session
        val input = InputImage.fromMediaImage(media, imageProxy.imageInfo.rotationDegrees)
        scanner.process(input)
            .addOnSuccessListener { if (s == session) handleScannedBarcodes(it) }
            .addOnFailureListener { log.e(it, "scan failed") }
            .addOnCompleteListener { imageProxy.close() }
    }

    /** The VM outlives the sheet, so the next open needs a clean session. */
    fun reset() {
        session++
        scanJob?.cancel()
        scanJob = null
        _cameraProviderState.value?.unbindAll()
        imageAnalysis.clearAnalyzer()
        barcodeScanner?.close()
        barcodeScanner = null
        imageAnalysis = newAnalysis()
        _cameraProviderState.value = null
        _isCameraAvailable.value = false
        _cameraPermissionState.value = PermissionState.NotRequested
        _scanError.value = null
        _scanned.value = null
        _linkCode.value = null
        linkMode = false
        lastError = null
        processing = false
    }

    fun clearScanError() {
        _scanError.value = null
    }

    fun handleCameraPermissionRequest(isGranted: Boolean) {
        _cameraPermissionState.value = if (isGranted) PermissionState.Granted else PermissionState.Denied
    }

    fun makeCameraAvailable() {
        _isCameraAvailable.value = true
    }

    fun handleScannedBarcodes(barcodes: List<Barcode>) {
        val text = barcodes.firstNotNullOfOrNull { it.rawValue }
        val bytes = barcodes.firstNotNullOfOrNull { it.rawBytes }
        handleScan(text, bytes)
    }

    fun handleScan(text: String?, bytes: ByteArray?) {
        // One capture per session; a QR that is not an invite re-arms the scanner.
        if (processing || _scanned.value != null || _linkCode.value != null) return
        val isLink = text?.startsWith(LINK_SCHEME) == true
        if (linkMode || isLink) {
            if (linkMode && isLink) {
                imageAnalysis.clearAnalyzer()
                _linkCode.value = text
            } else if (text != null || bytes != null) {
                fail(if (isLink) "This code links a device. Scan it in Settings › Devices on your main phone."
                    else "On the other device, choose Link to another device.")
            }
            return
        }
        val bytes = bytes ?: return
        processing = true
        val s = session
        scanJob = viewModelScope.launch {
            try {
                CoreBridge.previewInvite(bytes) // throws if it isn't an invite
                if (s != session) return@launch
                imageAnalysis.clearAnalyzer()
                _scanned.value = bytes
            } catch (e: CoreException) {
                log.e(e, "not a promtuz invite")
                if (s == session) fail("Not a Promtuz invite")
            } finally {
                if (s == session) processing = false
            }
        }
    }

    /** The camera keeps reading the same code, so one message shows once every few seconds. */
    private fun fail(message: String) {
        val now = System.currentTimeMillis()
        if (lastError?.let { it.first == message && now - it.second < 4000 } == true) return
        lastError = message to now
        _scanError.value = message
    }
}

private const val LINK_SCHEME = "promtuz-link:"
