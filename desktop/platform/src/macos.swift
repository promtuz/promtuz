import AVFoundation
import AppKit
import CryptoKit
import Foundation
import ImageIO
import IOKit
import LocalAuthentication
import Network
import ServiceManagement
import UniformTypeIdentifiers
import UserNotifications

// Sealed layout: enclave key size (2 bytes), enclave key, sender public key (64), ChaChaPoly box.
// The enclave key is itself encrypted by the enclave and works on this Mac only.

private func wrappingKey(_ secret: SharedSecret) -> SymmetricKey {
    secret.hkdfDerivedSymmetricKey(
        using: SHA256.self, salt: Data(), sharedInfo: Data("promtuz master key".utf8), outputByteCount: 32)
}

private let failed = -1

private func reply(_ out: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ body: () throws -> Data) -> Int {
    guard let data = try? body(), data.count <= capacity else { return failed }
    data.copyBytes(to: out, count: data.count)
    return data.count
}

@_cdecl("enclave_seal")
public func enclaveSeal(
    _ input: UnsafePointer<UInt8>, _ len: Int, _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int
) -> Int {
    guard SecureEnclave.isAvailable else { return 0 }
    return reply(out, capacity) {
        let enclave = try SecureEnclave.P256.KeyAgreement.PrivateKey()
        let sender = P256.KeyAgreement.PrivateKey()
        let key = wrappingKey(try sender.sharedSecretFromKeyAgreement(with: enclave.publicKey))
        let box = try ChaChaPoly.seal(Data(bytes: input, count: len), using: key)
        let blob = enclave.dataRepresentation
        let size = Data([UInt8(blob.count >> 8), UInt8(blob.count & 0xff)])
        return size + blob + sender.publicKey.rawRepresentation + box.combined
    }
}

@_cdecl("enclave_open")
public func enclaveOpen(
    _ input: UnsafePointer<UInt8>, _ len: Int, _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int
) -> Int {
    let sealed = [UInt8](UnsafeBufferPointer(start: input, count: len))
    guard len > 2 else { return failed }
    let sender = 2 + Int(sealed[0]) << 8 + Int(sealed[1])
    guard len > sender + 64 else { return failed }
    return reply(out, capacity) {
        let enclave = try SecureEnclave.P256.KeyAgreement.PrivateKey(
            dataRepresentation: Data(sealed[2..<sender]))
        let from = try P256.KeyAgreement.PublicKey(rawRepresentation: sealed[sender..<sender + 64])
        let key = wrappingKey(try enclave.sharedSecretFromKeyAgreement(with: from))
        return try ChaChaPoly.open(ChaChaPoly.SealedBox(combined: sealed[(sender + 64)...]), using: key)
    }
}

@_cdecl("computer_name")
public func computerName(_ out: UnsafeMutablePointer<UInt8>, _ capacity: Int) -> Int {
    reply(out, capacity) { Data((Host.current().localizedName ?? "").utf8) }
}

@_cdecl("system_version")
public func systemVersion(_ out: UnsafeMutablePointer<UInt8>, _ capacity: Int) -> Int {
    let version = ProcessInfo.processInfo.operatingSystemVersion
    return reply(out, capacity) { Data("macOS \(version.majorVersion).\(version.minorVersion)\(model())".utf8) }
}

/// ", MacBook Air". Intel Macs don't say.
private func model() -> String {
    let product = IORegistryEntryFromPath(kIOMainPortDefault, "IODeviceTree:/product")
    guard product != IO_OBJECT_NULL else { return "" }
    defer { IOObjectRelease(product) }
    let name = IORegistryEntryCreateCFProperty(product, "product-name" as CFString, nil, 0)?.takeRetainedValue() as? Data
    guard let name, let text = String(data: name, encoding: .utf8) else { return "" }
    return ", " + text.prefix { $0 != "(" && $0 != "\0" }.trimmingCharacters(in: .whitespaces)
}

@_cdecl("reduces_motion")
public func reducesMotion() -> Bool {
    NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
}

nonisolated(unsafe) private var formatters: [String: DateFormatter] = [:]
private let formattersLock = NSLock()
/// Someone switching to 24 hours sees it at once.
private let localeChanges: Void = {
    _ = NotificationCenter.default.addObserver(
        forName: NSLocale.currentLocaleDidChangeNotification, object: nil, queue: nil
    ) { _ in formattersLock.withLock { formatters = [:] } }
}()

@_cdecl("format_date")
public func formatDate(
    _ seconds: Int64, _ template: UnsafePointer<UInt8>, _ len: Int, _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int
) -> Int {
    let template = String(decoding: UnsafeBufferPointer(start: template, count: len), as: UTF8.self)
    _ = localeChanges
    return reply(out, capacity) {
        formattersLock.withLock {
            let formatter = formatters[template] ?? {
                let new = DateFormatter()
                new.timeZone = .autoupdatingCurrent
                // Made from a name, it has none of the person's own changes, such as 24 hours everywhere.
                if template.lowercased() == "hmm" { new.locale = Locale(identifier: Locale.current.identifier) }
                new.setLocalizedDateFormatFromTemplate(template)
                formatters[template] = new
                return new
            }()
            return Data(formatter.string(from: Date(timeIntervalSince1970: Double(seconds))).utf8)
        }
    }
}

