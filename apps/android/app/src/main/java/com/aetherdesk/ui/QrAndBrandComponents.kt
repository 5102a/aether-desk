package com.aetherdesk.ui

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.net.Uri
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size as ComposeSize
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.aetherdesk.data.AetherAppState
import com.aetherdesk.data.ToastTone
import com.aetherdesk.ffi.MobileQrMatrix
import com.aetherdesk.ffi.generateQrMatrix
import com.aetherdesk.host.AetherAccessibilityService
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import kotlinx.coroutines.delay
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.roundToInt

/**
 * Official AetherDesk Spatial Portal Prism Brand Logo rendered as razor-sharp vector geometry.
 */
@Composable
fun AetherBrandLogo(modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val r = (minOf(w, h) * 0.24f)

        drawRoundRect(
            brush = Brush.linearGradient(
                colors = listOf(Color(0xFF0C1428), Color(0xFF132245), Color(0xFF1D4ED8)),
                start = Offset.Zero,
                end = Offset(w, h),
            ),
            cornerRadius = CornerRadius(r, r),
        )
        drawRoundRect(
            color = Color(0x55BAE6FD),
            cornerRadius = CornerRadius(r, r),
            style = Stroke(width = maxOf(1f, w * 0.025f)),
        )

        val leftWing = Path().apply {
            moveTo(w * 0.50f, h * 0.20f)
            lineTo(w * 0.24f, h * 0.78f)
            lineTo(w * 0.37f, h * 0.78f)
            lineTo(w * 0.50f, h * 0.47f)
            close()
        }
        drawPath(leftWing, color = Color(0xFFC4EEFF))

        val rightWing = Path().apply {
            moveTo(w * 0.50f, h * 0.20f)
            lineTo(w * 0.76f, h * 0.78f)
            lineTo(w * 0.63f, h * 0.78f)
            lineTo(w * 0.50f, h * 0.47f)
            close()
        }
        drawPath(rightWing, color = Color(0xFF38BDF8))

        val pillW = w * 0.24f
        val pillH = h * 0.088f
        drawRoundRect(
            color = Color(0xFFE8F6FF),
            topLeft = Offset(w * 0.50f - pillW / 2f, h * 0.625f - pillH / 2f),
            size = ComposeSize(pillW, pillH),
            cornerRadius = CornerRadius(pillH / 2f, pillH / 2f),
        )
        drawCircle(
            color = Color(0xFF0284C7),
            radius = maxOf(1.5f, minOf(w, h) * 0.028f),
            center = Offset(w * 0.50f, h * 0.625f),
        )
    }
}

/**
 * Vector QR Code renderer with quiet zone + centered official AetherDesk Brand Logo badge.
 */
@Composable
fun QrCodeCanvas(
    matrix: MobileQrMatrix,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(16.dp))
            .background(Color.White)
            .padding(14.dp),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val n = matrix.size.toInt()
            if (n <= 0 || matrix.modules.size < n * n) return@Canvas
            val cell = size.width / n.toFloat()
            val dark = Color(0xFF0A101E)
            val centerMin = n * 0.415f
            val centerMax = n * 0.585f

            for (row in 0 until n) {
                for (col in 0 until n) {
                    if (matrix.modules[row * n + col] == 1.toByte()) {
                        if (row >= centerMin && row <= centerMax && col >= centerMin && col <= centerMax) {
                            continue
                        }
                        drawRect(
                            color = dark,
                            topLeft = Offset(col * cell, row * cell),
                            size = ComposeSize(cell + 0.5f, cell + 0.5f),
                        )
                    }
                }
            }
        }
        Box(
            modifier = Modifier
                .size(38.dp)
                .clip(RoundedCornerShape(8.dp))
                .background(Color.White)
                .padding(3.dp),
            contentAlignment = Alignment.Center,
        ) {
            AetherBrandLogo(modifier = Modifier.fillMaxSize())
        }
    }
}

/**
 * Centered Modal Popup displaying this phone's scannable QR code + Copy Share URL + System Share.
 */
