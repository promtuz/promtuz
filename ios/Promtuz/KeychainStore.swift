import CryptoKit
import Foundation
import Security

/// Seals core's key material with an AES key that never leaves this device's Keychain.
final class KeychainStore: SecureStore, @unchecked Sendable {
    private let account = "core-wrapping-key"
    // Core seals from several threads; the first two calls must not both create a key.
    private let lock = NSLock()
    private var cached: SymmetricKey?

    func seal(plaintext: Data) throws -> Data {
        do {
            return try AES.GCM.seal(plaintext, using: key()).combined!
        } catch {
            throw CoreError.Internal(msg: "seal failed: \(error)")
        }
    }

    func open(ciphertext: Data) throws -> Data {
        do {
            return try AES.GCM.open(AES.GCM.SealedBox(combined: ciphertext), using: key())
        } catch {
            throw CoreError.Internal(msg: "open failed: \(error)")
        }
    }

    private func key() throws -> SymmetricKey {
        lock.lock()
        defer { lock.unlock() }
        if let cached { return cached }
        let key = try loadOrCreate()
        cached = key
        return key
    }

    private func loadOrCreate() throws -> SymmetricKey {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
        ]
        var item: CFTypeRef?
        if SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess, let data = item as? Data {
            return SymmetricKey(data: data)
        }
        let key = SymmetricKey(size: .bits256)
        let add: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrAccount as String: account,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            kSecValueData as String: key.withUnsafeBytes { Data($0) },
        ]
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecSuccess else { throw CoreError.Internal(msg: "keychain \(status)") }
        return key
    }
}