@_cdecl("utc_offset")
public func utcOffset(_ seconds: Int64) -> Int32 {
    Int32(TimeZone.current.secondsFromGMT(for: Date(timeIntervalSince1970: Double(seconds))))
}

@_cdecl("week_start")
public func weekStart() -> Int32 {
    Int32(Calendar.autoupdatingCurrent.firstWeekday - 1)
}

/// A picture this Mac can read, upright and drawn into `size`. Without `out` it only says its size.
@_cdecl("photo")
public func photo(
    _ input: UnsafeMutableRawPointer, _ len: Int, _ size: UnsafeMutablePointer<UInt32>, _ out: UnsafeMutablePointer<UInt8>?
) -> Bool {
    let data = Data(bytesNoCopy: input, count: len, deallocator: .none)
    guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return false }
    let index = CGImageSourceGetPrimaryImageIndex(source)
    guard let out else {
        guard let about = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
            let wide = about[kCGImagePropertyPixelWidth] as? UInt32, let tall = about[kCGImagePropertyPixelHeight] as? UInt32
        else { return false }
        let turned = (about[kCGImagePropertyOrientation] as? UInt32 ?? 1) > 4
        (size[0], size[1]) = turned ? (tall, wide) : (wide, tall)
        return true
    }
    let (wide, tall) = (Int(size[0]), Int(size[1]))
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceThumbnailMaxPixelSize: max(wide, tall),
    ]
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary) else { return false }
    return drawn(image, wide, tall, out)
}

private func drawn(_ image: CGImage, _ wide: Int, _ tall: Int, _ out: UnsafeMutablePointer<UInt8>) -> Bool {
    guard let space = CGColorSpace(name: CGColorSpace.sRGB),
        let context = CGContext(
            data: out, width: wide, height: tall, bitsPerComponent: 8, bytesPerRow: wide * 4, space: space,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { return false }
    context.draw(image, in: CGRect(x: 0, y: 0, width: wide, height: tall))
    return true
}

/// Answers 0 for the owner, 1 when they said no, 2 on a Mac without a password, 3 when it can't tell.
/// The question returned stays until `stop_asking`.
@_cdecl("ask_owner")
public func askOwner(
    _ reason: UnsafePointer<UInt8>, _ len: Int, _ context: UnsafeMutableRawPointer,
    _ done: @escaping @convention(c) (UnsafeMutableRawPointer, Int32) -> Void
) -> UnsafeMutableRawPointer {
    let reason = String(decoding: UnsafeBufferPointer(start: reason, count: len), as: UTF8.self)
    let asking = LAContext()
    asking.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { confirmed, error in
        switch (error as? LAError)?.code {
        case _ where confirmed: done(context, 0)
        case .userCancel, .appCancel, .systemCancel: done(context, 1)
        case .passcodeNotSet: done(context, 2)
        default: done(context, 3)
        }
    }
    return Unmanaged.passRetained(asking).toOpaque()
}

@_cdecl("stop_asking")
public func stopAsking(_ asking: UnsafeMutableRawPointer) {
    Unmanaged<LAContext>.fromOpaque(asking).takeRetainedValue().invalidate()
}

@_cdecl("set_hidden")
public func setHidden(_ hidden: Bool) {
    MainActor.assumeIsolated {
        for window in NSApplication.shared.windows { window.sharingType = hidden ? .none : .readOnly }
    }
}

@_cdecl("set_badge")
public func setBadge(_ count: UInt32) {
    MainActor.assumeIsolated { NSApplication.shared.dockTile.badgeLabel = count == 0 ? nil : String(count) }
}

private let noticeQueue = DispatchQueue(label: "promtuz.notices")
private let noticesReady: Void = {
    let center = UNUserNotificationCenter.current()
    center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    let read = UNNotificationAction(identifier: "read", title: "Mark as read")
    center.setNotificationCategories([UNNotificationCategory(identifier: "message", actions: [read], intentIdentifiers: [])])
}()

/// The center may wait for its service, so never on the caller's thread.
@_cdecl("post_notice")
public func postNotice(
    _ tag: UnsafePointer<CChar>, _ title: UnsafePointer<CChar>, _ body: UnsafePointer<CChar>, _ canRead: Bool, _ sound: Bool
) -> Bool {
    guard Bundle.main.bundleIdentifier != nil else { return false }
    let (tag, title, body) = (String(cString: tag), String(cString: title), String(cString: body))
    noticeQueue.async {
        _ = noticesReady
        let content = UNMutableNotificationContent()
        (content.title, content.body) = (title, body)
        if canRead { content.categoryIdentifier = "message" }
        if sound { content.sound = .default }
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: tag, content: content, trigger: nil))
    }
    return true
}