@Composable
fun QrShareDialog(
    state: AetherAppState,
    onDismiss: () -> Unit,
) {
    val c = LocalAetherColors.current
    var includeToken by remember { mutableStateOf(false) }
    val shareUri = remember(includeToken, state.prefs.deviceName, state.prefs.defaultRelayUrl, state.prefs.defaultRelayToken) {
        state.core.buildShareUri(
            relayUrl = state.prefs.defaultRelayUrl,
            relayToken = state.prefs.defaultRelayToken,
            includeToken = includeToken,
        )
    }
    val qrMatrix = remember(shareUri) {
        runCatching { generateQrMatrix(shareUri) }.getOrNull()
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp),
            shape = RoundedCornerShape(20.dp),
            color = c.bgCardElevated,
            border = BorderStroke(1.dp, c.borderHairline),
        ) {
            Column(
                modifier = Modifier.padding(20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        AetherBrandLogo(modifier = Modifier.size(22.dp))
                        Text(
                            text = "本机二维码与共享链接",
                            color = c.textPrimary,
                            fontSize = 16.sp,
                            fontWeight = AetherWeights.SemiBold,
                        )
                    }
                    CircleIconAction(icon = PhIcon.CLOSE, size = 34.dp, onClick = onDismiss)
                }

                Spacer(Modifier.height(6.dp))
                Text(
                    text = "其他设备扫描二维码或粘贴共享链接即可快速添加并连接此手机",
                    color = c.textSecondary,
                    fontSize = 12.sp,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(16.dp))

                if (qrMatrix != null) {
                    QrCodeCanvas(matrix = qrMatrix, modifier = Modifier.size(220.dp))
                }
                Spacer(Modifier.height(10.dp))
                Text(
                    text = state.prefs.deviceName,
                    color = c.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = AetherWeights.SemiBold,
                )
                Text(
                    text = state.shortLocalId,
                    color = c.textSecondary,
                    fontSize = 12.sp,
                    fontFamily = AetherMonoFont,
                )

                Spacer(Modifier.height(12.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("附带私有中继访问凭证", color = c.textPrimary, fontSize = 13.sp)
                    Switch(checked = includeToken, onCheckedChange = { includeToken = it })
                }

                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    PrimaryGlassButton(
                        text = "复制共享链接",
                        icon = PhIcon.LINK,
                        modifier = Modifier.weight(1f),
                        onClick = {
                            state.copyToClipboard("共享连接 URL", shareUri)
                        },
                    )
                    SecondaryGlassButton(
                        text = "分享",
                        icon = PhIcon.SHARE,
                        onClick = {
                            state.shareTextViaSystem("AetherDesk 共享连接", shareUri)
                        },
                    )
                }
            }
        }
    }
}

/**
 * Full-screen CameraX + Pure-Java ZXing QR Scanner (100% Android 17 16 KB safe, ZERO native .so!)
 * with Gallery Photo QR Decode + Paste Share Link fallback.
 */
