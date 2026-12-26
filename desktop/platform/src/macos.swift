import AppKit
import CryptoKit
import Foundation
import ImageIO
import IOKit
import LocalAuthentication
import Network
import ServiceManagement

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
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary),
        let space = CGColorSpace(name: CGColorSpace.sRGB),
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