@_cdecl("play_chime")
public func playChime() {
    MainActor.assumeIsolated { _ = NSSound(named: "Pop")?.play() }
}

/// 2 allowed, 1 denied, 0 never asked, -1 unknown.
@_cdecl("may_notify")
public func mayNotify() -> Int32 {
    guard Bundle.main.bundleIdentifier != nil else { return -1 }
    let answered = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var status = UNAuthorizationStatus.notDetermined
    UNUserNotificationCenter.current().getNotificationSettings {
        status = $0.authorizationStatus
        answered.signal()
    }
    guard answered.wait(timeout: .now() + 3) == .success else { return -1 }
    return status == .notDetermined ? 0 : status == .denied ? 1 : 2
}

@_cdecl("may_record")
public func mayRecord() -> Int32 {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {
    case .authorized: 2
    case .notDetermined: 0
    default: 1
    }
}

@MainActor private final class MenuIcon: NSObject {
    static var shown: MenuIcon?
    let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    let chosen: @convention(c) (Bool) -> Void

    init(_ image: NSImage, _ chosen: @escaping @convention(c) (Bool) -> Void) {
        self.chosen = chosen
        super.init()
        image.isTemplate = true
        image.size = NSSize(width: 16, height: 17)
        image.accessibilityDescription = "Promtuz"
        item.button?.image = image
        let menu = NSMenu()
        for (title, action) in [("Open Promtuz", #selector(open)), ("Quit Promtuz", #selector(quit))] {
            menu.addItem(withTitle: title, action: action, keyEquivalent: "").target = self
        }
        item.menu = menu
    }

    @objc func open() { chosen(true) }
    @objc func quit() { chosen(false) }
}

@_cdecl("menu_icon")
public func menuIcon(_ svg: UnsafePointer<UInt8>, _ len: Int, _ chosen: @escaping @convention(c) (Bool) -> Void) {
    let image = len > 0 ? NSImage(data: Data(bytes: svg, count: len)) : nil
    MainActor.assumeIsolated {
        guard let image else {
            if let old = MenuIcon.shown { NSStatusBar.system.removeStatusItem(old.item) }
            return MenuIcon.shown = nil
        }
        if MenuIcon.shown == nil { MenuIcon.shown = MenuIcon(image, chosen) }
    }
}

/// 1 while the system opens this at login, 0 while it doesn't, and -1 where it can't: before macOS 13,
/// or outside of a real app.
@_cdecl("at_login")
public func atLogin() -> Int32 {
    guard #available(macOS 13, *), Bundle.main.bundleURL.pathExtension == "app" else { return -1 }
    return SMAppService.mainApp.status == .enabled ? 1 : 0
}

@_cdecl("set_at_login")
public func setAtLogin(_ on: Bool) {
    guard #available(macOS 13, *) else { return }
    let app = SMAppService.mainApp
    if !on { return (try? app.unregister()) ?? () }
    try? app.register()
    // The person turned it off in System Settings before, and only they can turn it on again.
    if app.status == .requiresApproval { DispatchQueue.main.async { SMAppService.openSystemSettingsLoginItems() } }
}

/// Only while the app finishes launching.
@_cdecl("opened_at_login")
public func openedAtLogin() -> Bool {
    let event = NSAppleEventManager.shared().currentAppleEvent
    return event?.eventID == AEEventID(kAEOpenApplication)
        && event?.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
}

/// Runs until the app ends. `changed` hears whether the network is free to use, first right away.
@_cdecl("watch_path")
public func watchPath(_ changed: @escaping @convention(c) (Bool) -> Void) {
    let monitor = NWPathMonitor()
    monitor.pathUpdateHandler = { path in
        // Holding the monitor here keeps it alive.
        _ = monitor
        changed(path.status == .satisfied && !path.isExpensive && !path.isConstrained
            && (path.usesInterfaceType(.wifi) || path.usesInterfaceType(.wiredEthernet)))
    }
    monitor.start(queue: DispatchQueue(label: "com.promtuz.network"))
}

/// Decoded here since the player doesn't take Ogg, and in memory since nothing private goes to a file.
private func decoded(_ data: Data) -> Data? {
    let held = data as NSData
    return withExtendedLifetime(held) {
        var file: AudioFileID?
        let read: AudioFile_ReadProc = { context, at, count, out, got in
            let data = Unmanaged<NSData>.fromOpaque(context).takeUnretainedValue()
            let left = at < 0 ? 0 : max(0, min(Int(count), data.length - Int(at)))
            if left > 0 { data.getBytes(out, range: NSRange(location: Int(at), length: left)) }
            got.pointee = UInt32(left)
            return noErr
        }
        let size: AudioFile_GetSizeProc = { Int64(Unmanaged<NSData>.fromOpaque($0).takeUnretainedValue().length) }
        guard AudioFileOpenWithCallbacks(Unmanaged.passUnretained(held).toOpaque(), read, nil, size, nil, 0, &file) == noErr, let file else { return nil }
        defer { AudioFileClose(file) }
        var sound: ExtAudioFileRef?
        guard ExtAudioFileWrapAudioFileID(file, false, &sound) == noErr, let sound else { return nil }
        defer { ExtAudioFileDispose(sound) }
        let rate = 24_000
        var format = AudioStreamBasicDescription(
            mSampleRate: Double(rate), mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked,
            mBytesPerPacket: 2, mFramesPerPacket: 1, mBytesPerFrame: 2, mChannelsPerFrame: 1, mBitsPerChannel: 16, mReserved: 0)
        let formatSize = UInt32(MemoryLayout.size(ofValue: format))
        guard ExtAudioFileSetProperty(sound, kExtAudioFileProperty_ClientDataFormat, formatSize, &format) == noErr else { return nil }
        var pcm = Data()
        var part = [Int16](repeating: 0, count: 8192)
        // Phones stop at two minutes. Few bytes can claim to be hours.
        while pcm.count < rate * 2 * 600 {
            var frames = UInt32(part.count)
            let status = part.withUnsafeMutableBytes { bytes in
                var list = AudioBufferList(mNumberBuffers: 1, mBuffers: AudioBuffer(mNumberChannels: 1, mDataByteSize: UInt32(bytes.count), mData: bytes.baseAddress))
                return ExtAudioFileRead(sound, &frames, &list)
            }
            guard status == noErr else { return nil }
            if frames == 0 { break }
            part.withUnsafeBytes { pcm.append(contentsOf: $0.prefix(Int(frames) * 2)) }
        }
        var head = Data()
        func put(_ text: String) { head.append(contentsOf: text.utf8) }
        func put(_ value: Int, _ bytes: Int) { for i in 0..<bytes { head.append(UInt8(truncatingIfNeeded: value >> (8 * i))) } }
        put("RIFF"); put(36 + pcm.count, 4); put("WAVEfmt ")
        put(16, 4); put(1, 2); put(1, 2); put(rate, 4); put(rate * 2, 4); put(2, 2); put(16, 2)
        put("data"); put(pcm.count, 4)
        return head + pcm
    }
}

/// The caller closes it.
@_cdecl("sound_open")
public func soundOpen(_ input: UnsafePointer<UInt8>, _ len: Int, _ length: UnsafeMutablePointer<Double>) -> UnsafeMutableRawPointer? {
    guard let pcm = decoded(Data(bytes: input, count: len)), let player = try? AVAudioPlayer(data: pcm) else { return nil }
    player.enableRate = true
    length.pointee = player.duration
    return Unmanaged.passRetained(player).toOpaque()
}

private func player(_ sound: UnsafeMutableRawPointer) -> AVAudioPlayer {
    Unmanaged.fromOpaque(sound).takeUnretainedValue()
}

@_cdecl("sound_play")
public func soundPlay(_ sound: UnsafeMutableRawPointer, _ rate: Float) -> Bool {
    player(sound).rate = rate
    return player(sound).play()
}

@_cdecl("sound_pause")
public func soundPause(_ sound: UnsafeMutableRawPointer) {
    player(sound).pause()
}

@_cdecl("sound_seek")
public func soundSeek(_ sound: UnsafeMutableRawPointer, _ at: Double) {
    player(sound).currentTime = at
}

/// Where it is, or less than nothing when it doesn't play.
@_cdecl("sound_at")
public func soundAt(_ sound: UnsafeMutableRawPointer) -> Double {
    player(sound).isPlaying ? player(sound).currentTime : -1
}

@_cdecl("sound_close")
public func soundClose(_ sound: UnsafeMutableRawPointer) {
    Unmanaged<AVAudioPlayer>.fromOpaque(sound).takeRetainedValue().stop()
}

/// A video that is read piece by piece from memory, since its file is encrypted.
private final class Film: NSObject, AVAssetResourceLoaderDelegate {
    typealias Read = @convention(c) (UnsafeRawPointer, Int64, UnsafeMutablePointer<UInt8>, Int) -> Int
    typealias Drop = @convention(c) (UnsafeRawPointer) -> Void
    let source: UnsafeRawPointer, length: Int64, type: String, read: Read, drop: Drop
    let player = AVPlayer()
    let output: AVPlayerItemVideoOutput
    let work = DispatchQueue(label: "com.promtuz.film", attributes: .concurrent)
    var goal: CMTime?
    /// Where it is on its way to.
    var aim: CMTime?
    var seeking = false