@Composable
fun QrScannerDialog(
    onScanned: (String) -> Unit,
    onPasteClipboard: () -> Unit,
    onDismiss: () -> Unit,
) {
    val c = LocalAetherColors.current
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var hasCameraPerm by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED
        )
    }
    var torchOn by remember { mutableStateOf(false) }
    var cameraRef by remember { mutableStateOf<Camera?>(null) }
    var statusTip by remember { mutableStateOf("将电脑或其他设备的 AetherDesk 二维码对准框内") }
    val delivered = remember { AtomicBoolean(false) }

    val permLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPerm = granted
        if (!granted) statusTip = "未授予相机权限，可改用「从相册识别」或「粘贴链接」"
    }

    val galleryLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia(),
    ) { uri: Uri? ->
        if (uri != null) {
            val decoded = decodeQrFromUri(context, uri)
            if (decoded != null) {
                if (delivered.compareAndSet(false, true)) {
                    onScanned(decoded)
                }
            } else {
                statusTip = "未在所选图片中识别到有效二维码"
            }
        }
    }

    LaunchedEffect(Unit) {
        if (!hasCameraPerm) {
            permLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color(0xFF060A12)),
        ) {
            if (hasCameraPerm) {
                val executor = remember { Executors.newSingleThreadExecutor() }
                DisposableEffect(Unit) {
                    onDispose { executor.shutdown() }
                }

                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { ctx ->
                        val previewView = PreviewView(ctx).apply {
                            scaleType = PreviewView.ScaleType.FILL_CENTER
                        }
                        val future = ProcessCameraProvider.getInstance(ctx)
                        future.addListener({
                            runCatching {
                                val provider = future.get()
                                val preview = Preview.Builder().build().also {
                                    it.surfaceProvider = previewView.surfaceProvider
                                }
                                val analysis = ImageAnalysis.Builder()
                                    .setTargetResolution(Size(1280, 720))
                                    .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                                    .build()
                                val reader = MultiFormatReader().apply {
                                    setHints(mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE)))
                                }
                                analysis.setAnalyzer(executor) { imageProxy ->
                                    try {
                                        if (!delivered.get()) {
                                            val text = decodeQrFromProxy(imageProxy, reader)
                                            if (text != null && delivered.compareAndSet(false, true)) {
                                                previewView.post { onScanned(text) }
                                            }
                                        }
                                    } finally {
                                        imageProxy.close()
                                    }
                                }
                                provider.unbindAll()
                                cameraRef = provider.bindToLifecycle(
                                    lifecycleOwner,
                                    CameraSelector.DEFAULT_BACK_CAMERA,
                                    preview,
                                    analysis,
                                )
                            }
                        }, ContextCompat.getMainExecutor(ctx))
                        previewView
                    },
                )
            }

            // Center Scan Reticle Frame
            Box(
                modifier = Modifier
                    .align(Alignment.Center)
                    .size(248.dp)
                    .border(2.dp, Color(0xFF38BDF8), RoundedCornerShape(22.dp))
                    .background(Color(0x16000000), RoundedCornerShape(22.dp)),
            )

            // Top Chrome Bar
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .statusBarsPadding()
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                CircleIconAction(icon = PhIcon.CLOSE, onClick = onDismiss)
                Text(
                    text = "扫码连接设备",
                    color = Color.White,
                    fontSize = 16.sp,
                    fontWeight = AetherWeights.SemiBold,
                )
                CircleIconAction(
                    icon = PhIcon.FLASHLIGHT,
                    tint = if (torchOn) Color(0xFF38BDF8) else Color.White,
                    onClick = {
                        torchOn = !torchOn
                        cameraRef?.cameraControl?.enableTorch(torchOn)
                    },
                )
            }

            // Bottom Controls: Status tip + Gallery QR + Paste Share URL
            Column(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 20.dp, vertical = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = Color(0xCC0D1424),
                    border = BorderStroke(1.dp, Color(0x33FFFFFF)),
                ) {
                    Text(
                        text = statusTip,
                        color = Color(0xFFE2E8F0),
                        fontSize = 12.sp,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    SecondaryGlassButton(
                        text = "相册二维码",
                        icon = PhIcon.IMAGE,
                        modifier = Modifier.weight(1f),
                        onClick = {
                            galleryLauncher.launch(
                                PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                            )
                        },
                    )
                    PrimaryGlassButton(
                        text = "粘贴共享链接",
                        icon = PhIcon.CLIPBOARD,
                        modifier = Modifier.weight(1f),
                        onClick = onPasteClipboard,
                    )
                }
            }
        }
    }
}

private fun decodeQrFromProxy(image: ImageProxy, reader: MultiFormatReader): String? {
    val plane = image.planes.firstOrNull() ?: return null
    val buf = plane.buffer
    val bytes = ByteArray(buf.remaining())
    buf.get(bytes)
    val source = PlanarYUVLuminanceSource(
        bytes,
        plane.rowStride,
        image.height,
        0,
        0,
        image.width,
        image.height,
        false,
    )
    return runCatching {
        reader.decodeWithState(BinaryBitmap(HybridBinarizer(source))).text
    }.getOrNull().also { reader.reset() }
}

private fun decodeQrFromUri(context: android.content.Context, uri: Uri): String? {
    return runCatching {
        context.contentResolver.openInputStream(uri)?.use { stream ->
            val bmp = BitmapFactory.decodeStream(stream) ?: return null
            val w = bmp.width
            val h = bmp.height
            val pixels = IntArray(w * h)
            bmp.getPixels(pixels, 0, w, 0, 0, w, h)
            val source = RGBLuminanceSource(w, h, pixels)
            val reader = MultiFormatReader().apply {
                setHints(mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE)))
            }
            reader.decode(BinaryBitmap(HybridBinarizer(source))).text
        }
    }.getOrNull()
}

/**
 * Local-Only Host Safety Floating Orb on Android:
 * - Appears automatically as a compact 46dp AetherDesk Logo orb whenever a PC connects to control
 *   this phone (or when user previews it from Settings).
 * - Draggable anywhere on screen, snaps to left/right edge on release, auto-half-hides after 3s.
 * - Reports exact window bounds to `AetherAccessibilityService.safetyOrbExclusionRect` so remote PC
 *   clicks/drags CANNOT touch it — only the phone owner's physical finger can open & force-disconnect!
 */
