// Local only. The signing seed never leaves the machine or enters the build.
import CryptoKit
import Foundation
import Darwin

umask(0o077)
let args = CommandLine.arguments
guard args.count == 4 else { fatalError("Expected init|sign, key path and output or manifest") }
let keyURL = URL(fileURLWithPath: args[2])
let file = URL(fileURLWithPath: args[3])
if args[1] == "init" {
    guard !FileManager.default.fileExists(atPath: file.path) else { fatalError("Public key already exists") }
    try FileManager.default.createDirectory(at: keyURL.deletingLastPathComponent(), withIntermediateDirectories: true)
    let key = Curve25519.Signing.PrivateKey()
    try key.rawRepresentation.write(to: keyURL, options: .withoutOverwriting)
    try key.publicKey.rawRepresentation.write(to: file, options: .withoutOverwriting)
} else if args[1] == "sign" {
    let key = try Curve25519.Signing.PrivateKey(rawRepresentation: Data(contentsOf: keyURL))
    guard key.publicKey.rawRepresentation == (try Data(contentsOf: URL(fileURLWithPath:"assets/update.pub"))) else { fatalError("Wrong signing key") }
    let signature = try key.signature(for: Data(contentsOf: file))
    try signature.write(to: file.appendingPathExtension("sig"), options: .atomic)
} else if args[1] == "verify" {
    let publicKey = try Curve25519.Signing.PublicKey(rawRepresentation: Data(contentsOf: keyURL))
    let signature = try Data(contentsOf: file.appendingPathExtension("sig"))
    guard publicKey.isValidSignature(signature, for: try Data(contentsOf: file)) else {
        fputs("Invalid update signature\n", stderr)
        exit(1)
    }
    print("Verified update signature")
} else { fatalError("Unknown action") }