    init(_ source: UnsafeRawPointer, _ length: Int64, _ type: String, _ read: @escaping Read, _ drop: @escaping Drop) {
        (self.source, self.length, self.type, self.read, self.drop) = (source, length, type, read, drop)
        // What the window draws: these colors in this layout, however it was recorded.
        output = AVPlayerItemVideoOutput(outputSettings: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            kCVPixelBufferMetalCompatibilityKey as String: true,
            AVVideoColorPropertiesKey: [
                AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2,
                AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_601_4,
            ],
        ])
        super.init()
    }

    deinit { drop(source) }

    /// Waits for the video's head.
    func open() -> Bool {
        // It may not point to other files, here or on the network.
        let asset = AVURLAsset(url: URL(string: "promtuz-film://film")!, options: [
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
        ])
        asset.resourceLoader.setDelegate(self, queue: work)
        let ready = DispatchSemaphore(value: 0)
        asset.loadValuesAsynchronously(forKeys: ["tracks", "duration", "playable"]) { ready.signal() }
        guard ready.wait(timeout: .now() + 20) == .success, asset.isPlayable, !asset.tracks(withMediaType: .video).isEmpty else {
            asset.cancelLoading()
            return false
        }
        let item = AVPlayerItem(asset: asset)
        // Turns it upright.
        item.videoComposition = AVMutableVideoComposition(propertiesOf: asset)
        item.add(output)
        player.actionAtItemEnd = .pause
        player.replaceCurrentItem(with: item)
        return true
    }