@Composable
fun HostSafetyOrbOverlay(state: AetherAppState) {
    val host = state.hostUiState
    val shouldShow = (state.prefs.showHostFloatingOrb && host.connectedPeerName != null) || host.previewOrb
    if (!shouldShow) {
        DisposableEffect(Unit) {
            AetherAccessibilityService.safetyOrbExclusionRect = null
            onDispose { AetherAccessibilityService.safetyOrbExclusionRect = null }
        }
        return
    }

    val c = LocalAetherColors.current
    val density = LocalDensity.current

    BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
        val screenW = constraints.maxWidth.toFloat()
        val screenH = constraints.maxHeight.toFloat()
        val orbPx = with(density) { 46.dp.toPx() }
        val peekPx = with(density) { 22.dp.toPx() }
        val marginPx = with(density) { 8.dp.toPx() }

        var offsetX by remember { mutableFloatStateOf(screenW - orbPx - marginPx) }
        var offsetY by remember { mutableFloatStateOf(screenH * 0.56f) }
        var snapRight by remember { mutableStateOf(true) }
        var snapped by remember { mutableStateOf(true) }
        var halfHidden by remember { mutableStateOf(false) }
        var expanded by remember { mutableStateOf(false) }
        var lastInteractMs by remember { mutableStateOf(System.currentTimeMillis()) }

        LaunchedEffect(expanded, snapped, lastInteractMs) {
            if (!expanded && snapped) {
                delay(3000L)
                halfHidden = true
            }
        }

        DisposableEffect(Unit) {
            onDispose { AetherAccessibilityService.safetyOrbExclusionRect = null }
        }

        if (expanded) {
            // Expanded Quick Security Popover
            val panelModifier = Modifier
                .align(Alignment.Center)
                .fillMaxWidth()
                .padding(horizontal = 24.dp)
                .onGloballyPositioned { coords ->
                    val b = coords.boundsInWindow()
                    AetherAccessibilityService.safetyOrbExclusionRect =
                        floatArrayOf(b.left, b.top, b.right, b.bottom)
                }

            Surface(
                modifier = panelModifier,
                shape = RoundedCornerShape(20.dp),
                color = c.bgCardElevated.copy(alpha = 0.97f),
                border = BorderStroke(1.dp, c.accent.copy(alpha = 0.55f)),
                shadowElevation = 14.dp,
            ) {
                Column(modifier = Modifier.padding(18.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            AetherBrandLogo(modifier = Modifier.size(24.dp))
                            Column {
                                Text(
                                    text = if (host.previewOrb && host.connectedPeerName == null) {
                                        "被控安全浮窗（预览）"
                                    } else {
                                        "正在被电脑控制"
                                    },
                                    color = c.textPrimary,
                                    fontSize = 14.5.sp,
                                    fontWeight = AetherWeights.SemiBold,
                                )
                                Text(
                                    text = "${host.connectedPeerName ?: "仅本机可点"} · 防远端误触保护",
                                    color = c.success,
                                    fontSize = 11.5.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                        CircleIconAction(
                            icon = PhIcon.CLOSE,
                            size = 32.dp,
                            onClick = {
                                expanded = false
                                lastInteractMs = System.currentTimeMillis()
                            },
                        )
                    }

                    Spacer(Modifier.height(12.dp))
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column {
                            Text("允许电脑端远程触控", color = c.textPrimary, fontSize = 13.sp, fontWeight = AetherWeights.Medium)
                            Text("关闭后对方只能观看画面，无法点击屏幕", color = c.textSecondary, fontSize = 11.sp)
                        }
                        Switch(
                            checked = host.inputAllowed,
                            onCheckedChange = { state.setMobileHostInputAllowed(it) },
                        )
                    }

                    Spacer(Modifier.height(14.dp))
                    Surface(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .clickable {
                                expanded = false
                                if (host.connectedPeerName != null) {
                                    state.disconnectMobileHostPeer()
                                } else {
                                    state.setHostOrbPreview(false)
                                }
                            },
                        shape = RoundedCornerShape(12.dp),
                        color = c.danger,
                    ) {
                        Row(
                            modifier = Modifier.padding(vertical = 12.dp),
                            horizontalArrangement = Arrangement.Center,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            PhosphorIcon(PhIcon.POWER, tint = Color.White, size = 16.dp)
                            Spacer(Modifier.width(6.dp))
                            Text(
                                text = if (host.connectedPeerName != null) "强制断开远程连接" else "关闭浮窗预览",
                                color = Color.White,
                                fontSize = 13.5.sp,
                                fontWeight = AetherWeights.SemiBold,
                            )
                        }
                    }

                    Spacer(Modifier.height(8.dp))
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(
                            text = "贴边半隐藏",
                            color = c.textSecondary,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .clickable {
                                    expanded = false
                                    snapped = true
                                    halfHidden = true
                                }
                                .padding(horizontal = 8.dp, vertical = 6.dp),
                        )
                        Text(
                            text = "在设置中关闭浮窗",
                            color = c.textTertiary,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .clickable {
                                    expanded = false
                                    state.setHostOrbPreview(false)
                                    state.updatePrefs { it.copy(showHostFloatingOrb = false) }
                                    state.showToast("已关闭被控安全浮窗（可在设置中重新开启）", ToastTone.INFO)
                                }
                                .padding(horizontal = 8.dp, vertical = 6.dp),
                        )
                    }
                }
            }
        } else {
            // Compact Draggable Edge-Snapping 46dp Logo Orb (collapses to 22dp edge peek when idle)
            val drawX = when {
                halfHidden && snapRight -> screenW - peekPx
                halfHidden && !snapRight -> 0f
                else -> offsetX.coerceIn(0f, (screenW - orbPx).coerceAtLeast(0f))
            }
            val drawY = offsetY.coerceIn(
                with(density) { 48.dp.toPx() },
                (screenH - orbPx - with(density) { 96.dp.toPx() }).coerceAtLeast(48f),
            )
            val widthDp = if (halfHidden) 24.dp else 46.dp
            val shape = if (halfHidden) {
                if (snapRight) RoundedCornerShape(topStart = 14.dp, bottomStart = 14.dp)
                else RoundedCornerShape(topEnd = 14.dp, bottomEnd = 14.dp)
            } else {
                RoundedCornerShape(14.dp)
            }

            Surface(
                modifier = Modifier
                    .offset { IntOffset(drawX.roundToInt(), drawY.roundToInt()) }
                    .size(width = widthDp, height = 46.dp)
                    .onGloballyPositioned { coords ->
                        val b = coords.boundsInWindow()
                        AetherAccessibilityService.safetyOrbExclusionRect =
                            floatArrayOf(b.left, b.top, b.right, b.bottom)
                    }
                    .pointerInput(Unit) {
                        detectDragGestures(
                            onDragStart = {
                                halfHidden = false
                                snapped = false
                            },
                            onDragEnd = {
                                val snapThreshold = with(density) { 64.dp.toPx() }
                                if (offsetX <= snapThreshold) {
                                    offsetX = marginPx
                                    snapRight = false
                                    snapped = true
                                } else if (screenW - (offsetX + orbPx) <= snapThreshold) {
                                    offsetX = screenW - orbPx - marginPx
                                    snapRight = true
                                    snapped = true
                                } else {
                                    snapped = false
                                }
                                lastInteractMs = System.currentTimeMillis()
                            },
                            onDrag = { change, dragAmount ->
                                change.consume()
                                offsetX = (offsetX + dragAmount.x).coerceIn(0f, screenW - orbPx)
                                offsetY = (offsetY + dragAmount.y).coerceIn(48f, screenH - orbPx - 48f)
                            },
                        )
                    }
                    .clickable {
                        if (halfHidden) {
                            halfHidden = false
                            lastInteractMs = System.currentTimeMillis()
                        } else {
                            expanded = true
                        }
                    },
                shape = shape,
                color = Color(0xEE0C1428),
                border = BorderStroke(1.2.dp, Color(0x9938BDF8)),
                shadowElevation = 10.dp,
            ) {
                Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    if (halfHidden) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .clip(CircleShape)
                                .background(c.success),
                        )
                    } else {
                        AetherBrandLogo(modifier = Modifier.size(34.dp))
                        Box(
                            modifier = Modifier
                                .align(Alignment.TopEnd)
                                .padding(4.dp)
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(c.success)
                                .border(1.2.dp, Color(0xFF0C1428), CircleShape),
                        )
                    }
                }
            }
        }
    }
}
