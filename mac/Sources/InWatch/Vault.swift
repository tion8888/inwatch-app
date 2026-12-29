import CryptoKit
import Foundation
import Security

struct VaultError: LocalizedError {
    let errorDescription: String?
    init(_ s: String) { errorDescription = s }
}

/// The app's items in the person's Keychain. Nothing in it leaves this Mac.
struct Vault: Sendable {
    #if os(macOS)
    static let service = "app.inwatch.mac"
    private static let access: [CFString: Any] = [:]
    #else
    static let service = "app.inwatch.ios"
    /// Mail is also checked while the phone is locked, but not before it was unlocked once. Never part of a backup.
    private static let access: [CFString: Any] = [kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
    #endif

    func read(_ name: String) throws -> Data? {
        var out: CFTypeRef?
        let q: [CFString: Any] = [
            kSecClass: kSecClassGenericPassword, kSecAttrService: Self.service, kSecAttrAccount: name, kSecReturnData: true,
        ]
        switch SecItemCopyMatching(q as CFDictionary, &out) {
        case errSecSuccess: return out as? Data
        case errSecItemNotFound: return nil
        case let e: throw Self.error(e)
        }
    }
    func save(_ name: String, _ data: Data) throws {
        let q: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: Self.service, kSecAttrAccount: name]
        var status = SecItemUpdate(q as CFDictionary, [kSecValueData: data] as CFDictionary)
        if status == errSecItemNotFound {
            let new = q.merging([kSecValueData: data, kSecAttrLabel: "InWatch"]) { $1 }.merging(Self.access) { $1 }
            status = SecItemAdd(new as CFDictionary, nil)
        }
        if status != errSecSuccess { throw Self.error(status) }
    }
    func remove(_ name: String) {
        let q: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: Self.service, kSecAttrAccount: name]
        SecItemDelete(q as CFDictionary)
    }
    private static func error(_ s: OSStatus) -> VaultError {
        VaultError("The Keychain said: \(SecCopyErrorMessageString(s, nil) as String? ?? "error \(s)")")
    }

    // MARK: The key of the mail database

    /// The database key as it is kept: locked by a key that never leaves this Mac's Secure Enclave.
    struct Locked: Codable {
        /// Only this Mac's Secure Enclave can use it. Missing on a Mac without one.
        var enclave: Data?
        var opening: Data?
        var key: Data
    }

    /// `exists` says whether there is a database already. A new key could not open it.
    func databaseKey(exists: Bool) throws -> Data {
        if let saved = try read("database") {
            return try Self.unlock(JSONDecoder().decode(Locked.self, from: saved))
        }
        if exists {
            throw VaultError("The mail on \(Words.here) is encrypted, and its key is missing from your Keychain.")
        }
        let key = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        try save("database", JSONEncoder().encode(Self.lock(key)))
        return key
    }
    static func lock(_ key: Data) throws -> Locked {
        guard SecureEnclave.isAvailable else { return Locked(key: key) }
        #if os(macOS)
        let chip = try SecureEnclave.MLKEM768.PrivateKey()
        #else
        // Usual keys work only while the phone is unlocked.
        guard let after = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, .privateKeyUsage, nil) else { throw VaultError("The Secure Enclave made no key.") }
        let chip = try SecureEnclave.MLKEM768.PrivateKey(accessControl: after)
        #endif
        let r = try chip.publicKey.encapsulate()
        let sealed = try AES.GCM.seal(key, using: r.sharedSecret)
        return Locked(enclave: chip.dataRepresentation, opening: r.encapsulated, key: sealed.combined!)
    }
    static func unlock(_ l: Locked) throws -> Data {
        guard let e = l.enclave, let o = l.opening else { return l.key }
        let secret = try SecureEnclave.MLKEM768.PrivateKey(dataRepresentation: e).decapsulate(o)
        return try AES.GCM.open(AES.GCM.SealedBox(combined: l.key), using: secret)
    }
}