    func resourceLoader(_: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        if let info = request.contentInformationRequest {
            (info.contentType, info.contentLength, info.isByteRangeAccessSupported) = (type, length, true)
        }
        guard let wanted = request.dataRequest else {
            request.finishLoading()
            return true
        }
        work.async { [self] in
            var at = wanted.currentOffset
            let end = wanted.requestsAllDataToEndOfResource ? length : min(length, wanted.requestedOffset + Int64(wanted.requestedLength))
            var part = [UInt8](repeating: 0, count: 256 * 1024)
            while at < end && !request.isCancelled {
                let got = read(source, at, &part, min(part.count, Int(end - at)))
                guard got > 0 else { return request.finishLoading(with: NSError(domain: "com.promtuz", code: 1)) }
                wanted.respond(with: Data(part[..<got]))
                at += Int64(got)
            }
            if !request.isCancelled { request.finishLoading() }
        }
        return true
    }

    /// Always to the newest place that was asked for.
    func seek(_ to: CMTime) {
        goal = to
        guard !seeking else { return }
        seeking = true
        next()
    }

    private func next() {
        guard let to = goal else {
            (seeking, aim) = (false, nil)
            return
        }
        (goal, aim) = (nil, to)
        player.seek(to: to, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
            DispatchQueue.main.async { self?.next() }
        }
    }
}

private func film(_ film: UnsafeMutableRawPointer) -> Film {
    Unmanaged.fromOpaque(film).takeUnretainedValue()
}

/// Blocks until its head was read, so never on the main thread. `drop` is called once in any case.
@_cdecl("film_open")
public func filmOpen(
    _ source: UnsafeRawPointer, _ length: Int64, _ mime: UnsafePointer<UInt8>, _ len: Int,
    _ read: @escaping @convention(c) (UnsafeRawPointer, Int64, UnsafeMutablePointer<UInt8>, Int) -> Int,
    _ drop: @escaping @convention(c) (UnsafeRawPointer) -> Void
) -> UnsafeMutableRawPointer? {
    let mime = String(decoding: UnsafeBufferPointer(start: mime, count: len), as: UTF8.self)
    let type = UTType(mimeType: mime).flatMap { $0.conforms(to: .movie) ? $0 : nil } ?? .mpeg4Movie
    let film = Film(source, length, type.identifier, read, drop)
    return film.open() ? Unmanaged.passRetained(film).toOpaque() : nil
}

@_cdecl("film_play")
public func filmPlay(_ it: UnsafeMutableRawPointer, _ on: Bool) {
    on ? film(it).player.play() : film(it).player.pause()
}

@_cdecl("film_mute")
public func filmMute(_ it: UnsafeMutableRawPointer, _ on: Bool) {
    film(it).player.isMuted = on
}

@_cdecl("film_seek")
public func filmSeek(_ it: UnsafeMutableRawPointer, _ at: Double) {
    film(it).seek(CMTime(seconds: at, preferredTimescale: 600))
}

/// Where it is and how long it is, in seconds, and whether it plays (1), rests (0) or broke (-1).
@_cdecl("film_at")
public func filmAt(_ it: UnsafeMutableRawPointer, _ length: UnsafeMutablePointer<Double>, _ state: UnsafeMutablePointer<Int32>) -> Double {
    let it = film(it)
    state.pointee = it.player.currentItem?.status == .failed ? -1 : it.player.rate != 0 ? 1 : 0
    length.pointee = it.player.currentItem?.duration.seconds ?? 0
    return (it.goal ?? it.aim ?? it.player.currentTime()).seconds
}

