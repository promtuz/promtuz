import AppKit
import CryptoKit
import Foundation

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
    return reply(out, capacity) { Data("macOS \(version.majorVersion).\(version.minorVersion)".utf8) }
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
