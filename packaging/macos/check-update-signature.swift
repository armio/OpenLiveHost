// Check that an update's EdDSA signature (from Sparkle's sign_update) is
// valid for the public key the app carries, before the update is
// published: one signed with another key could never be installed.
//
//   swift check-update-signature.swift PUBLIC_KEY SIGNATURE FILE
import CryptoKit
import Foundation

let arguments = CommandLine.arguments
guard arguments.count == 4,
      let key = Data(base64Encoded: arguments[1]),
      let signature = Data(base64Encoded: arguments[2])
else {
    print("usage: swift check-update-signature.swift PUBLIC_KEY SIGNATURE FILE")
    exit(2)
}
let file = try Data(contentsOf: URL(fileURLWithPath: arguments[3]), options: .alwaysMapped)
let publicKey = try Curve25519.Signing.PublicKey(rawRepresentation: key)
if publicKey.isValidSignature(signature, for: file) {
    print("The update's signature matches the app's public key.")
} else {
    print("The update's signature does not match packaging/macos/sparkle-public-key.txt: the private key is not its pair.")
    exit(1)
}