/// The picture for now, when it is another one than before. The caller releases it.
@_cdecl("film_frame")
public func filmFrame(_ it: UnsafeMutableRawPointer) -> UnsafeMutableRawPointer? {
    let output = film(it).output
    let time = output.itemTime(forHostTime: CACurrentMediaTime())
    guard output.hasNewPixelBuffer(forItemTime: time), let frame = output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: nil) else { return nil }
    return Unmanaged.passRetained(frame).toOpaque()
}

@_cdecl("film_close")
public func filmClose(_ it: UnsafeMutableRawPointer) {
    let film = Unmanaged<Film>.fromOpaque(it).takeRetainedValue()
    film.player.currentItem?.asset.cancelLoading()
    film.player.replaceCurrentItem(with: nil)
}

private final class Mic: NSObject {
    typealias Take = @convention(c) (UnsafeRawPointer, UnsafePointer<Float>, Int) -> Void
    let sink: UnsafeRawPointer, take: Take, drop: Film.Drop
    let engine = AVAudioEngine()
    var stopped = false
    let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 1, interleaved: false)!

    init(_ sink: UnsafeRawPointer, _ take: @escaping Take, _ drop: @escaping Film.Drop) {
        (self.sink, self.take, self.drop) = (sink, take, drop)
    }

    deinit { drop(sink) }

    /// Another microphone was plugged in, or this one is gone. Only watched for once it runs, so
    /// two threads never start it.
    func watch() {
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .AVAudioEngineConfigurationChange, object: engine)
    }

    @objc private func changed() {
        DispatchQueue.main.async { [weak self] in
            guard let self, !stopped, !start() else { return }
            var none: Float = 0
            take(sink, &none, 0)
        }
    }

    func start() -> Bool {
        let input = engine.inputNode
        input.removeTap(onBus: 0)
        guard input.outputFormat(forBus: 0).sampleRate > 0, input.outputFormat(forBus: 0).channelCount > 0 else { return false }
        let (format, sink, take) = (format, sink, take)
        nonisolated(unsafe) var converter: AVAudioConverter?
        // Naming a format here stops the app when the microphone has just changed.
        input.installTap(onBus: 0, bufferSize: 2048, format: nil) { [self] buffer, _ in
            let from = buffer.format
            if converter?.inputFormat != from {
                converter = AVAudioConverter(from: from, to: format)
                if from.channelCount > 2 { converter?.channelMap = [0] }
            }
            guard let converter else { return }
            let room = AVAudioFrameCount(Double(buffer.frameLength) * 48_000 / from.sampleRate) + 64
            guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: room) else { return }
            var given = false
            converter.convert(to: out, error: nil) { _, status in
                status.pointee = given ? .noDataNow : .haveData
                defer { given = true }
                return given ? nil : buffer
            }
            withExtendedLifetime(self) {
                if let sound = out.floatChannelData, out.frameLength > 0 { take(sink, sound[0], Int(out.frameLength)) }
            }
        }
        engine.prepare()
        return (try? engine.start()) != nil
    }

    func stop() {
        stopped = true
        NotificationCenter.default.removeObserver(self)
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
    }
}

/// Asks for the microphone the first time and blocks until that was answered, so never on the main
/// thread. `denied` when it may not be used. `drop` is called once in any case.
@_cdecl("mic_open")
public func micOpen(
    _ sink: UnsafeRawPointer, _ denied: UnsafeMutablePointer<Bool>,
    _ take: @escaping @convention(c) (UnsafeRawPointer, UnsafePointer<Float>, Int) -> Void,
    _ drop: @escaping @convention(c) (UnsafeRawPointer) -> Void
) -> UnsafeMutableRawPointer? {
    let answered = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var may = false
    AVCaptureDevice.requestAccess(for: .audio) {
        may = $0
        answered.signal()
    }
    answered.wait()
    denied.pointee = !may
    guard may, AVCaptureDevice.default(for: .audio) != nil else {
        drop(sink)
        return nil
    }
    let mic = Mic(sink, take, drop)
    guard mic.start() else {
        mic.stop()
        return nil
    }
    mic.watch()
    return Unmanaged.passRetained(mic).toOpaque()
}

@_cdecl("mic_close")
public func micClose(_ mic: UnsafeMutableRawPointer) {
    Unmanaged<Mic>.fromOpaque(mic).takeRetainedValue().stop()
}

/// What core asks about a video. `video` and `audio` are the codecs' four letters, 0 for none.
public struct VideoLook {
    var width = 0.0, height = 0.0, seconds = 0.0, rate = 0.0, bitrate = 0.0, audioSeconds = 0.0
    var video: UInt32 = 0, audio: UInt32 = 0, channels: UInt32 = 0, hdr: UInt32 = 0
}

private func video(_ path: UnsafePointer<UInt8>, _ len: Int) -> (AVURLAsset, AVAssetTrack)? {
    let path = String(decoding: UnsafeBufferPointer(start: path, count: len), as: UTF8.self)
    let asset = AVURLAsset(url: URL(fileURLWithPath: path), options: [
        AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue,
        AVURLAssetPreferPreciseDurationAndTimingKey: true,
    ])
    guard asset.isReadable, !asset.hasProtectedContent, let track = asset.tracks(withMediaType: .video).first else { return nil }
    return (asset, track)
}

private func upright(_ track: AVAssetTrack) -> CGRect {
    CGRect(origin: .zero, size: track.naturalSize).applying(track.preferredTransform)
}

@_cdecl("video_look")
public func videoLook(_ path: UnsafePointer<UInt8>, _ len: Int, _ out: UnsafeMutableRawPointer) -> Bool {
    autoreleasepool { look(path, len, out) }
}

private func look(_ path: UnsafePointer<UInt8>, _ len: Int, _ out: UnsafeMutableRawPointer) -> Bool {
    guard let (asset, track) = video(path, len) else { return false }
    let codec = { (track: AVAssetTrack) in track.formatDescriptions.first.map { CMFormatDescriptionGetMediaSubType($0 as! CMFormatDescription) } ?? 0 }
    var look = VideoLook()
    let size = upright(track).size
    (look.width, look.height, look.seconds) = (size.width, size.height, asset.duration.seconds)
    (look.rate, look.bitrate, look.video) = (Double(track.nominalFrameRate), Double(track.estimatedDataRate), codec(track))
    look.hdr = track.hasMediaCharacteristic(.containsHDRVideo) ? 1 : 0
    if let audio = asset.tracks(withMediaType: .audio).first {
        (look.audio, look.audioSeconds, look.channels) = (codec(audio), audio.timeRange.duration.seconds, 1)
        if let format = audio.formatDescriptions.first, let about = CMAudioFormatDescriptionGetStreamBasicDescription(format as! CMAudioFormatDescription) {
            look.channels = about.pointee.mChannelsPerFrame
        }
    }
    out.assumingMemoryBound(to: VideoLook.self).pointee = look
    return true
}

/// The picture at that time, upright, in exactly this size.
@_cdecl("video_frame")
public func videoFrame(_ path: UnsafePointer<UInt8>, _ len: Int, _ at: Double, _ wide: Int, _ tall: Int, _ out: UnsafeMutablePointer<UInt8>) -> Bool {
    autoreleasepool { frame(path, len, at, wide, tall, out) }
}

private func frame(_ path: UnsafePointer<UInt8>, _ len: Int, _ at: Double, _ wide: Int, _ tall: Int, _ out: UnsafeMutablePointer<UInt8>) -> Bool {
    guard let (asset, _) = video(path, len) else { return false }
    let maker = AVAssetImageGenerator(asset: asset)
    maker.appliesPreferredTrackTransform = true
    maker.maximumSize = CGSize(width: wide, height: tall)
    guard let image = try? maker.copyCGImage(at: CMTime(seconds: at, preferredTimescale: 600), actualTime: nil) else { return false }
    return drawn(image, wide, tall, out)
}

/// Makes a smaller MP4 of it, without where and with what it was taken. Asks `goes` how far it is
/// and whether to go on.
@_cdecl("video_convert")
public func videoConvert(
    _ path: UnsafePointer<UInt8>, _ len: Int, _ to: UnsafePointer<UInt8>, _ toLen: Int, _ wide: Int, _ tall: Int, _ rate: Double,
    _ bitrate: Double, _ audioBitrate: Int, _ start: Double, _ until: Double, _ context: UnsafeRawPointer, _ goes: @convention(c) (UnsafeRawPointer, Float) -> Bool
) -> Bool {
    let to = URL(fileURLWithPath: String(decoding: UnsafeBufferPointer(start: to, count: toLen), as: UTF8.self))
    // Threads from outside never let go of anything by themselves, not even of the writer's own files.
    return autoreleasepool {
        guard let from = video(path, len) else { return false }
        return convert(from, to, wide, tall, rate, bitrate, audioBitrate, start, until) { goes(context, $0) }
    }
}

private func convert(
    _ from: (AVURLAsset, AVAssetTrack), _ to: URL, _ wide: Int, _ tall: Int, _ rate: Double, _ bitrate: Double, _ audioBitrate: Int,
    _ start: Double, _ until: Double, _ goes: (Float) -> Bool
) -> Bool {
    let (asset, track) = from
    guard let reader = try? AVAssetReader(asset: asset),
        let writer = try? AVAssetWriter(outputURL: to, fileType: .mp4)
    else { return false }
    let whole = CMTimeRange(start: .zero, duration: asset.duration)
    let start = CMTime(seconds: start, preferredTimescale: 600)
    let end = until.isFinite ? min(CMTime(seconds: until, preferredTimescale: 600), asset.duration) : asset.duration
    guard start < end else { return false }
    let part = CMTimeRange(start: start, end: end)
    reader.timeRange = part
    writer.shouldOptimizeForNetworkUse = true

    let box = upright(track)
    let place = AVMutableVideoCompositionLayerInstruction(assetTrack: track)
    let turned = track.preferredTransform.concatenating(CGAffineTransform(translationX: -box.minX, y: -box.minY))
    place.setTransform(turned.concatenating(CGAffineTransform(scaleX: Double(wide) / box.width, y: Double(tall) / box.height)), at: .zero)
    let all = AVMutableVideoCompositionInstruction()
    (all.timeRange, all.layerInstructions) = (whole, [place])
    let pictures = AVMutableVideoComposition()
    let real = Double(track.nominalFrameRate)
    let rate = real > 0 ? max(1, min(rate, real)) : rate
    (pictures.instructions, pictures.renderSize) = ([all], CGSize(width: wide, height: tall))
    pictures.frameDuration = CMTime(value: 1000, timescale: CMTimeScale((rate * 1000).rounded()))
    // Whatever it was, everyone can show this.
    pictures.colorPrimaries = AVVideoColorPrimaries_ITU_R_709_2
    pictures.colorTransferFunction = AVVideoTransferFunction_ITU_R_709_2
    pictures.colorYCbCrMatrix = AVVideoYCbCrMatrix_ITU_R_709_2
    let seen = AVAssetReaderVideoCompositionOutput(videoTracks: [track], videoSettings: [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    ])
    seen.videoComposition = pictures
    let least = Double(track.estimatedDataRate)
    let seenIn = AVAssetWriterInput(mediaType: .video, outputSettings: [
        AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: wide, AVVideoHeightKey: tall,
        AVVideoColorPropertiesKey: [
            AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2, AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
            AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2,
        ],
        AVVideoCompressionPropertiesKey: [
            AVVideoAverageBitRateKey: least > 0 ? min(bitrate, least * 1.2) : bitrate,
            AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel, AVVideoMaxKeyFrameIntervalDurationKey: 2,
        ] as [String: Any],
    ])
    var pairs: [(AVAssetReaderOutput, AVAssetWriterInput)] = [(seen, seenIn)]
    // Phones add a second one for sound from all around, which few can play.
    if let sound = asset.tracks(withMediaType: .audio).first, sound.timeRange.intersection(part).duration > .zero {
        let about = sound.formatDescriptions.first.flatMap { CMAudioFormatDescriptionGetStreamBasicDescription($0 as! CMAudioFormatDescription)?.pointee }
        let channels = min(2, max(1, about?.mChannelsPerFrame ?? 2)), hertz = about?.mSampleRate == 44_100 ? 44_100 : 48_000
        pairs.append((
            AVAssetReaderAudioMixOutput(audioTracks: [sound], audioSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: hertz, AVNumberOfChannelsKey: channels, AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false, AVLinearPCMIsNonInterleaved: false,
            ]),
            AVAssetWriterInput(mediaType: .audio, outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: hertz, AVNumberOfChannelsKey: channels, AVEncoderBitRateKey: audioBitrate,
            ])
        ))
    }
    for (from, input) in pairs {
        from.alwaysCopiesSampleData = false
        guard reader.canAdd(from), writer.canAdd(input) else { return false }
        reader.add(from)
        writer.add(input)
    }
    guard reader.startReading(), writer.startWriting() else { return false }
    writer.startSession(atSourceTime: start)
    let length = max(part.duration.seconds, 0.001)
    var (at, told) = (start.seconds, Date.distantPast)
    while !pairs.isEmpty && writer.status == .writing {
        var idle = true
        for (i, (from, input)) in pairs.enumerated().reversed() where input.isReadyForMoreMediaData {
            idle = false
            autoreleasepool {
                if let part = from.copyNextSampleBuffer(), input.append(part) {
                    if input.mediaType == .video { at = CMSampleBufferGetPresentationTimeStamp(part).seconds }
                } else {
                    // It throws for a writer that failed.
                    if writer.status == .writing { input.markAsFinished() }
                    pairs.remove(at: i)
                }
            }
        }
        if idle { usleep(2000) }
        guard told.timeIntervalSinceNow < -0.1 else { continue }
        told = Date()
        if !goes(Float((at - start.seconds) / length)) {
            reader.cancelReading()
            writer.cancelWriting()
            return false
        }
    }
    guard reader.status == .completed, writer.status == .writing else {
        writer.cancelWriting()
        return false
    }
    writer.endSession(atSourceTime: end)
    let written = DispatchSemaphore(value: 0)
    writer.finishWriting { written.signal() }
    written.wait()
    return writer.status == .completed
}
